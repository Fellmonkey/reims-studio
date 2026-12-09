//! QMP migration state machine: suspend, reconcile, resume and quit.

use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::format::{
    clear_pending, has_suspend_state, non_empty, read_pending, seal_suspend, state_path,
    write_pending,
};
use super::{PendingSuspend, SuspendExpectation, SuspendInfo, attached_files, suspend_files};
use crate::fsutil::sibling_path;
use crate::qmp::{QmpStream, connect_unix, execute_command};

/// Parallel file channels for the migration, as upstream uses on Windows.
const MULTIFD_CHANNELS: u64 = 8;
/// Upper bound for one migration direction; local file migration of a normal
/// guest finishes far sooner, the bound only stops a wedged QEMU forever.
const MIGRATION_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const POLL_INTERVAL: Duration = Duration::from_millis(200);
const IO_TIMEOUT: Duration = Duration::from_secs(35);

/// What to do after a migration attempt reported failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MigrationFailureAction {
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
pub(super) enum MigrateStatus {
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
    pub(super) fn from_label(label: &str) -> Self {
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
pub(super) fn migration_failure_action(status: Option<MigrateStatus>) -> MigrationFailureAction {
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
pub(super) enum ContOutcome {
    /// QEMU reports the guest running; the resume succeeded.
    Landed,
    /// No evidence the guest runs; the caller treats the resume as failed
    /// (the snapshot files stay intact for a retry).
    Failed,
}

pub(super) fn cont_outcome(running_after: Option<bool>) -> ContOutcome {
    if running_after == Some(true) {
        ContOutcome::Landed
    } else {
        ContOutcome::Failed
    }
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
pub(super) fn migrate_permille(info: &serde_json::Value) -> u64 {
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
pub(super) fn friendly_migration_error(error: &str) -> String {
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
