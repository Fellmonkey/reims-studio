//! On-disk suspend format: the pending marker, the sealed state/metadata
//! pair, sealing, and validation against the current hardware fingerprint.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use reims_core::prelude::DisplayProfile;
use reims_core::units::{civil_from_days, split_unix};

use super::{META_FILE, PendingSuspend, STATE_FILE, SuspendExpectation, SuspendInfo};
use crate::fsutil::{sibling_path, stage_bytes};

/// Current metadata schema version.
const SCHEMA_VERSION: u32 = 1;

/// File name of the pending-outcome marker journalled before a migration.
const PENDING_FILE: &str = "suspend.pending.json";

pub(super) fn pending_path(dir: &Path) -> PathBuf {
    dir.join(PENDING_FILE)
}

pub(super) fn write_pending(dir: &Path, media: &[String]) -> Result<(), String> {
    let pending = PendingSuspend {
        media: media.to_vec(),
    };
    let raw = serde_json::to_vec_pretty(&pending).map_err(|error| error.to_string())?;
    let tmp = stage_bytes(&pending_path(dir), &raw)
        .map_err(|error| format!("cannot journal the pending suspend: {error}"))?;
    std::fs::rename(&tmp, pending_path(dir))
        .map_err(|error| format!("cannot publish the pending suspend marker: {error}"))
}

/// Reads the pending-suspend journal: `Ok(None)` when no marker exists,
/// `Err` when a marker exists but cannot be read or parsed. The caller
/// must not start a fresh migration on `Err` — a corrupt journal means
/// an interrupted attempt whose outcome is unknown, which is exactly
/// what the marker exists to reconcile.
pub(super) fn read_pending(dir: &Path) -> Result<Option<PendingSuspend>, String> {
    match std::fs::read(pending_path(dir)) {
        Ok(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|error| format!("pending suspend marker is unreadable: {error}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read the pending suspend marker: {error}")),
    }
}

pub(crate) fn clear_pending(dir: &Path) {
    let _ = std::fs::remove_file(pending_path(dir));
    let _ = std::fs::remove_file(sibling_path(&pending_path(dir), "tmp"));
}

pub(super) fn state_path(dir: &Path) -> PathBuf {
    dir.join(STATE_FILE)
}

pub(super) fn meta_path(dir: &Path) -> PathBuf {
    dir.join(META_FILE)
}

