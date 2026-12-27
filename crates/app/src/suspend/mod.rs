//! Live suspend/resume of the running VM through QMP file migration.
//!
//! Suspending pauses the guest, migrates RAM and device state to
//! `suspend.vmstate` (mapped-ram over file channels), seals that file with a
//! metadata record, and only then quits QEMU. Resuming starts QEMU paused with
//! `-incoming defer`, checks that it attached the same media, migrates the
//! state back in and continues the guest. Before any resume launch the
//! sealed metadata is validated field by field (hardware shape, engine and
//! QEMU revisions, attached media, snapshot size), so changed settings are
//! reported instead of loading state into a different machine. The record
//! also carries a `config_hash` of that semantic fingerprint, recorded for
//! diagnostics but *not* used for validation — the semantic field
//! comparison is authoritative, because a raw-config hash changes on every
//! `reims-ctl set` round-trip and would reject resumable snapshots.
//!
//! Failure handling is conservative about unknown outcomes: a failed
//! migration while merely paused resumes the guest with `cont`, postmigrate
//! state is never continued on the source, and the sealed pair is published
//! by renaming staged files so a crash cannot expose a half-written pair.
//! Before the migration is dispatched a small pending marker is journalled;
//! if the QMP connection drops mid-migration the outcome is reconciled from
//! `query-migrate` (completed → seal and quit, failed → resume the guest,
//! still unknown → leave the VM paused and say so) instead of guessing with
//! `cont` or `quit`. A marker left by an interrupted attempt is reconciled
//! the same way at the next suspend. Outcome polling rides out read
//! timeouts and dropped connections by dropping the (desynced) connection
//! and reconnecting within a bounded budget, and reads `query-status` as
//! a second proof: a VM in `postmigrate` completed its migration even
//! when every `query-migrate` reply was lost to a timeout. The same
//! reconciliation runs before a resume, so a completed-but-unsealed
//! migration is sealed (snapshot file + postmigrate → suspended) instead
//! of dead-ending as "no suspend snapshot found" next to a live source.

mod format;
mod media;
mod migrate;

use reims_core::prelude::DisplayProfile;
use serde::{Deserialize, Serialize};

#[cfg_attr(
    not(test),
    expect(
        unused_imports,
        reason = "display-profile resume checks are consumed by the Stream start flow"
    )
)]
pub(crate) use format::{SuspendResumeRefusal, check_display_profile};
pub(crate) use format::{
    clear_pending, format_unix_label, has_suspend_state, read_suspend_info, remove_suspend_state,
    resolution_label, seal_config_hash, suspend_files, validate_suspend,
};
#[cfg(test)]
use format::{meta_path, pending_path, read_pending, seal_suspend, state_path, write_pending};
pub(crate) use media::attached_files;
#[cfg(test)]
use media::{media_path_is_absolute, parse_attached_files};
#[cfg(test)]
use migrate::{
    ContOutcome, MigrateStatus, MigrationFailureAction, MigrationOutcome,
    classify_migration_outcome, cont_outcome, friendly_migration_error, migrate_permille,
    migration_failure_action,
};
pub(crate) use migrate::{
    discard_suspend_state, quit_vm, reconcile_completed_suspend, resume_from_file, suspend_to_file,
};

/// File name of the mapped-ram migration snapshot inside the VM directory.
pub(crate) const STATE_FILE: &str = "suspend.vmstate";
/// File name of the metadata record sealed next to the snapshot.
pub(crate) const META_FILE: &str = "suspend.json";

