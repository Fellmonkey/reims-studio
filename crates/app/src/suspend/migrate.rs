//! QMP migration state machine: suspend, reconcile, resume and quit.

use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::format::{
    clear_pending, has_suspend_state, read_pending, read_suspend_info, remove_suspend_state,
    seal_suspend, snapshot_file_present, state_path, write_pending,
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
/// Read/write timeout of connections dialed by the outcome poller. Shorter
/// than [`IO_TIMEOUT`] on purpose: a wedged read must fail fast enough for
/// the poller to drop the connection and reconnect (QEMU's main loop can
/// stall replies for tens of seconds around the migration switchover, past
/// even the 35s initial-connection timeout — that stall is exactly the
/// failure the poller exists to ride out). The greeting gets the same
/// budget; a busy QEMU that cannot greet within it is retried until the
/// poll deadline instead.
const POLL_IO_TIMEOUT: Duration = Duration::from_secs(10);
/// Grace period for reconciling a migration whose attempt chain already
/// failed: long enough to outlast several wedged reads plus reconnects,
/// unlike a budget shorter than a single read timeout, which expires
/// before the first retry can even be attempted.
const RECONCILE_GRACE: Duration = Duration::from_secs(120);
/// Consecutive failed reconnects after which the poller stops early with
/// `Unknown` instead of burning the whole budget: a dead QEMU refuses
/// instantly, so this bounds the dead-QEMU case to seconds, while a busy
/// (greeting is slow, not refused) QEMU is still bounded by the deadline.
const MAX_POLL_CONNECT_FAILURES: u32 = 10;
/// Budget for the one-shot live probes (`vm resume` fast paths): a single
/// dial + query round-trip, never a poll. Inconclusive probes fall through
/// to the normal sealed-pair path, whose own failure stays retryable.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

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

/// The classified outcome of one migration direction, from the evidence
/// one poll round could read. Pure: [`classify_migration_outcome`] is the
/// single decision every caller (suspend wait, suspend reconcile, resume
/// reconcile, discard) maps to its own next step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MigrationOutcome {
    /// The migration completed and its snapshot file is on disk: seal it
    /// and quit the source.
    Completed,
    /// The migration completed but no snapshot file exists: nothing can
    /// be sealed or resumed from, and the source (postmigrate) must never
    /// be continued — quit it and report the loss honestly.
    CompletedMissingSnapshot,
    /// The migration provably did not complete (failed/cancelled/blocked):
    /// the source still owns the guest.
    Failed,
    /// The migration is still in flight.
    StillRunning,
    /// `query-migrate` says `none`: no migration is running. The wait
    /// poll keeps polling through it (a just-dispatched migration can
    /// read `none` briefly); a reconcile poll treats it as `Failed`.
    NoMigration,
    /// The evidence could not be read (timeout, dropped connection,
    /// unknown label): neither `cont` nor `quit` is safe to guess.
    Unknown,
}

/// Classifies one migration outcome from the two independent QMP proofs.
///
/// `migrate` is the `query-migrate` status (`None` when the read itself
/// failed — a socket timeout is the motivating case), `vm_status` the
/// `query-status` label, `snapshot_present` whether the snapshot file is
/// on disk right now. Terminal `query-migrate` labels outrank the VM
/// label; otherwise `postmigrate` — a state only a completed migration
/// can enter — is completion proof even when the migrate read timed out
/// (the live incident: migration done, QEMU in postmigrate, the reply to
/// `query-migrate` lost to a read timeout).
pub(super) fn classify_migration_outcome(
    migrate: Option<MigrateStatus>,
    vm_status: Option<&str>,
    snapshot_present: bool,
) -> MigrationOutcome {
    let completed = if snapshot_present {
        MigrationOutcome::Completed
    } else {
        MigrationOutcome::CompletedMissingSnapshot
    };
    match migrate {
        Some(MigrateStatus::Completed) => completed,
        Some(MigrateStatus::Failed | MigrateStatus::Cancelled | MigrateStatus::Blocked) => {
            MigrationOutcome::Failed
        }
        _ if vm_status == Some("postmigrate") => completed,
        Some(MigrateStatus::Active) => MigrationOutcome::StillRunning,
        Some(MigrateStatus::None) => MigrationOutcome::NoMigration,
        _ => MigrationOutcome::Unknown,
    }
}

