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
//! the same way at the next suspend.

use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reims_core::units::civil_from_days;
use serde::{Deserialize, Serialize};

use crate::fsutil::{sibling_path, stage_bytes};
use crate::qmp::{QmpStream, connect_unix, execute_command};

/// File name of the mapped-ram migration snapshot inside the VM directory.
pub(crate) const STATE_FILE: &str = "suspend.vmstate";
/// File name of the metadata record sealed next to the snapshot.
pub(crate) const META_FILE: &str = "suspend.json";
/// Current metadata schema version.
const SCHEMA_VERSION: u32 = 1;
/// Parallel file channels for the migration, as upstream uses on Windows.
const MULTIFD_CHANNELS: u64 = 8;
/// Upper bound for one migration direction; local file migration of a normal
/// guest finishes far sooner, the bound only stops a wedged QEMU forever.
const MIGRATION_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const POLL_INTERVAL: Duration = Duration::from_millis(200);
const IO_TIMEOUT: Duration = Duration::from_secs(35);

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
}

/// Hardware and configuration fingerprint a suspend/resume must match.
#[derive(Debug, Clone)]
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
}

/// File name of the pending-outcome marker journalled before a migration.
const PENDING_FILE: &str = "suspend.pending.json";

/// Pending marker: written before the migration is dispatched, removed once
/// the outcome is resolved (sealed, rolled back, or honestly abandoned).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PendingSuspend {
    /// Attached media the migration was taken with, sorted.
    media: Vec<String>,
}

fn pending_path(dir: &Path) -> PathBuf {
    dir.join(PENDING_FILE)
}

fn write_pending(dir: &Path, media: &[String]) -> Result<(), String> {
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
fn read_pending(dir: &Path) -> Result<Option<PendingSuspend>, String> {
    match std::fs::read(pending_path(dir)) {
        Ok(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|error| format!("pending suspend marker is unreadable: {error}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read the pending suspend marker: {error}")),
    }
}

fn clear_pending(dir: &Path) {
    let _ = std::fs::remove_file(pending_path(dir));
    let _ = std::fs::remove_file(sibling_path(&pending_path(dir), "tmp"));
}

/// What to do after a migration attempt reported failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MigrationFailureAction {
    /// The migration actually completed: seal the snapshot and quit the
    /// source (postmigrate state is never continued).
    SealAndQuit,
    /// The migration provably did not complete: the source still owns the
    /// guest, so continuing it is safe.
    ResumeGuest,
    /// The outcome could not be established: neither `cont` nor `quit` is
    /// safe. Leave the VM paused, keep the pending marker, and report.
    LeavePaused,
}

/// One `query-migrate` status label, parsed once so the three matching
/// sites (reconcile loop, failure action, completed check) cannot drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MigrateStatus {
    Completed,
    Failed,
    Cancelled,
    Blocked,
    None,
    /// Still in flight (`setup`/`active`/`pre-switchover`/`device`).
    Active,
    /// A label this build does not know.
    Unknown,
}

impl MigrateStatus {
    fn from_label(label: &str) -> Self {
        match label {
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" | "canceled" => Self::Cancelled,
            "blocked" => Self::Blocked,
            "none" => Self::None,
            "setup" | "active" | "pre-switchover" | "device" => Self::Active,
            _ => Self::Unknown,
        }
    }
}

/// Decides the recovery from a `query-migrate` status after a failure.
/// `None` means the status itself could not be read.
fn migration_failure_action(status: Option<MigrateStatus>) -> MigrationFailureAction {
    match status {
        Some(MigrateStatus::Completed) => MigrationFailureAction::SealAndQuit,
        Some(
            MigrateStatus::Failed
            | MigrateStatus::Cancelled
            | MigrateStatus::Blocked
            | MigrateStatus::None,
        ) => MigrationFailureAction::ResumeGuest,
        // Still migrating, unreadable, or a state this build does not
        // know: unknown — never guess.
        _ => MigrationFailureAction::LeavePaused,
    }
}

/// Decides whether a failed `cont` after an incoming restore actually
/// landed: the connection can drop after QEMU executed the command, and
/// killing a guest that is in fact running would lose it for nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContOutcome {
    /// QEMU reports the guest running; the resume succeeded.
    Landed,
    /// No evidence the guest runs; the caller treats the resume as failed
    /// (the snapshot files stay intact for a retry).
    Failed,
}

fn cont_outcome(running_after: Option<bool>) -> ContOutcome {
    if running_after == Some(true) {
        ContOutcome::Landed
    } else {
        ContOutcome::Failed
    }
}

fn state_path(dir: &Path) -> PathBuf {
    dir.join(STATE_FILE)
}

fn meta_path(dir: &Path) -> PathBuf {
    dir.join(META_FILE)
}