pub(super) fn non_empty(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

/// Whether a migration snapshot file exists at all — the staged
/// `suspend.vmstate.tmp` a migration streams into, or the published
/// `suspend.vmstate` sealing renamed it to — regardless of whether the
/// metadata half of the pair was published yet. Outcome classification
/// needs this separately from [`has_suspend_state`]: a completed
/// migration whose sealing was interrupted has the file but no pair.
pub(super) fn snapshot_file_present(dir: &Path) -> bool {
    let state = state_path(dir);
    non_empty(&state) || non_empty(&sibling_path(&state, "tmp"))
}

/// Returns the usable `(state, metadata)` pair of a directory, including a
/// staged pair whose publication was interrupted after the state was synced.
pub(crate) fn suspend_files(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let state = state_path(dir);
    let meta = meta_path(dir);
    if non_empty(&meta) && non_empty(&state) {
        return Some((state, meta));
    }
    let meta_tmp = sibling_path(&meta, "tmp");
    if non_empty(&meta_tmp) {
        if non_empty(&state) {
            return Some((state, meta_tmp));
        }
        let state_tmp = sibling_path(&state, "tmp");
        if non_empty(&state_tmp) {
            return Some((state_tmp, meta_tmp));
        }
    }
    None
}

/// Whether `dir` holds a complete, resumable suspend snapshot.
pub(crate) fn has_suspend_state(dir: &Path) -> bool {
    suspend_files(dir).is_some()
}

/// Reads the sealed metadata of `dir`, refreshing the state size from disk.
pub(crate) fn read_suspend_info(dir: &Path) -> Option<SuspendInfo> {
    let (state, meta) = suspend_files(dir)?;
    let raw = std::fs::read(&meta).ok()?;
    let mut info: SuspendInfo = serde_json::from_slice(&raw).ok()?;
    if let Ok(meta) = std::fs::metadata(&state) {
        info.vmstate_size = meta.len();
    }
    Some(info)
}

/// Deletes the snapshot, its metadata, any staged leftovers and the
/// pending marker of `dir`: discarding is the deliberate abandonment of
/// every suspend trace, journal included, so a later suspend starts
/// clean instead of reconciling against a discarded attempt.
///
/// # Errors
///
/// Returns the first removal failure other than a missing file.
pub(crate) fn remove_suspend_state(dir: &Path) -> Result<(), String> {
    let state = state_path(dir);
    let meta = meta_path(dir);
    let pending = pending_path(dir);
    let mut first_error: Option<String> = None;
    for path in [
        meta.clone(),
        sibling_path(&meta, "tmp"),
        state.clone(),
        sibling_path(&state, "tmp"),
        pending.clone(),
        sibling_path(&pending, "tmp"),
    ] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                first_error.get_or_insert_with(|| format!("{}: {error}", path.display()));
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Formats Unix seconds as a UTC `YYYY-MM-DD HH:MM:SS` label.
///
/// # Panics
///
/// Never panics; out-of-range values clamp to the Unix epoch label.
pub(crate) fn format_unix_label(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let (days, day_seconds) = split_unix(u64::try_from(seconds).unwrap_or(0));
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        day_seconds / 3_600,
        (day_seconds % 3_600) / 60,
        day_seconds % 60
    )
}

/// The sealing fingerprint hash: SHA-256 of the `|`-joined semantic
/// hardware fields plus the joined media list. The one formula both
/// sealing ([`seal_suspend`]) and the datamigration repair pass over
/// sealed records share, so a repaired record reseals byte-identically.
///
/// This is a *diagnostic* fingerprint, not a MAC: the metadata file is not
/// authenticated, so the hash proves nothing about tampering. Resume safety
/// comes from [`validate_suspend`], which compares the stored semantic
/// fields against the current host one by one; the hash only makes a
/// resealed record reproducible and a changed shape easy to spot in a
/// report.
pub(crate) fn seal_config_hash(expected: &SuspendExpectation, media: &[String]) -> String {
    let fingerprint = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}",
        expected.vm_name,
        expected.ram_mib,
        expected.vcpus,
        expected.resolution,
        expected.graphics,
        expected.disk_bus,
        expected.engine_id,
        expected.qemu_revision,
        media.join(","),
    );
    reims_engine_mgr::sha256_bytes(fingerprint.as_bytes())
}

pub(super) fn seal_suspend(
    dir: &Path,
    tmp_state: &Path,
    media: &[String],
    expected: &SuspendExpectation,
) -> Result<SuspendInfo, String> {
    // Idempotent source selection: a first seal attempt may already have
    // renamed the staged state into place and then failed publishing
    // the metadata (the pair is recoverable via `suspend_files`). On
    // the retry `tmp_state` is gone but the published `suspend.vmstate`
    // survived — treat it as the source and skip the rename below.
    let published_state = state_path(dir);
    let source: PathBuf = if non_empty(tmp_state) {
        tmp_state.to_path_buf()
    } else if non_empty(&published_state) {
        published_state.clone()
    } else {
        let meta = std::fs::metadata(tmp_state)
            .map_err(|error| format!("cannot stat the suspend snapshot: {error}"))?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(String::from("suspend snapshot is empty"));
        }
        tmp_state.to_path_buf()
    };
    let meta = std::fs::metadata(&source)
        .map_err(|error| format!("cannot stat the suspend snapshot: {error}"))?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(String::from("suspend snapshot is empty"));
    }
    // Sync before publishing: the staged metadata record is only written once
    // the state file is durable.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&source)
        .map_err(|error| format!("cannot open the suspend snapshot: {error}"))?;
    file.sync_all()
        .map_err(|error| format!("cannot sync the suspend snapshot: {error}"))?;
    drop(file);

    let config_hash = seal_config_hash(expected, media);
    let created_at_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        });
    let info = SuspendInfo {
        schema_version: SCHEMA_VERSION,
        vm_name: expected.vm_name.clone(),
        ram_mib: expected.ram_mib,
        vcpus: expected.vcpus,
        resolution: expected.resolution.clone(),
        graphics: expected.graphics.clone(),
        disk_bus: expected.disk_bus.clone(),
        config_hash,
        engine_id: expected.engine_id.clone(),
        qemu_revision: expected.qemu_revision.clone(),
        media: media.to_vec(),
        created_at_unix,
        vmstate_size: meta.len(),
        display_profile: Some(expected.display_profile),
    };
    let raw = serde_json::to_vec_pretty(&info).map_err(|error| error.to_string())?;
    // Stage (write + sync) the metadata beside the state, but do not publish
    // it yet: the renames below stay state-first, then metadata, exactly as
    // the crash-recovery pairs in `suspend_files` expect.
    let meta_tmp = stage_bytes(&meta_path(dir), &raw)
        .map_err(|error| format!("cannot stage suspend metadata: {error}"))?;
    if source != published_state {
        std::fs::rename(&source, state_path(dir))
            .map_err(|error| format!("cannot publish the suspend snapshot: {error}"))?;
    }
    std::fs::rename(&meta_tmp, meta_path(dir))
        .map_err(|error| format!("cannot publish suspend metadata: {error}"))?;
    Ok(info)
}