/// Decides the recovery from a `query-migrate` status after a failure.
/// `None` means the status itself could not be read. Kept as the
/// status-only view of [`classify_migration_outcome`] for callers that
/// never read `query-status`.
pub(super) fn migration_failure_action(status: Option<MigrateStatus>) -> MigrationFailureAction {
    match classify_migration_outcome(status, None, true) {
        MigrationOutcome::Completed => MigrationFailureAction::SealAndQuit,
        MigrationOutcome::Failed | MigrationOutcome::NoMigration => {
            MigrationFailureAction::ResumeGuest
        }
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

/// [`try_resume_paused`] over the poller's optional connection: `Ok` when
/// there is no live connection to continue (nothing safe to send `cont` on).
fn resume_paused_conn(conn: &mut Option<BufReader<QmpStream>>) -> Result<(), String> {
    match conn.as_mut() {
        Some(reader) => try_resume_paused(reader),
        None => Ok(()),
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

/// What one outcome poll produced: the classification plus the last
/// `query-migrate` reply (for blocked/failed detail) and the last read
/// error (for honest "unknown" reports).
struct PollResult {
    outcome: MigrationOutcome,
    last_info: Option<serde_json::Value>,
    last_error: Option<String>,
}

/// Polls the migration outcome until it is terminal or `budget` expires.
///
/// A read timeout or dropped connection never ends the poll: the
/// connection is dropped (a timed-out read leaves the stream desynced —
/// a late reply would be misread as the next command's), reconnected,
/// and queried again, until the budget or [`MAX_POLL_CONNECT_FAILURES`]
/// consecutive refused reconnects (a dead QEMU) stops it. Terminal
/// `query-migrate` labels settle the outcome in one round; only
/// non-terminal readings also read `query-status`, so a `postmigrate`
/// VM is recognised even when every `query-migrate` read times out.
///
/// `none_is_failure` separates the wait poll (a just-dispatched migration
/// may read `none` briefly — keep polling) from a reconcile poll long
/// after dispatch (a lingering `none` proved no migration ever ran).
/// `snapshot_present` is consulted at classification time, not captured
/// up front: the snapshot file appears as the migration writes it.
#[allow(clippy::too_many_arguments)]
fn poll_migration_outcome(
    socket: &Path,
    conn: &mut Option<BufReader<QmpStream>>,
    budget: Duration,
    snapshot_present: &dyn Fn() -> bool,
    none_is_failure: bool,
    progress: Option<&AtomicU64>,
) -> PollResult {
    let deadline = Instant::now() + budget;
    let mut last_info: Option<serde_json::Value> = None;
    let mut last_error: Option<String> = None;
    let mut last_nonterminal = MigrationOutcome::Unknown;
    let mut connect_failures: u32 = 0;
    loop {
        if conn.is_none() {
            match connect_unix(socket, POLL_IO_TIMEOUT) {
                Ok(fresh) => {
                    *conn = Some(fresh);
                    connect_failures = 0;
                }
                Err(error) => {
                    last_error = Some(error);
                    connect_failures += 1;
                    if connect_failures >= MAX_POLL_CONNECT_FAILURES {
                        return PollResult {
                            outcome: MigrationOutcome::Unknown,
                            last_info,
                            last_error,
                        };
                    }
                    if Instant::now() >= deadline {
                        return PollResult {
                            outcome: last_nonterminal,
                            last_info,
                            last_error,
                        };
                    }
                    std::thread::sleep(POLL_INTERVAL);
                    continue;
                }
            }
        }
        let info_result = match conn.as_mut() {
            Some(reader) => execute_command(reader, "query-migrate", None),
            // The ensure-branch above only falls through with a
            // connection; treat a violation as a lost round, not a panic.
            None => {
                if Instant::now() >= deadline {
                    return PollResult {
                        outcome: last_nonterminal,
                        last_info,
                        last_error,
                    };
                }
                std::thread::sleep(POLL_INTERVAL);
                continue;
            }
        };
        match info_result {
            Ok(info) => {
                if let Some(progress) = progress {
                    progress.store(migrate_permille(&info), Ordering::Relaxed);
                }
                let label = info
                    .get("status")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let status = MigrateStatus::from_label(&label);
                last_info = Some(info);
                match status {
                    MigrateStatus::Completed
                    | MigrateStatus::Failed
                    | MigrateStatus::Cancelled
                    | MigrateStatus::Blocked => {
                        // Terminal migrate labels settle the outcome in
                        // one round through the status-only mapping; the
                        // snapshot presence check is the caller's to add.
                        let outcome = match migration_failure_action(Some(status)) {
                            MigrationFailureAction::SealAndQuit => {
                                if snapshot_present() {
                                    MigrationOutcome::Completed
                                } else {
                                    MigrationOutcome::CompletedMissingSnapshot
                                }
                            }
                            MigrationFailureAction::ResumeGuest => MigrationOutcome::Failed,
                            MigrationFailureAction::LeavePaused => MigrationOutcome::Unknown,
                        };
                        return PollResult {
                            outcome,
                            last_info,
                            last_error,
                        };
                    }
                    _ => {
                        let vm_result = match conn.as_mut() {
                            Some(reader) => query_status(reader),
                            None => Err(String::from("QMP connection closed")),
                        };
                        match vm_result {
                            Ok((_, vm_label)) => {
                                let outcome = classify_migration_outcome(
                                    Some(status),
                                    Some(&vm_label),
                                    snapshot_present(),
                                );
                                match outcome {
                                    MigrationOutcome::Completed
                                    | MigrationOutcome::CompletedMissingSnapshot
                                    | MigrationOutcome::Failed => {
                                        return PollResult {
                                            outcome,
                                            last_info,
                                            last_error,
                                        };
                                    }
                                    MigrationOutcome::NoMigration if none_is_failure => {
                                        return PollResult {
                                            outcome: MigrationOutcome::Failed,
                                            last_info,
                                            last_error,
                                        };
                                    }
                                    nonterminal => last_nonterminal = nonterminal,
                                }
                            }
                            Err(error) => {
                                last_error = Some(error);
                                *conn = None;
                            }
                        }
                    }
                }
            }
            Err(error) => {
                // Timed out or dropped: the stream may hold a late reply
                // to this very query — never reuse it. The next round
                // reconnects from scratch.
                last_error = Some(error);
                *conn = None;
            }
        }
        if Instant::now() >= deadline {
            return PollResult {
                outcome: last_nonterminal,
                last_info,
                last_error,
            };
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Sends `quit` over the poller's connection, reconnecting once (short
/// timeout) when the poller left none. A completed migration's source
/// must be quit even when the poll that proved completion then lost the
/// connection.
fn quit_over_conn(socket: &Path, conn: &mut Option<BufReader<QmpStream>>) -> Result<(), String> {
    if conn.is_none() {
        *conn = Some(connect_unix(socket, POLL_IO_TIMEOUT)?);
    }
    let reader = match conn.as_mut() {
        Some(reader) => reader,
        None => return Err(String::from("QEMU closed the QMP connection")),
    };
    execute_command(reader, "quit", None).map(|_| ())
}

/// The honest aftermath of a completed migration with no snapshot file:
/// journal cleared, source quit attempted, disk untouched. Shared by
/// every reconcile site so the wording (and the quit) cannot drift.
fn missing_snapshot_error(
    socket: &Path,
    conn: &mut Option<BufReader<QmpStream>>,
    dir: &Path,
) -> String {
    clear_pending(dir);
    let suffix = match quit_over_conn(socket, conn) {
        Ok(()) => String::from("QEMU was quit"),
        Err(error) if error.to_lowercase().contains("closed") => {
            String::from("the QMP connection closed")
        }
        Err(error) => format!("QEMU also refused to quit: {error}"),
    };
    format!(
        "the interrupted migration completed but its snapshot file is \
         missing; {suffix}, the disk image is untouched"
    )
}

/// Seals a completed migration and quits the source, clearing the pending
/// marker. A seal failure still quits: a postmigrate source cannot be
/// continued, so leaving it running would strand the VM in a state nothing
/// can resume from.
fn seal_and_quit(
    socket: &Path,
    conn: &mut Option<BufReader<QmpStream>>,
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
            let suffix = match quit_over_conn(socket, conn) {
                Ok(()) => String::from("QEMU was quit; the disk image is untouched"),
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
    if let Err(error) = quit_over_conn(socket, conn)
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

/// Why a migration wait or dispatch ended without completion. The split
/// matters twice over: a `Terminal` failure (QEMU itself refused or the
/// migration provably failed on a live connection) is the only shape the
/// buffered-I/O fallback may retry, and an `Unresolved` one must be
/// reconciled by polling before anything is dispatched or continued.
enum MigrationWaitError {
    Terminal(String),
    Unresolved(String),
}

impl MigrationWaitError {
    fn message(self) -> String {
        match self {
            Self::Terminal(message) | Self::Unresolved(message) => message,
        }
    }

    fn is_terminal(&self) -> bool {
        matches!(self, Self::Terminal(_))
    }
}

/// Polls one migration direction to completion over [`poll_migration_outcome`]:
/// read timeouts and dropped connections are ridden out by reconnecting
/// within the [`MIGRATION_TIMEOUT`] budget instead of failing the attempt.
fn wait_migrate_done(
    socket: &Path,
    conn: &mut Option<BufReader<QmpStream>>,
    snapshot_present: &dyn Fn() -> bool,
    progress: Option<&AtomicU64>,
) -> Result<(), MigrationWaitError> {
    let poll = poll_migration_outcome(
        socket,
        conn,
        MIGRATION_TIMEOUT,
        snapshot_present,
        false,
        progress,
    );
    match poll.outcome {
        MigrationOutcome::Completed => Ok(()),
        MigrationOutcome::Failed => {
            let info = poll.last_info.unwrap_or(serde_json::json!({}));
            let status = info
                .get("status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if status == "blocked" {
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
                Err(MigrationWaitError::Terminal(format!(
                    "migration blocked: {reasons}"
                )))
            } else {
                let description = info
                    .get("error-desc")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unknown error");
                Err(MigrationWaitError::Terminal(format!(
                    "migration {status}: {description}"
                )))
            }
        }
        MigrationOutcome::CompletedMissingSnapshot => Err(MigrationWaitError::Unresolved(
            String::from("migration completed but its snapshot file is missing"),
        )),
        MigrationOutcome::StillRunning | MigrationOutcome::NoMigration => Err(
            MigrationWaitError::Unresolved(String::from("migration timed out")),
        ),
        MigrationOutcome::Unknown => Err(MigrationWaitError::Unresolved(match poll.last_error {
            Some(error) => format!("migration outcome unknown: {error}"),
            None => String::from("migration outcome unknown"),
        })),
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
    // From here the outcome poller owns the connection as an `Option` so
    // it can drop a desynced stream before reconnecting.
    let mut conn = Some(reader);

    // Journal before dispatch: from here on, a dropped connection is an
    // unknown outcome to reconcile, not a plain failure to roll back.
    if let Err(error) = write_pending(dir, &media) {
        let resume = resume_paused_conn(&mut conn);
        return Err(with_resume_failure(error, resume));
    }
    let mut attempt = migrate_once(socket, &mut conn, dir, &tmp_state, progress);
    if direct_io && attempt.as_ref().is_err_and(MigrationWaitError::is_terminal) {
        // Buffered file I/O fallback for volumes that reject Win32 direct
        // I/O — only when the first attempt provably did not complete on
        // a live connection (a completed or unresolved migration must
        // never be dispatched a second time; unresolved outcomes are
        // reconciled by polling below instead).
        let fallback_ok = match conn.as_mut() {
            Some(reader) => execute_command(
                reader,
                "migrate-set-parameters",
                Some(serde_json::json!({ "direct-io": false })),
            )
            .is_ok(),
            None => false,
        };
        if fallback_ok {
            let _ = std::fs::remove_file(&tmp_state);
            attempt = migrate_once(socket, &mut conn, dir, &tmp_state, progress);
        }
    }
    match attempt {
        Ok(()) => seal_and_quit(socket, &mut conn, dir, &tmp_state, &media, expected),
        Err(error) => {
            let error = error.message();
            let poll = poll_migration_outcome(
                socket,
                &mut conn,
                RECONCILE_GRACE,
                &|| snapshot_file_present(dir),
                true,
                None,
            );
            match poll.outcome {
                MigrationOutcome::Completed => {
                    seal_and_quit(socket, &mut conn, dir, &tmp_state, &media, expected)
                }
                MigrationOutcome::CompletedMissingSnapshot => {
                    Err(missing_snapshot_error(socket, &mut conn, dir))
                }
                MigrationOutcome::Failed => {
                    let resume = resume_paused_conn(&mut conn);
                    clear_pending(dir);
                    let _ = std::fs::remove_file(&tmp_state);
                    Err(with_resume_failure(error, resume))
                }
                // Still migrating, unreadable, or (impossible after the
                // reconcile poll's none handling) no migration: unknown —
                // never guess with `cont` or `quit`. The last read error
                // rides along so a wedged QMP is diagnosable, not opaque.
                MigrationOutcome::StillRunning
                | MigrationOutcome::Unknown
                | MigrationOutcome::NoMigration => {
                    let detail = match &poll.last_error {
                        Some(last) => format!(" (last QMP read failed: {last})"),
                        None => String::new(),
                    };
                    Err(format!(
                        "{error}; the migration outcome is unknown{detail}, so the VM was left \
                         paused and the pending marker kept — suspending again reconciles it"
                    ))
                }
            }
        }
    }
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
    let mut conn = Some(connect_unix(socket, IO_TIMEOUT)?);
    let poll = poll_migration_outcome(
        socket,
        &mut conn,
        RECONCILE_GRACE,
        &|| snapshot_file_present(dir),
        true,
        None,
    );
    match poll.outcome {
        MigrationOutcome::Completed => {
            seal_and_quit(socket, &mut conn, dir, tmp_state, &pending.media, expected)
        }
        MigrationOutcome::CompletedMissingSnapshot => {
            Err(missing_snapshot_error(socket, &mut conn, dir))
        }
        MigrationOutcome::Failed => {
            // Best effort only: a failed `cont` must not abort the fresh
            // suspend below, which reconnects and pauses/verifies the guest
            // itself, so there is no primary error here to append it to.
            let _ = resume_paused_conn(&mut conn);
            clear_pending(dir);
            let _ = std::fs::remove_file(tmp_state);
            // Fall through to a fresh suspend on a new connection.
            suspend_to_file(socket, dir, expected, progress)
        }
        MigrationOutcome::StillRunning
        | MigrationOutcome::Unknown
        | MigrationOutcome::NoMigration => Err(String::from(
            "a previous suspend was interrupted and its outcome is still \
             unknown; the VM was left paused and the pending marker kept",
        )),
    }
}

/// Reconciles on-disk suspend traces against a possibly live source QEMU
/// before a resume, so an interrupted suspend never dead-ends as
/// "no suspend snapshot found" while the migration actually completed:
///
/// * sealed pair + live postmigrate source (a quit lost after sealing):
///   the source is quit, the pair stands.
/// * pending marker and/or an unsealed snapshot file + a completed
///   migration (postmigrate or `completed`): the snapshot is sealed —
///   from the marker's media, or, when no marker survived, from the
///   media the live QEMU reports — and the source quit.
/// * a completed migration with no snapshot file: source quit, honest
///   error. A failed migration with a marker: guest continued in place,
///   marker cleared, honest error. Still running / unreadable: marker
///   kept, honest error.
///
/// Returns `Ok(Some(info))` when a snapshot was just sealed (or an
/// already-sealed source was quit) and `Ok(None)` when there was nothing
/// to reconcile — the caller proceeds with the normal sealed-pair
/// validation, which then reports a genuinely missing snapshot itself.
///
/// # Errors
///
/// Returns the honest outcome above whenever resuming from a snapshot is
/// not (yet) the right next step; the caller surfaces it verbatim.
pub(crate) fn reconcile_completed_suspend(
    socket: &Path,
    dir: &Path,
    expected: &SuspendExpectation,
) -> Result<Option<SuspendInfo>, String> {
    let pending = read_pending(dir)?;
    let sealed = has_suspend_state(dir);
    let present = snapshot_file_present(dir);
    if sealed && pending.is_none() {
        return reconcile_sealed_live(socket, dir);
    }
    if pending.is_none() && !present {
        return reconcile_nothing_on_disk(socket, dir);
    }
    let tmp_state = sibling_path(&state_path(dir), "tmp");
    let mut conn: Option<BufReader<QmpStream>> = None;
    let poll = poll_migration_outcome(
        socket,
        &mut conn,
        RECONCILE_GRACE,
        &|| snapshot_file_present(dir),
        true,
        None,
    );
    match poll.outcome {
        MigrationOutcome::Completed => {
            let media = match &pending {
                Some(pending) => pending.media.clone(),
                // No marker survived (sealing cleared it, or the attempt
                // died before journaling sealed media anywhere): the
                // live source still lists exactly what it migrated.
                None => match conn.as_mut() {
                    Some(reader) => attached_files(reader, dir).map_err(|error| {
                        format!(
                            "a completed suspend snapshot file exists and the VM is in \
                             postmigrate, but its attached media could not be read from \
                             QEMU ({error}), so the snapshot cannot be sealed safely; \
                             stop the VM (vm stop --force) and discard the snapshot \
                             with vm discard-suspend"
                        )
                    })?,
                    None => {
                        return Err(String::from(
                            "a completed suspend snapshot file exists, but the QMP \
                             connection was lost before its attached media could be \
                             read; suspend again to reconcile",
                        ));
                    }
                },
            };
            seal_and_quit(socket, &mut conn, dir, &tmp_state, &media, expected).map(Some)
        }
        MigrationOutcome::CompletedMissingSnapshot => {
            Err(missing_snapshot_error(socket, &mut conn, dir))
        }
        MigrationOutcome::Failed => {
            if pending.is_some() {
                let resume = resume_paused_conn(&mut conn);
                clear_pending(dir);
                let _ = std::fs::remove_file(&tmp_state);
                Err(with_resume_failure(
                    String::from(
                        "the previous suspend migration failed, so the guest was \
                         resumed in place and there is no snapshot to resume it from; \
                         the VM itself is live — check its status",
                    ),
                    resume,
                ))
            } else {
                Err(String::from(
                    "the VM is live but no completed suspend snapshot exists to \
                     resume from; the VM itself is live — check its status",
                ))
            }
        }
        MigrationOutcome::StillRunning => Err(String::from(
            "a suspend migration is still in progress and its outcome is not \
             settled yet; retry once it settles (the pending marker is kept)",
        )),
        MigrationOutcome::Unknown | MigrationOutcome::NoMigration => {
            // A sealed pair is self-sufficient proof (validation below
            // re-checks its size and fingerprint): a stale pending marker
            // beside it plus an unreadable/dead source must not block the
            // resume the pair already allows.
            if sealed {
                return Ok(None);
            }
            let detail = match &poll.last_error {
                Some(last) => format!(" (last QMP read failed: {last})"),
                None => String::new(),
            };
            let kept = if pending.is_some() {
                " and the pending marker kept"
            } else {
                ""
            };
            Err(format!(
                "a previous suspend's migration outcome could not be read{detail}; \
                 the VM was left as-is{kept} — run vm suspend to reconcile it, or \
                 check vm status"
            ))
        }
    }
}

/// One-shot live probe for the sealed fast path: a sealed pair with no
/// marker is the normal resume shape (QEMU long quit), so this must stay
/// a single short dial — an unreachable QEMU means "proceed normally",
/// not an error. Only a positively answering postmigrate/completed
/// source (its quit was lost after sealing) is acted on: quit it, so the
/// resume's incoming QEMU does not fight a second owner of the media.
fn reconcile_sealed_live(socket: &Path, dir: &Path) -> Result<Option<SuspendInfo>, String> {
    let mut conn = match connect_unix(socket, PROBE_TIMEOUT) {
        Ok(reader) => reader,
        Err(_) => return Ok(None),
    };
    let migrate = migrate_status(&mut conn);
    let vm_label = match query_status(&mut conn) {
        Ok((_, label)) => label,
        // Inconclusive probe (wedged read): fall through to the normal
        // path; a genuinely live source makes the incoming start fail
        // honestly and retryably there.
        Err(_) => return Ok(None),
    };
    match classify_migration_outcome(migrate, Some(&vm_label), true) {
        MigrationOutcome::Completed | MigrationOutcome::CompletedMissingSnapshot => {
            let mut conn = Some(conn);
            match quit_over_conn(socket, &mut conn) {
                Ok(()) => Ok(read_suspend_info(dir)),
                Err(error) if error.to_lowercase().contains("closed") => Ok(read_suspend_info(dir)),
                Err(error) => Err(format!(
                    "a sealed suspend snapshot exists, but the postmigrate source \
                     QEMU refused to quit ({error}); stop it (vm stop --force), then \
                     resume — or discard the snapshot with vm discard-suspend"
                )),
            }
        }
        _ => Err(format!(
            "the VM is live (QMP status={vm_label}) and a sealed suspend snapshot \
             also exists; stop the VM first (vm stop), then resume — or discard \
             the snapshot with vm discard-suspend"
        )),
    }
}

/// One-shot live probe when nothing suspend-shaped is on disk: a normal
/// resume against a stopped VM must stay a fast "no snapshot" from the
/// caller's validation, while a live postmigrate QEMU with no file is
/// the one state that must not be misreported as a plain missing
/// snapshot — its guest state is already handed off and unrecoverable.
fn reconcile_nothing_on_disk(socket: &Path, dir: &Path) -> Result<Option<SuspendInfo>, String> {
    let mut conn = match connect_unix(socket, PROBE_TIMEOUT) {
        Ok(reader) => reader,
        Err(_) => return Ok(None),
    };
    let migrate = migrate_status(&mut conn);
    let vm_label = match query_status(&mut conn) {
        Ok((_, label)) => label,
        Err(error) => {
            return Err(format!(
                "the VM answers QMP but its state could not be read ({error}), and \
                 no suspend snapshot exists on disk; check vm status"
            ));
        }
    };
    match classify_migration_outcome(migrate, Some(&vm_label), false) {
        MigrationOutcome::CompletedMissingSnapshot => {
            let mut conn = Some(conn);
            Err(missing_snapshot_error(socket, &mut conn, dir))
        }
        MigrationOutcome::StillRunning => Err(String::from(
            "a migration is still in progress and no snapshot file exists yet; \
             retry resume once it settles",
        )),
        _ => Err(format!(
            "the VM is live (QMP status={vm_label}), but there is no suspend \
             snapshot to resume; the VM itself is live — check its status"
        )),
    }
}

/// Deletes every suspend trace of `dir`, live-aware: a source QEMU that
/// already completed its migration (postmigrate) is quit first so it
/// cannot strand the media, while a still-running or unreadable
/// migration refuses the discard until it settles — deleting the file
/// under a running migration would destroy the very snapshot being
/// written. A merely live/paused source keeps running untouched; only
/// the snapshot traces go.
///
/// # Errors
///
/// Returns why the discard refused; nothing is removed in that case.
pub(crate) fn discard_suspend_state(socket: &Path, dir: &Path) -> Result<(), String> {
    if let Ok(mut reader) = connect_unix(socket, PROBE_TIMEOUT) {
        let migrate = migrate_status(&mut reader);
        match query_status(&mut reader) {
            Ok((_, vm_label)) => {
                let present = snapshot_file_present(dir);
                match classify_migration_outcome(migrate, Some(&vm_label), present) {
                    MigrationOutcome::Completed | MigrationOutcome::CompletedMissingSnapshot => {
                        let mut conn = Some(reader);
                        match quit_over_conn(socket, &mut conn) {
                            Ok(()) => {}
                            Err(error) if error.to_lowercase().contains("closed") => {}
                            Err(error) => {
                                return Err(format!(
                                    "the postmigrate source QEMU refused to quit ({error}); \
                                     nothing was discarded — stop it (vm stop --force) first"
                                ));
                            }
                        }
                    }
                    MigrationOutcome::StillRunning => {
                        return Err(String::from(
                            "a suspend migration is still in progress; wait for it to \
                             settle (vm status) before discarding — nothing was removed",
                        ));
                    }
                    MigrationOutcome::Unknown => {
                        return Err(String::from(
                            "the live VM's migration state could not be read; nothing \
                             was discarded — check vm status and retry",
                        ));
                    }
                    // Failed / NoMigration: the source owns the guest live;
                    // discarding only removes the snapshot traces.
                    MigrationOutcome::Failed | MigrationOutcome::NoMigration => {}
                }
            }
            Err(error) => {
                return Err(format!(
                    "the live VM's state could not be read ({error}); nothing was \
                     discarded — check vm status and retry"
                ));
            }
        }
    }
    remove_suspend_state(dir)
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
    socket: &Path,
    conn: &mut Option<BufReader<QmpStream>>,
    dir: &Path,
    tmp_state: &Path,
    progress: &AtomicU64,
) -> Result<(), MigrationWaitError> {
    let dispatch = match conn.as_mut() {
        Some(reader) => execute_command(
            reader,
            "migrate",
            Some(serde_json::json!({ "channels": file_channels(tmp_state) })),
        ),
        None => Err(String::from("QMP connection closed")),
    };
    match dispatch {
        // A QMP error reply proves QEMU rejected the dispatch itself:
        // nothing started, so the buffered-I/O fallback may retry it.
        Err(error) if error.starts_with("QMP rejected the command") => {
            return Err(MigrationWaitError::Terminal(format!(
                "start suspend migration: {}",
                friendly_migration_error(&error)
            )));
        }
        Err(error) => {
            // The reply was lost (timeout/drop): the dispatch may have
            // executed. Drop the desynced connection so the reconcile
            // poll reconnects clean instead of reading this reply late.
            *conn = None;
            return Err(MigrationWaitError::Unresolved(format!(
                "start suspend migration: {}",
                friendly_migration_error(&error)
            )));
        }
        Ok(_) => {}
    }
    wait_migrate_done(socket, conn, &|| snapshot_file_present(dir), Some(progress)).map_err(
        |error| match error {
            MigrationWaitError::Terminal(message) => MigrationWaitError::Terminal(format!(
                "suspend migration: {}",
                friendly_migration_error(&message)
            )),
            MigrationWaitError::Unresolved(message) => MigrationWaitError::Unresolved(format!(
                "suspend migration: {}",
                friendly_migration_error(&message)
            )),
        },
    )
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
    // The restore poll rides out read timeouts the same way the suspend
    // poll does: the incoming migration continues server-side, so a lost
    // reply is a reconnect-and-requery, not a failed resume.
    let mut conn = Some(reader);
    wait_migrate_done(socket, &mut conn, &|| true, Some(progress))
        .map_err(|error| format!("restore snapshot: {}", error.message()))?;
    let cont_result = match conn.as_mut() {
        Some(reader) => execute_command(reader, "cont", None).map(|_| ()),
        None => Err(String::from("QMP connection closed")),
    };
    if let Err(error) = cont_result {
        // The reply can be lost after QEMU already continued the guest.
        // Verify instead of reporting a failure the caller would "fix" by
        // quitting a VM that is in fact running the restored guest.
        let running_after = match conn.as_mut() {
            Some(reader) => query_status(reader).ok().map(|(running, _label)| running),
            None => None,
        };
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