fn non_empty(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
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

/// Deletes the snapshot, its metadata and any staged leftovers of `dir`.
///
/// # Errors
///
/// Returns the first removal failure other than a missing file.
pub(crate) fn remove_suspend_state(dir: &Path) -> Result<(), String> {
    let state = state_path(dir);
    let meta = meta_path(dir);
    let mut first_error: Option<String> = None;
    for path in [
        meta.clone(),
        sibling_path(&meta, "tmp"),
        state.clone(),
        sibling_path(&state, "tmp"),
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
    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        day_seconds / 3_600,
        (day_seconds % 3_600) / 60,
        day_seconds % 60
    )
}

fn query_status(reader: &mut BufReader<QmpStream>) -> Result<(bool, String), String> {
    let status = execute_command(reader, "query-status", None)?;
    let running = status
        .get("running")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let label = status
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Ok((running, label))
}

/// Best-effort rollback: continues a merely paused guest so a failed suspend
/// does not strand it paused. Returns why resuming failed (the `cont` reply,
/// or the status read behind it) so callers with a primary error to report can
/// append it; `Ok` also covers "not paused", where there is nothing to resume.
fn try_resume_paused(reader: &mut BufReader<QmpStream>) -> Result<(), String> {
    match query_status(reader) {
        Ok((false, label)) if label == "paused" => {
            execute_command(reader, "cont", None).map(|_| ())
        }
        Ok(_) => Ok(()),
        Err(error) => Err(error),
    }
}

/// Appends a failed resume rollback to the primary suspend error it followed.
fn with_resume_failure(error: String, resume: Result<(), String>) -> String {
    match resume {
        Ok(()) => error,
        Err(resume_error) => format!("{error}; could not resume the paused VM: {resume_error}"),
    }
}

/// The `query-migrate` status, if the reply could be read.
fn migrate_status(reader: &mut BufReader<QmpStream>) -> Option<MigrateStatus> {
    let info = execute_command(reader, "query-migrate", None).ok()?;
    info.get("status")
        .and_then(serde_json::Value::as_str)
        .map(MigrateStatus::from_label)
}

/// Reconciles a migration whose attempt chain reported failure.
///
/// Polls `query-migrate` for a bounded grace period — reconnecting when the
/// connection dropped, which is exactly the failure being reconciled —
/// until the status is terminal, then maps it through
/// [`migration_failure_action`]. Still-unknown after the grace period is
/// reported as [`MigrationFailureAction::LeavePaused`], never guessed.
fn reconcile_failed_migration(
    socket: &Path,
    reader: &mut BufReader<QmpStream>,
    grace: Duration,
) -> MigrationFailureAction {
    let deadline = Instant::now() + grace;
    loop {
        if let Some(status) = migrate_status(reader) {
            match status {
                MigrateStatus::Active => {}
                terminal => return migration_failure_action(Some(terminal)),
            }
        } else if let Ok(fresh) = connect_unix(socket, Duration::from_secs(5)) {
            *reader = fresh;
        }
        if Instant::now() >= deadline {
            return migration_failure_action(None);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Seals a completed migration and quits the source, clearing the pending
/// marker. A seal failure still quits: a postmigrate source cannot be
/// continued, so leaving it running would strand the VM in a state nothing
/// can resume from.
fn seal_and_quit(
    reader: &mut BufReader<QmpStream>,
    dir: &Path,
    tmp_state: &Path,
    media: &[String],
    expected: &SuspendExpectation,
) -> Result<SuspendInfo, String> {
    // One retry: sealing writes beside the just-streamed state file, and
    // a transient lock on it (Windows AV/volume) is a known hiccup that
    // a second attempt seconds later usually clears.
    let info = match seal_suspend(dir, tmp_state, media, expected)
        .or_else(|_| seal_suspend(dir, tmp_state, media, expected))
    {
        Ok(info) => info,
        Err(error) => {
            clear_pending(dir);
            let suffix = match execute_command(reader, "quit", None) {
                Ok(_) => String::from("QEMU was quit; the disk image is untouched"),
                Err(quit_error) if quit_error.to_lowercase().contains("closed") => {
                    String::from("QEMU connection closed; the disk image is untouched")
                }
                Err(quit_error) => format!("QEMU also refused to quit: {quit_error}"),
            };
            // Only claim the snapshot is lost when no recoverable pair
            // survives on disk; a published state beside staged
            // metadata (`suspend_files`) can still be resumed/discarded
            // deliberately, and the error must say so.
            let verdict = if suspend_files(dir).is_some() {
                "the snapshot pair is recoverable on disk"
            } else {
                "the snapshot is not resumable"
            };
            return Err(format!(
                "seal suspend snapshot: {error}; {verdict}; {suffix}"
            ));
        }
    };
    clear_pending(dir);
    if let Err(error) = execute_command(reader, "quit", None)
        && !error.to_lowercase().contains("closed")
    {
        return Err(format!(
            "quit QEMU after suspend: {error} (the sealed snapshot is kept; discard it or stop the VM from the dashboard)"
        ));
    }
    Ok(info)
}

fn normalize_media_path(name: &str) -> String {
    let name = name.strip_prefix(r"\\?\").unwrap_or(name);
    name.replace('\\', "/")
}

/// Whether a QMP-reported filename is absolute, on either host flavour.
///
/// `Path::is_absolute` follows the build host: on Linux it rejects the
/// Windows paths QEMU reports there in fixtures (and vice versa), which made
/// the resolver join an absolute `C:/vm/disk.qcow2` onto the VM directory
/// and double the prefix. A drive root (`C:/`, `C:\`) or a UNC prefix
/// (`\\server\share`) is absolute regardless of the host; a bare drive
/// prefix (`C:disk.qcow2`) stays relative, as on Windows.
fn media_path_is_absolute(filename: &str) -> bool {
    if Path::new(filename).is_absolute() {
        return true;
    }
    let bytes = filename.as_bytes();
    let drive_root = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\');
    // Rooted on either host (`/vm/x` has no prefix for Windows `is_absolute`,
    // `\\server\share` has no root for Unix), and UNC shares.
    let rooted = filename.starts_with(['/', '\\']);
    drive_root || rooted
}

/// Lists the inserted media of every block device, backing chains included.
///
/// # Errors
///
/// Returns an error when a device has no identifiable backing media or when
/// QEMU reports no media: such a snapshot could not be resumed reliably.
pub(crate) fn attached_files(
    reader: &mut BufReader<QmpStream>,
    vm_dir: &Path,
) -> Result<Vec<String>, String> {
    let devices = execute_command(reader, "query-block", None)?;
    parse_attached_files(&devices, vm_dir)
}

/// Parses a `query-block` reply into sorted media paths.
///
/// A `json:` image is a QEMU-generated snapshot-mode overlay (for example the
/// installer attached with `snapshot=on`), not a file on disk: the wrapper is
/// skipped and its backing image is the real media. A `json:` image without a
/// backing image is genuinely non-persistent and is rejected.
fn parse_attached_files(devices: &serde_json::Value, vm_dir: &Path) -> Result<Vec<String>, String> {
    let Some(devices) = devices.as_array() else {
        return Err(String::from("QMP query-block returned no device list"));
    };
    let mut paths: Vec<String> = Vec::new();
    for device in devices {
        let Some(inserted) = device.get("inserted").filter(|value| !value.is_null()) else {
            continue;
        };
        let device_name = device
            .get("device")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        let backing_declared = inserted
            .get("backing_file")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|name| !name.is_empty());
        let mut image = inserted.get("image").filter(|value| !value.is_null());
        if image.is_none()
            || (backing_declared
                && image.is_some_and(|img| {
                    img.get("backing-image")
                        .is_none_or(serde_json::Value::is_null)
                }))
        {
            return Err(format!(
                "cannot identify the complete attached disk of {device_name}"
            ));
        }
        while let Some(current) = image {
            let filename = current
                .get("filename")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if filename.is_empty() {
                return Err(format!("block device {device_name} has no filename"));
            }
            if filename.starts_with("json:") {
                image = current
                    .get("backing-image")
                    .filter(|value| !value.is_null());
                if image.is_none() {
                    return Err(format!(
                        "block device {device_name} uses a non-persistent image without a backing file; eject it before suspending"
                    ));
                }
                continue;
            }
            let resolved = if media_path_is_absolute(filename) {
                PathBuf::from(filename)
            } else {
                vm_dir.join(filename)
            };
            paths.push(normalize_media_path(&resolved.to_string_lossy()));
            image = current
                .get("backing-image")
                .filter(|value| !value.is_null());
        }
    }
    if paths.is_empty() {
        return Err(String::from("QEMU reported no attached media"));
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

fn configure_mapped_ram(
    reader: &mut BufReader<QmpStream>,
    direct_io: bool,
) -> Result<bool, String> {
    execute_command(
        reader,
        "migrate-set-capabilities",
        Some(serde_json::json!({
            "capabilities": [
                {"capability": "mapped-ram", "state": true},
                {"capability": "multifd", "state": true},
            ]
        })),
    )
    .map_err(|error| format!("enable mapped-ram/multifd capabilities: {error}"))?;
    execute_command(
        reader,
        "migrate-set-parameters",
        Some(serde_json::json!({
            "max-bandwidth": 0,
            "multifd-channels": MULTIFD_CHANNELS,
        })),
    )
    .map_err(|error| format!("set migration parameters: {error}"))?;
    if !direct_io {
        return Ok(false);
    }
    match execute_command(
        reader,
        "migrate-set-parameters",
        Some(serde_json::json!({ "direct-io": true })),
    ) {
        Ok(_) => Ok(true),
        // Older builds reject the parameter; buffered multifd I/O still works.
        Err(_) => Ok(false),
    }
}

fn file_channels(path: &Path) -> serde_json::Value {
    let filename = path.to_string_lossy().replace('\\', "/");
    serde_json::json!([{
        "channel-type": "main",
        "addr": {"transport": "file", "filename": filename, "offset": 0}
    }])
}

/// Migration progress in permille (0..=1000) from one `query-migrate` reply.
///
/// With mapped-ram, zero pages are skipped so transferred bytes stay below
/// the total; total minus remaining tracks the saved fraction.
fn migrate_permille(info: &serde_json::Value) -> u64 {
    let Some(ram) = info.get("ram") else {
        return 0;
    };
    let total = ram
        .get("total")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let remaining = ram
        .get("remaining")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if total == 0 {
        return 0;
    }
    let done = total.saturating_sub(remaining).min(total);
    (done.saturating_mul(1000) / total).min(999)
}

fn wait_migrate_done(
    reader: &mut BufReader<QmpStream>,
    progress: Option<&AtomicU64>,
) -> Result<(), String> {
    let deadline = Instant::now() + MIGRATION_TIMEOUT;
    loop {
        let info = execute_command(reader, "query-migrate", None)?;
        if let Some(progress) = progress {
            progress.store(migrate_permille(&info), Ordering::Relaxed);
        }
        let status = info
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        match MigrateStatus::from_label(status) {
            MigrateStatus::Completed => return Ok(()),
            MigrateStatus::Blocked => {
                let reasons = info
                    .get("blocked-reasons")
                    .and_then(serde_json::Value::as_array)
                    .map(|reasons| {
                        reasons
                            .iter()
                            .filter_map(serde_json::Value::as_str)
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
                    .unwrap_or_default();
                return Err(format!("migration blocked: {reasons}"));
            }
            MigrateStatus::Failed | MigrateStatus::Cancelled => {
                let description = info
                    .get("error-desc")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unknown error");
                return Err(format!("migration {status}: {description}"));
            }
            // Active, none, and labels this build does not know all poll
            // on until the deadline, exactly as before.
            _ => {
                if Instant::now() >= deadline {
                    return Err(String::from("migration timed out"));
                }
                std::thread::sleep(POLL_INTERVAL);
            }
        }
    }
}

fn seal_suspend(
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
    let config_hash = reims_engine_mgr::sha256_bytes(fingerprint.as_bytes());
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

/// Pauses the VM, migrates its state to `suspend.vmstate.tmp`, seals the pair
/// and quits QEMU. On failure the guest is continued when it is merely paused
/// and the staged file is removed.
///
/// # Errors
///
/// Returns the QMP or publication failure; the disk image is never touched.
pub(crate) fn suspend_to_file(
    socket: &Path,
    dir: &Path,
    expected: &SuspendExpectation,
    progress: &AtomicU64,
) -> Result<SuspendInfo, String> {
    if has_suspend_state(dir) {
        return Err(String::from(
            "previous suspend data still exists; resume or discard it first",
        ));
    }
    let tmp_state = sibling_path(&state_path(dir), "tmp");
    // A marker from an interrupted attempt means a migration outcome is
    // unresolved: reconcile it before touching anything else.
    if let Some(pending) = read_pending(dir)? {
        return reconcile_pending(socket, dir, &tmp_state, &pending, expected, progress);
    }
    let _ = std::fs::remove_file(&tmp_state);
    let mut reader = connect_unix(socket, IO_TIMEOUT)?;
    let media = attached_files(&mut reader, dir)?;
    execute_command(&mut reader, "stop", None)
        .map_err(|error| format!("pause VM before suspend: {error}"))?;
    let (running, label) =
        query_status(&mut reader).map_err(|error| format!("verify paused state: {error}"))?;
    if running {
        return Err(format!("VM remained running after stop (status={label})"));
    }
    let direct_io = configure_mapped_ram(&mut reader, true)
        .map_err(|error| with_resume_failure(error, try_resume_paused(&mut reader)))?;

    // Journal before dispatch: from here on, a dropped connection is an
    // unknown outcome to reconcile, not a plain failure to roll back.
    if let Err(error) = write_pending(dir, &media) {
        let resume = try_resume_paused(&mut reader);
        return Err(with_resume_failure(error, resume));
    }
    let mut attempt = migrate_once(&mut reader, &tmp_state, progress);
    if direct_io && attempt.is_err() {
        // Buffered file I/O fallback for volumes that reject Win32 direct
        // I/O — only when the first attempt provably did not complete (a
        // completed migration must never be dispatched a second time).
        let first_done = migrate_status(&mut reader) == Some(MigrateStatus::Completed);
        if !first_done
            && execute_command(
                &mut reader,
                "migrate-set-parameters",
                Some(serde_json::json!({ "direct-io": false })),
            )
            .is_ok()
        {
            let _ = std::fs::remove_file(&tmp_state);
            attempt = migrate_once(&mut reader, &tmp_state, progress);
        }
    }
    if let Err(error) = attempt {
        match reconcile_failed_migration(socket, &mut reader, Duration::from_secs(30)) {
            MigrationFailureAction::SealAndQuit => {
                return seal_and_quit(&mut reader, dir, &tmp_state, &media, expected);
            }
            MigrationFailureAction::ResumeGuest => {
                let resume = try_resume_paused(&mut reader);
                clear_pending(dir);
                let _ = std::fs::remove_file(&tmp_state);
                return Err(with_resume_failure(error, resume));
            }
            MigrationFailureAction::LeavePaused => {
                return Err(format!(
                    "{error}; the migration outcome is unknown, so the VM was left \
                     paused and the pending marker kept — suspending again reconciles it"
                ));
            }
        }
    }

    seal_and_quit(&mut reader, dir, &tmp_state, &media, expected)
}

/// Finishes or rolls back a migration whose attempt was interrupted after
/// the pending marker was journalled.
fn reconcile_pending(
    socket: &Path,
    dir: &Path,
    tmp_state: &Path,
    pending: &PendingSuspend,
    expected: &SuspendExpectation,
    progress: &AtomicU64,
) -> Result<SuspendInfo, String> {
    let mut reader = connect_unix(socket, IO_TIMEOUT)?;
    match reconcile_failed_migration(socket, &mut reader, Duration::from_secs(30)) {
        MigrationFailureAction::SealAndQuit => {
            if !non_empty(tmp_state) {
                clear_pending(dir);
                // Surface the quit outcome instead of claiming QEMU quit
                // unconditionally: a refused/closed quit must not hide
                // behind the "snapshot missing" error below.
                let suffix = match execute_command(&mut reader, "quit", None) {
                    Ok(_) => String::from("QEMU was quit"),
                    Err(error) if error.to_lowercase().contains("closed") => {
                        String::from("the QMP connection closed")
                    }
                    Err(error) => format!("QEMU also refused to quit: {error}"),
                };
                return Err(format!(
                    "the interrupted migration completed but its snapshot file is \
                     missing; {suffix}, the disk image is untouched"
                ));
            }
            seal_and_quit(&mut reader, dir, tmp_state, &pending.media, expected)
        }
        MigrationFailureAction::ResumeGuest => {
            // Best effort only: a failed `cont` must not abort the fresh
            // suspend below, which reconnects and pauses/verifies the guest
            // itself, so there is no primary error here to append it to.
            let _ = try_resume_paused(&mut reader);
            clear_pending(dir);
            let _ = std::fs::remove_file(tmp_state);
            // Fall through to a fresh suspend on a new connection.
            suspend_to_file(socket, dir, expected, progress)
        }
        MigrationFailureAction::LeavePaused => Err(String::from(
            "a previous suspend was interrupted and its outcome is still \
             unknown; the VM was left paused and the pending marker kept",
        )),
    }
}

/// Rewrites the engine's migration refusal into an actionable sentence.
fn friendly_migration_error(error: &str) -> String {
    if error.contains("Migration state blocked") || error.contains("migration blocked") {
        String::from(
            "this engine build blocks live migration (reims-graphics-pci); \
             suspend needs a vm-suspend capable engine",
        )
    } else {
        error.to_owned()
    }
}

fn migrate_once(
    reader: &mut BufReader<QmpStream>,
    tmp_state: &Path,
    progress: &AtomicU64,
) -> Result<(), String> {
    execute_command(
        reader,
        "migrate",
        Some(serde_json::json!({ "channels": file_channels(tmp_state) })),
    )
    .map_err(|error| {
        format!(
            "start suspend migration: {}",
            friendly_migration_error(&error)
        )
    })?;
    wait_migrate_done(reader, Some(progress))
        .map_err(|error| format!("suspend migration: {}", friendly_migration_error(&error)))
}

fn connect_with_retry(socket: &Path, wait: Duration) -> Result<BufReader<QmpStream>, String> {
    let deadline = Instant::now() + wait;
    loop {
        match connect_unix(socket, IO_TIMEOUT) {
            Ok(reader) => return Ok(reader),
            Err(error) => {
                if Instant::now() >= deadline {
                    return Err(error);
                }
                std::thread::sleep(POLL_INTERVAL);
            }
        }
    }
}

/// Loads a sealed snapshot into a QEMU started with `-incoming defer` and
/// continues the guest. The caller owns that launch and must quit QEMU on
/// failure; the snapshot files stay untouched so a retry stays possible.
///
/// # Errors
///
/// Returns the QMP failure or a media mismatch against `expected_media`.
pub(crate) fn resume_from_file(
    socket: &Path,
    vm_dir: &Path,
    state: &Path,
    expected_media: &[String],
    progress: &AtomicU64,
) -> Result<(), String> {
    let mut reader = connect_with_retry(socket, Duration::from_secs(30))?;
    let attached = attached_files(&mut reader, vm_dir)?;
    if attached != expected_media {
        return Err(String::from(
            "incoming QEMU opened different media from the saved VM",
        ));
    }
    configure_mapped_ram(&mut reader, false)?;
    execute_command(
        &mut reader,
        "migrate-incoming",
        Some(serde_json::json!({
            "channels": file_channels(state),
            "exit-on-error": false,
        })),
    )
    .map_err(|error| format!("start snapshot restore: {error}"))?;
    wait_migrate_done(&mut reader, Some(progress))
        .map_err(|error| format!("restore snapshot: {error}"))?;
    if let Err(error) = execute_command(&mut reader, "cont", None) {
        // The reply can be lost after QEMU already continued the guest.
        // Verify instead of reporting a failure the caller would "fix" by
        // quitting a VM that is in fact running the restored guest.
        let running_after = query_status(&mut reader)
            .ok()
            .map(|(running, _label)| running);
        let running_after = match running_after {
            Some(running) => Some(running),
            None => connect_with_retry(socket, Duration::from_secs(5))
                .ok()
                .and_then(|mut fresh| query_status(&mut fresh).ok().map(|(running, _)| running)),
        };
        if cont_outcome(running_after) == ContOutcome::Failed {
            return Err(format!("resume VM execution after restore: {error}"));
        }
    }
    Ok(())
}

/// Best-effort QMP `quit` for a failed incoming-resume QEMU process.
///
/// # Errors
///
/// Returns the connection or command failure; callers fall back to a
/// `reims-ctl stop`.
pub(crate) fn quit_vm(socket: &Path) -> Result<(), String> {
    let mut reader = connect_unix(socket, Duration::from_secs(10))?;
    match execute_command(&mut reader, "quit", None) {
        Ok(_) => Ok(()),
        Err(error) if error.to_lowercase().contains("closed") => Ok(()),
        Err(error) => Err(error),
    }
}

/// Shortens a build identifier for mismatch messages.
fn short_id(id: &str) -> String {
    id.chars().take(12).collect()
}

/// Validates a sealed snapshot against the current hardware fingerprint.
///
/// Returns the state file to load and the media it was sealed with.
///
/// # Errors
///
/// Returns every mismatch that blocks a safe resume: unsupported schema,
/// changed size, or changed hardware shape (semantic field comparison;
/// the recorded `config_hash` is not consulted).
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
    if info.resolution != expected.resolution {
        diffs.push(format!(
            "resolution ({} -> {})",
            info.resolution, expected.resolution
        ));
    }
    if info.graphics != expected.graphics {
        diffs.push(format!(
            "graphics ({} -> {})",
            info.graphics, expected.graphics
        ));
    }
    if info.disk_bus != expected.disk_bus {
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

#[cfg(test)]
mod tests {
    use crate::fsutil::sibling_path;
    use crate::suspend::META_FILE;
    use crate::suspend::STATE_FILE;
    use crate::suspend::SuspendExpectation;
    use crate::suspend::clear_pending;
    use crate::suspend::cont_outcome;
    use crate::suspend::format_unix_label;
    use crate::suspend::friendly_migration_error;
    use crate::suspend::has_suspend_state;
    use crate::suspend::media_path_is_absolute;
    use crate::suspend::meta_path;
    use crate::suspend::migrate_permille;
    use crate::suspend::migration_failure_action;
    use crate::suspend::parse_attached_files;
    use crate::suspend::read_pending;
    use crate::suspend::read_suspend_info;
    use crate::suspend::remove_suspend_state;
    use crate::suspend::seal_suspend;
    use crate::suspend::state_path;
    use crate::suspend::suspend_files;
    use crate::suspend::suspend_to_file;
    use crate::suspend::validate_suspend;
    use crate::suspend::write_pending;
    use std::path::{Path, PathBuf};

    fn expectation(_dir: &Path) -> SuspendExpectation {
        SuspendExpectation {
            vm_name: String::from("macos-tahoe"),
            ram_mib: 8192,
            vcpus: 4,
            resolution: String::from("1920x1080"),
            graphics: String::from("Reims"),
            disk_bus: String::from("Nvme"),
            engine_id: String::from("win64-test-engine"),
            qemu_revision: String::from("0123456789abcdef0123456789abcdef01234567"),
        }
    }

    #[test]
    fn suspend_pair_requires_both_files() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        assert!(!has_suspend_state(dir));
        std::fs::write(dir.join(STATE_FILE), b"state").expect("state");
        assert!(!has_suspend_state(dir));
        std::fs::write(dir.join(META_FILE), b"meta").expect("meta");
        assert!(has_suspend_state(dir));
    }

    #[test]
    fn a_staged_pair_is_recovered_after_an_interrupted_publish() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        std::fs::write(dir.join(STATE_FILE), b"state").expect("state");
        std::fs::write(sibling_path(&meta_path(dir), "tmp"), b"meta").expect("meta tmp");
        let (state, meta) = suspend_files(dir).expect("pair");
        assert_eq!(state.file_name().expect("name"), STATE_FILE);
        assert_eq!(meta.file_name().expect("name"), "suspend.json.tmp");
    }

    #[test]
    fn attached_media_skips_json_snapshot_overlays() {
        let devices = serde_json::json!([{
            "device": "installer",
            "inserted": {
                "backing_file": "installer.img",
                "image": {
                    "filename": "json:{\"driver\":\"raw\",\"file\":{\"driver\":\"file\",\"filename\":\"C:/vm/installer.img\"}}",
                    "backing-image": {"filename": "C:/vm/installer.img"}
                }
            }
        }, {
            "device": "disk",
            "inserted": {"image": {"filename": "C:/vm/disk.qcow2"}}
        }]);
        let paths = parse_attached_files(&devices, Path::new("C:/vm")).expect("parse");
        assert_eq!(paths, ["C:/vm/disk.qcow2", "C:/vm/installer.img"]);

        let bare = serde_json::json!([{
            "device": "installer",
            "inserted": {"image": {"filename": "json:{}"}}
        }]);
        assert!(parse_attached_files(&bare, Path::new("C:/vm")).is_err());
    }

    #[test]
    fn media_path_absoluteness_is_host_independent() {
        assert!(media_path_is_absolute("C:/vm/disk.qcow2"));
        assert!(media_path_is_absolute(r"C:\vm\disk.qcow2"));
        assert!(media_path_is_absolute(r"\\server\share\disk.qcow2"));
        assert!(media_path_is_absolute("/vm/disk.qcow2"));
        assert!(!media_path_is_absolute("disk.qcow2"));
        assert!(!media_path_is_absolute("C:disk.qcow2"));
        assert!(!media_path_is_absolute("vm/disk.qcow2"));
    }

    #[test]
    fn migration_progress_uses_remaining_bytes() {
        let halfway = serde_json::json!({"ram": {"total": 1000, "remaining": 750}});
        assert_eq!(migrate_permille(&halfway), 250);
        let done = serde_json::json!({"ram": {"total": 1000, "remaining": 0}});
        assert_eq!(migrate_permille(&done), 999);
        assert_eq!(migrate_permille(&serde_json::json!({})), 0);
    }

    #[test]
    fn unix_labels_format_known_epochs() {
        assert_eq!(format_unix_label(0), "1970-01-01 00:00:00");
        assert_eq!(format_unix_label(1_700_000_000), "2023-11-14 22:13:20");
        assert_eq!(format_unix_label(-5), "1970-01-01 00:00:00");
    }

    #[test]
    fn sealed_snapshots_validate_and_detect_config_changes() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = expectation(dir);
        let tmp_state = sibling_path(&state_path(dir), "tmp");
        std::fs::write(&tmp_state, b"vmstate-bytes").expect("state tmp");
        let info = seal_suspend(dir, &tmp_state, &["C:/vm/disk.qcow2".to_owned()], &expected)
            .expect("seal");
        assert_eq!(info.vmstate_size, 13);
        let (state, media) = validate_suspend(dir, &expected).expect("validate");
        assert_eq!(state.file_name().expect("name"), STATE_FILE);
        assert_eq!(media, ["C:/vm/disk.qcow2"]);
        assert!(read_suspend_info(dir).is_some());

        let mut changed = expected.clone();
        changed.ram_mib = 4096;
        let error = validate_suspend(dir, &changed).expect_err("ram change must be rejected");
        assert!(error.contains("RAM"), "{error}");

        let mut changed = expected.clone();
        changed.engine_id = String::from("win64-other-engine");
        let error = validate_suspend(dir, &changed).expect_err("engine change must be rejected");
        assert!(error.contains("engine build"), "{error}");
    }

    #[test]
    fn seal_suspend_treats_a_published_state_as_source_when_the_tmp_is_gone() {
        // A first seal renamed the state into place, then failed
        // publishing metadata; the retry finds no tmp state. Sealing
        // must proceed from the published file and publish metadata.
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = expectation(dir);
        let published = state_path(dir);
        std::fs::write(&published, b"already-published").expect("published state");
        let tmp_state = sibling_path(&published, "tmp");
        assert!(!tmp_state.exists());
        let info = seal_suspend(dir, &tmp_state, &["C:/vm/disk.qcow2".to_owned()], &expected)
            .expect("seal from the published state");
        assert_eq!(info.vmstate_size, 17);
        assert_eq!(
            std::fs::read(&published).expect("state intact"),
            b"already-published"
        );
        assert!(meta_path(dir).is_file());
        assert!(validate_suspend(dir, &expected).is_ok());
    }

    #[test]
    fn blocked_migration_errors_name_the_missing_capability() {
        let friendly = friendly_migration_error(
            "QMP rejected the command: {\"class\":\"GenericError\",\"desc\":\"Migration state blocked by reims-graphics-pci\"}",
        );
        assert!(friendly.contains("vm-suspend"));
        assert_eq!(friendly_migration_error("disk full"), "disk full");
    }

    /// The `execute` names of captured fake-QMP requests, in order.
    fn executed_names(requests: &[serde_json::Value]) -> Vec<String> {
        requests
            .iter()
            .map(|request| {
                request["execute"]
                    .as_str()
                    .expect("command name")
                    .to_owned()
            })
            .collect()
    }

    /// Minimal QMP peer that plays a suspend migration over the shared
    /// fake harness. `drop_after_migrate` simulates the connection dying
    /// right after `migrate` is dispatched (state file written, no reply);
    /// `reconnect_status` is the `query-migrate` status later connections
    /// report (the normal single-connection run reports `completed`);
    /// `query_status`, when set, overrides the harness's paused
    /// auto-reply for every `query-status` on this connection.
    /// Returns every request the connection received, in order.
    fn serve_suspend<S: crate::qmp::FakeQmpStream>(
        stream: S,
        disk: PathBuf,
        reconnect_status: Option<&'static str>,
        drop_after_migrate: bool,
        query_status: Option<serde_json::Value>,
    ) -> Vec<serde_json::Value> {
        crate::qmp::serve_fake_qmp(stream, move |request, _captured| {
            let command = request["execute"].as_str().expect("command name");
            match command {
                "query-block" => crate::qmp::FakeAction::Reply(serde_json::json!({
                    "return": [{"device": "disk", "inserted": {"image": {"filename": disk.to_string_lossy()}}}]
                })),
                // Default: defer to the fake harness auto-reply
                // (paused, not running). A test may override the shape
                // (still-running, non-paused label) via `query_status`.
                "query-status" => match &query_status {
                    Some(reply) => crate::qmp::FakeAction::Reply(reply.clone()),
                    None => crate::qmp::FakeAction::AutoReply,
                },
                "query-migrate" => {
                    let status = reconnect_status.unwrap_or("completed");
                    crate::qmp::FakeAction::Reply(serde_json::json!({
                        "return": {"status": status, "ram": {"total": 1000, "remaining": 0}}
                    }))
                }
                "migrate" => {
                    let filename = request["arguments"]["channels"][0]["addr"]["filename"]
                        .as_str()
                        .expect("channel filename");
                    std::fs::write(filename, b"vmstate").expect("write state");
                    if drop_after_migrate {
                        // Drop the connection without replying: from the
                        // client's side the migration outcome is unknown.
                        crate::qmp::FakeAction::DropWithoutReply
                    } else {
                        crate::qmp::FakeAction::Reply(serde_json::json!({"return": {}}))
                    }
                }
                "quit" => crate::qmp::FakeAction::ReplyThenClose(serde_json::json!({"return": {}})),
                _ => crate::qmp::FakeAction::Reply(serde_json::json!({"return": {}})),
            }
        })
    }

    #[test]
    fn fake_qmp_suspend_seals_a_snapshot() {
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = expectation(dir);
        let disk = dir.join("disk.qcow2");
        std::fs::write(&disk, b"disk").expect("disk");
        let socket = dir.join("qmp.sock");
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("qmp listener");
        let server_disk = disk.clone();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            serve_suspend(stream, server_disk, None, false, None)
        });
        let progress = std::sync::atomic::AtomicU64::new(0);
        let info = suspend_to_file(&socket, dir, &expected, &progress).expect("suspend");
        let requests = server.join().expect("server thread");
        let executed = executed_names(&requests);
        assert_eq!(info.vmstate_size, 7);
        assert_eq!(info.media, [disk.to_string_lossy().replace('\\', "/")]);
        assert!(state_path(dir).is_file());
        assert!(meta_path(dir).is_file());
        assert_eq!(
            executed.as_slice(),
            [
                "qmp_capabilities",
                "query-block",
                "stop",
                "query-status",
                "migrate-set-capabilities",
                "migrate-set-parameters",
                "migrate-set-parameters",
                "migrate",
                "query-migrate",
                "quit",
            ]
        );
    }

    #[test]
    fn dropped_mid_migration_completed_reconciles_to_seal_and_quit() {
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = expectation(dir);
        let disk = dir.join("disk.qcow2");
        std::fs::write(&disk, b"disk").expect("disk");
        let socket = dir.join("qmp.sock");
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("qmp listener");
        let server_disk = disk.clone();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for connection in 0..2 {
                let (stream, _) = listener.accept().expect("accept");
                let reconnect_status = (connection != 0).then_some("completed");
                requests.extend(serve_suspend(
                    stream,
                    server_disk.clone(),
                    reconnect_status,
                    connection == 0,
                    None,
                ));
            }
            requests
        });
        let progress = std::sync::atomic::AtomicU64::new(0);
        let info = suspend_to_file(&socket, dir, &expected, &progress).expect("suspend");
        let requests = server.join().expect("server thread");
        let executed = executed_names(&requests);
        assert_eq!(info.vmstate_size, 7);
        assert_eq!(info.media, [disk.to_string_lossy().replace('\\', "/")]);
        assert!(state_path(dir).is_file());
        assert!(meta_path(dir).is_file());
        assert!(has_suspend_state(dir));
        assert!(read_pending(dir).expect("readable").is_none());
        assert!(!super::pending_path(dir).exists());
        assert_eq!(
            executed.as_slice(),
            [
                "qmp_capabilities",
                "query-block",
                "stop",
                "query-status",
                "migrate-set-capabilities",
                "migrate-set-parameters",
                "migrate-set-parameters",
                "migrate",
                "qmp_capabilities",
                "query-migrate",
                "quit",
            ]
        );
    }

    #[test]
    fn dropped_mid_migration_failed_reconciles_to_resume_guest() {
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = expectation(dir);
        let disk = dir.join("disk.qcow2");
        std::fs::write(&disk, b"disk").expect("disk");
        let socket = dir.join("qmp.sock");
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("qmp listener");
        let server_disk = disk.clone();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for connection in 0..2 {
                let (stream, _) = listener.accept().expect("accept");
                let reconnect_status = (connection != 0).then_some("failed");
                requests.extend(serve_suspend(
                    stream,
                    server_disk.clone(),
                    reconnect_status,
                    connection == 0,
                    None,
                ));
            }
            requests
        });
        let progress = std::sync::atomic::AtomicU64::new(0);
        let error = suspend_to_file(&socket, dir, &expected, &progress)
            .expect_err("failed migration must surface");
        let requests = server.join().expect("server thread");
        let executed = executed_names(&requests);
        assert!(error.contains("suspend migration"), "{error}");
        assert!(!has_suspend_state(dir));
        assert!(!state_path(dir).exists());
        assert!(!meta_path(dir).exists());
        assert!(!sibling_path(&state_path(dir), "tmp").exists());
        assert!(read_pending(dir).expect("readable").is_none());
        assert!(!super::pending_path(dir).exists());
        assert_eq!(
            executed.as_slice(),
            [
                "qmp_capabilities",
                "query-block",
                "stop",
                "query-status",
                "migrate-set-capabilities",
                "migrate-set-parameters",
                "migrate-set-parameters",
                "migrate",
                "qmp_capabilities",
                "query-migrate",
                "query-status",
                "cont",
            ]
        );
    }

    #[test]
    fn still_running_after_stop_refuses_to_suspend() {
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = expectation(dir);
        let disk = dir.join("disk.qcow2");
        std::fs::write(&disk, b"disk").expect("disk");
        let socket = dir.join("qmp.sock");
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("qmp listener");
        let server_disk = disk.clone();
        // The stop verification sees a VM that is still running: the
        // suspend must refuse here, before any migration or sealing.
        let still_running = serde_json::json!({"return": {"status": "running", "running": true}});
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            serve_suspend(stream, server_disk, None, false, Some(still_running))
        });
        let progress = std::sync::atomic::AtomicU64::new(0);
        let error = suspend_to_file(&socket, dir, &expected, &progress)
            .expect_err("a still-running VM must refuse to suspend");
        let requests = server.join().expect("server thread");
        let executed = executed_names(&requests);
        assert!(
            error.contains("VM remained running after stop (status=running)"),
            "{error}"
        );
        assert_eq!(
            executed.as_slice(),
            ["qmp_capabilities", "query-block", "stop", "query-status"]
        );
        assert!(!has_suspend_state(dir));
        assert!(!state_path(dir).exists());
        assert!(read_pending(dir).expect("readable").is_none());
    }

    #[test]
    fn non_paused_label_after_failed_migration_does_not_resume_the_guest() {
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = expectation(dir);
        let disk = dir.join("disk.qcow2");
        std::fs::write(&disk, b"disk").expect("disk");
        let socket = dir.join("qmp.sock");
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("qmp listener");
        let server_disk = disk.clone();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for connection in 0..2 {
                let (stream, _) = listener.accept().expect("accept");
                let reconnect_status = (connection != 0).then_some("failed");
                // The reconnected peer reports a non-paused label in
                // the resume-rollback check: `try_resume_paused` only
                // continues a VM that is exactly `paused`, so no `cont`
                // may follow this `query-status`.
                let query_status = (connection != 0).then(
                    || serde_json::json!({"return": {"status": "prelaunch", "running": false}}),
                );
                requests.extend(serve_suspend(
                    stream,
                    server_disk.clone(),
                    reconnect_status,
                    connection == 0,
                    query_status,
                ));
            }
            requests
        });
        let progress = std::sync::atomic::AtomicU64::new(0);
        let error = suspend_to_file(&socket, dir, &expected, &progress)
            .expect_err("failed migration must surface");
        let requests = server.join().expect("server thread");
        let executed = executed_names(&requests);
        assert!(error.contains("suspend migration"), "{error}");
        assert!(!has_suspend_state(dir));
        assert_eq!(
            executed.as_slice(),
            [
                "qmp_capabilities",
                "query-block",
                "stop",
                "query-status",
                "migrate-set-capabilities",
                "migrate-set-parameters",
                "migrate-set-parameters",
                "migrate",
                "qmp_capabilities",
                "query-migrate",
                "query-status",
            ],
            "no `cont` may be sent for a non-paused label"
        );
    }

    #[test]
    fn removing_suspend_state_clears_the_pair() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        std::fs::write(dir.join(STATE_FILE), b"state").expect("state");
        std::fs::write(dir.join(META_FILE), b"meta").expect("meta");
        remove_suspend_state(dir).expect("remove");
        assert!(!has_suspend_state(dir));
        remove_suspend_state(dir).expect("remove is idempotent");
    }

    #[test]
    fn migration_failure_action_only_seals_on_proven_completion() {
        use crate::suspend::MigrateStatus;
        use crate::suspend::MigrationFailureAction::{LeavePaused, ResumeGuest, SealAndQuit};
        assert_eq!(
            migration_failure_action(Some(MigrateStatus::from_label("completed"))),
            SealAndQuit
        );
        for status in ["failed", "cancelled", "canceled", "blocked", "none"] {
            assert_eq!(
                migration_failure_action(Some(MigrateStatus::from_label(status))),
                ResumeGuest,
                "{status}"
            );
        }
        for status in ["active", "setup", "pre-switchover", "device", "mystery"] {
            assert_eq!(
                migration_failure_action(Some(MigrateStatus::from_label(status))),
                LeavePaused,
                "{status}"
            );
        }
        assert_eq!(migration_failure_action(None), LeavePaused);
    }

    #[test]
    fn cont_outcome_trusts_only_a_running_guest() {
        use crate::suspend::ContOutcome::{Failed, Landed};
        assert_eq!(cont_outcome(Some(true)), Landed);
        assert_eq!(cont_outcome(Some(false)), Failed);
        assert_eq!(cont_outcome(None), Failed);
    }

    #[test]
    fn pending_marker_round_trips_and_clears() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        assert!(read_pending(dir).expect("readable").is_none());
        let media = vec![String::from("disk.qcow2")];
        write_pending(dir, &media).expect("write pending");
        let pending = read_pending(dir)
            .expect("readable")
            .expect("pending marker");
        assert_eq!(pending.media, media);
        clear_pending(dir);
        assert!(read_pending(dir).expect("readable").is_none());
        // A corrupt marker is an error, not "no marker": starting a fresh
        // migration over an unreadable journal is how guests get lost.
        std::fs::write(super::pending_path(dir), b"not json").expect("write corrupt marker");
        assert!(read_pending(dir).is_err());
    }
}