/// Saved execution state metadata, sealed next to the migration file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SuspendInfo {
    /// Schema version of this record.
    pub schema_version: u32,
    /// VM name the snapshot belongs to.
    pub vm_name: String,
    /// Guest RAM at suspend time, in MiB.
    pub ram_mib: u64,
    /// Virtual CPUs at suspend time.
    pub vcpus: u32,
    /// Resolution label at suspend time, e.g. `1920x1080`.
    pub resolution: String,
    /// Graphics mode label at suspend time.
    pub graphics: String,
    /// Disk controller label at suspend time.
    pub disk_bus: String,
    /// Hash of the semantic hardware fingerprint at suspend time, recorded
    /// for diagnostics only — validation compares the semantic fields
    /// themselves and never this hash. The field name predates the
    /// semantic fingerprint; sealing no longer hashes the raw `reims-ctl`
    /// configuration file, which changes on every `reims-ctl set`
    /// round-trip (extra args, regenerated MAC) and made previously sealed
    /// snapshots unresumable.
    pub config_hash: String,
    /// Engine bundle that produced the snapshot, when known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub engine_id: String,
    /// QEMU revision of that bundle, when known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub qemu_revision: String,
    /// Attached media paths the snapshot was taken with, sorted.
    pub media: Vec<String>,
    /// Creation time as Unix seconds.
    pub created_at_unix: i64,
    /// Size of the migration file in bytes.
    pub vmstate_size: u64,
    /// Display profile the snapshot was captured under. Absent on records
    /// written before the field existed, which read as
    /// [`DisplayProfile::Window`]; new seals always write `Some(profile)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_profile: Option<DisplayProfile>,
}

impl SuspendInfo {
    /// The display profile the snapshot was captured under: records sealed
    /// before the field existed are Window-profile snapshots.
    #[must_use]
    pub(crate) fn effective_display_profile(&self) -> DisplayProfile {
        self.display_profile.unwrap_or(DisplayProfile::Window)
    }
}

/// Hardware and configuration fingerprint a suspend/resume must match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SuspendExpectation {
    /// VM name.
    pub vm_name: String,
    /// Guest RAM in MiB.
    pub ram_mib: u64,
    /// Virtual CPUs.
    pub vcpus: u32,
    /// Resolution label.
    pub resolution: String,
    /// Graphics mode label.
    pub graphics: String,
    /// Disk controller label.
    pub disk_bus: String,
    /// Engine bundle the VM runs on.
    pub engine_id: String,
    /// QEMU revision of that bundle.
    pub qemu_revision: String,
    /// Display profile required to resume this snapshot. A
    /// snapshot sealed in one profile cannot resume in the other.
    pub display_profile: DisplayProfile,
}

impl SuspendExpectation {
    /// Builds the sealed identity from the VM contract, the one source
    /// both the GUI and the CLI hold: the labels are the stable serde
    /// spellings ([`crate::vm::graphics_name`]/[`crate::vm::disk_bus_name`])
    /// and the resolution is the canonical `WxH` of the stored values, never
    /// free-form form text or `Debug` output. Validation still accepts the
    /// historical spellings (see `validate_suspend`), so snapshots sealed by
    /// older builds stay resumable.
    pub(crate) fn from_config(
        config: &reims_core::contracts::VmConfig,
        engine_id: String,
        qemu_revision: String,
    ) -> Self {
        Self {
            vm_name: config.name.clone(),
            ram_mib: config.ram_mib,
            vcpus: config.vcpus,
            resolution: format!("{}x{}", config.resolution.width, config.resolution.height),
            graphics: crate::vm::graphics_name(config.graphics).to_owned(),
            disk_bus: crate::vm::disk_bus_name(config.disk_bus).to_owned(),
            engine_id,
            qemu_revision,
            display_profile: config.default_view_mode.display_profile(),
        }
    }

    /// Returns this expectation with the display profile replaced, for an
    /// explicit resume in the snapshot's stored profile.
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "used by the explicit resume-in-stored-profile flow"
        )
    )]
    pub(crate) fn with_display_profile(mut self, profile: DisplayProfile) -> Self {
        self.display_profile = profile;
        self
    }
}

/// Pending marker: written before the migration is dispatched, removed once
/// the outcome is resolved (sealed, rolled back, or honestly abandoned).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PendingSuspend {
    /// Attached media the migration was taken with, sorted.
    media: Vec<String>,
}

#[cfg(test)]
mod profile_tests;
#[cfg(test)]
mod tests;