/// Shortens a build identifier for mismatch messages.
fn short_id(id: &str) -> String {
    id.chars().take(12).collect()
}

/// Canonical comparison key for a persisted graphics label. Older builds
/// sealed `Debug` output (`"SvgaSafe"`); the current producer stores the
/// serde spelling (`"svga_safe"`). Both map to one key, so a variant rename
/// never makes an existing snapshot unresumable.
fn graphics_key(label: &str) -> &str {
    match label {
        "Reims" | "reims" => "reims",
        "SvgaSafe" | "svga_safe" => "svga_safe",
        "Lavapipe" | "lavapipe" => "lavapipe",
        other => other,
    }
}

/// Canonical comparison key for a persisted disk-controller label, the
/// [`graphics_key`] migration for `"Nvme"`/`"SataLegacy"` records.
fn disk_bus_key(label: &str) -> &str {
    match label {
        "Nvme" | "nvme" => "nvme",
        "SataLegacy" | "sata_legacy" | "ahci" => "sata_legacy",
        other => other,
    }
}

/// Parsed `WxH` of a persisted resolution label, either case and with
/// surrounding spaces. The GUI historically sealed the raw form text while
/// the CLI sealed the canonical contract value, so validation compares
/// parsed values when both sides parse.
fn resolution_key(label: &str) -> Option<(u32, u32)> {
    let (width, height) = label.trim().split_once(['x', 'X'])?;
    Some((width.trim().parse().ok()?, height.trim().parse().ok()?))
}

/// Whether two persisted resolution labels name the same mode: parsed
/// `WxH` equality when both parse, plain text equality otherwise (an
/// unknown label only matches itself).
fn same_resolution(left: &str, right: &str) -> bool {
    match (resolution_key(left), resolution_key(right)) {
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}

/// Canonical `WxH` label of free-form resolution text: the producer-side
/// twin of [`resolution_key`], for the form fallback where no validated
/// contract exists. Unparsable text is kept trimmed, never invented.
pub(crate) fn resolution_label(text: &str) -> String {
    resolution_key(text).map_or_else(
        || text.trim().to_owned(),
        |(width, height)| format!("{width}x{height}"),
    )
}

/// Why a sealed suspend snapshot cannot resume under the requested display
/// profile. New records carry `display_profile`; older records
/// without it read as [`DisplayProfile::Window`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SuspendResumeRefusal {
    /// The snapshot was captured under `stored`, while the VM is configured
    /// to start under `current`.
    ProfileMismatch {
        /// Profile the snapshot was sealed under.
        stored: DisplayProfile,
        /// Profile the VM is configured for now.
        current: DisplayProfile,
    },
}

impl SuspendResumeRefusal {
    /// The English user-facing sentence for this refusal.
    #[must_use]
    pub(crate) fn message(self) -> String {
        match self {
            Self::ProfileMismatch { stored, current } => format!(
                "suspend snapshot was captured in {} profile; the VM is configured for {}",
                stored.as_str(),
                current.as_str()
            ),
        }
    }
}

impl std::fmt::Display for SuspendResumeRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message())
    }
}

/// Compares a stored (or legacy absent) display profile with the profile a
/// resume is being planned for.
///
/// # Errors
///
/// Returns [`SuspendResumeRefusal::ProfileMismatch`] when the two differ.
pub(crate) fn check_display_profile(
    stored: Option<DisplayProfile>,
    current: DisplayProfile,
) -> Result<(), SuspendResumeRefusal> {
    let stored = stored.unwrap_or(DisplayProfile::Window);
    if stored == current {
        Ok(())
    } else {
        Err(SuspendResumeRefusal::ProfileMismatch { stored, current })
    }
}

/// Validates a sealed snapshot against the current hardware fingerprint.
///
/// Returns the state file to load and the media it was sealed with.
///
/// The stored `config_hash` is deliberately not consulted: it is a
/// diagnostic fingerprint, not an authenticated MAC (the metadata is plain
/// JSON). Safety comes from comparing each semantic field - RAM, vCPUs,
/// resolution, graphics, disk controller, engine and QEMU revisions - and
/// the media list against the current expectation, plus the display profile
/// the snapshot was captured under (absent on legacy records means Window).
///
/// # Errors
///
/// Returns every mismatch that blocks a safe resume: unsupported schema,
/// changed size, a display-profile mismatch (with the specific profile
/// sentence), or changed hardware shape (semantic field comparison; the
/// recorded `config_hash` is not consulted).
pub(crate) fn validate_suspend(
    dir: &Path,
    expected: &SuspendExpectation,
) -> Result<(PathBuf, Vec<String>), String> {
    let (state, meta) =
        suspend_files(dir).ok_or_else(|| String::from("no suspend snapshot found"))?;
    let raw =
        std::fs::read(&meta).map_err(|error| format!("cannot read suspend metadata: {error}"))?;
    let info: SuspendInfo =
        serde_json::from_slice(&raw).map_err(|error| format!("parse suspend metadata: {error}"))?;
    if info.schema_version != SCHEMA_VERSION || info.media.is_empty() {
        return Err(String::from("snapshot has no supported VM fingerprint"));
    }
    let state_meta = std::fs::metadata(&state)
        .map_err(|error| format!("cannot stat the suspend snapshot: {error}"))?;
    if !state_meta.is_file() || state_meta.len() == 0 || state_meta.len() != info.vmstate_size {
        return Err(String::from("snapshot file size changed"));
    }
    check_display_profile(info.display_profile, expected.display_profile)
        .map_err(SuspendResumeRefusal::message)?;
    let mut diffs: Vec<String> = Vec::new();
    if info.ram_mib != expected.ram_mib {
        diffs.push(format!(
            "RAM ({} -> {} MiB)",
            info.ram_mib, expected.ram_mib
        ));
    }
    if info.vcpus != expected.vcpus {
        diffs.push(format!("vCPUs ({} -> {})", info.vcpus, expected.vcpus));
    }
    if !same_resolution(&info.resolution, &expected.resolution) {
        diffs.push(format!(
            "resolution ({} -> {})",
            info.resolution, expected.resolution
        ));
    }
    if graphics_key(&info.graphics) != graphics_key(&expected.graphics) {
        diffs.push(format!(
            "graphics ({} -> {})",
            info.graphics, expected.graphics
        ));
    }
    if disk_bus_key(&info.disk_bus) != disk_bus_key(&expected.disk_bus) {
        diffs.push(format!(
            "disk controller ({} -> {})",
            info.disk_bus, expected.disk_bus
        ));
    }
    // The raw reims-ctl configuration file is deliberately not hashed: it
    // changes on every `reims-ctl set` round-trip (extra args are rewritten
    // around a resume, the MAC is regenerated on re-register), which made
    // sealed snapshots unresumable after any such touch. The semantic
    // fields above plus the producing engine/QEMU revisions are the
    // compatibility boundary; older records without them skip these checks.
    if !info.engine_id.is_empty()
        && !expected.engine_id.is_empty()
        && info.engine_id != expected.engine_id
    {
        diffs.push(format!(
            "engine build ({} -> {})",
            short_id(&info.engine_id),
            short_id(&expected.engine_id)
        ));
    }
    if !info.qemu_revision.is_empty()
        && !expected.qemu_revision.is_empty()
        && info.qemu_revision != expected.qemu_revision
    {
        diffs.push(format!(
            "QEMU build ({} -> {})",
            short_id(&info.qemu_revision),
            short_id(&expected.qemu_revision)
        ));
    }
    if !diffs.is_empty() {
        return Err(format!(
            "suspend snapshot is incompatible: {}",
            diffs.join("; ")
        ));
    }
    Ok((state, info.media))
}
