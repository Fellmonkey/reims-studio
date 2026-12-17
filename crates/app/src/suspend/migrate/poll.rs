//! QMP poll loop: connection upkeep, status reads, migration outcome
//! polling and sealing.

use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::super::format::{clear_pending, seal_suspend};
use super::super::{SuspendExpectation, SuspendInfo, suspend_files};
use super::{
    MAX_POLL_CONNECT_FAILURES, MIGRATION_TIMEOUT, MULTIFD_CHANNELS, MigrateStatus,
    MigrationFailureAction, MigrationOutcome, POLL_INTERVAL, POLL_IO_TIMEOUT,
    classify_migration_outcome, migrate_permille, migration_failure_action,
};
use crate::qmp::{QmpStream, connect_unix, execute_command};

pub(super) fn query_status(reader: &mut BufReader<QmpStream>) -> Result<(bool, String), String> {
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
pub(super) fn try_resume_paused(reader: &mut BufReader<QmpStream>) -> Result<(), String> {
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
pub(super) fn resume_paused_conn(conn: &mut Option<BufReader<QmpStream>>) -> Result<(), String> {
    match conn.as_mut() {
        Some(reader) => try_resume_paused(reader),
        None => Ok(()),
    }
}

/// Appends a failed resume rollback to the primary suspend error it followed.
pub(super) fn with_resume_failure(error: String, resume: Result<(), String>) -> String {
    match resume {
        Ok(()) => error,
        Err(resume_error) => format!("{error}; could not resume the paused VM: {resume_error}"),
    }
}

/// The `query-migrate` status, if the reply could be read.
pub(super) fn migrate_status(reader: &mut BufReader<QmpStream>) -> Option<MigrateStatus> {
    let info = execute_command(reader, "query-migrate", None).ok()?;
    info.get("status")
        .and_then(serde_json::Value::as_str)
        .map(MigrateStatus::from_label)
}

/// What one outcome poll produced: the classification plus the last
/// `query-migrate` reply (for blocked/failed detail) and the last read
/// error (for honest "unknown" reports).
pub(super) struct PollResult {
    pub(super) outcome: MigrationOutcome,
    pub(super) last_info: Option<serde_json::Value>,
    pub(super) last_error: Option<String>,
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
pub(super) fn poll_migration_outcome(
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
pub(super) fn quit_over_conn(
    socket: &Path,
    conn: &mut Option<BufReader<QmpStream>>,
) -> Result<(), String> {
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
pub(super) fn missing_snapshot_error(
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
pub(super) fn seal_and_quit(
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

pub(super) fn configure_mapped_ram(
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

pub(super) fn file_channels(path: &Path) -> serde_json::Value {
    let filename = path.to_string_lossy().replace('\\', "/");
    serde_json::json!([{
        "channel-type": "main",
        "addr": {"transport": "file", "filename": filename, "offset": 0}
    }])
}

/// Why a migration wait or dispatch ended without completion. The split
/// matters twice over: a `Terminal` failure (QEMU itself refused or the
/// migration provably failed on a live connection) is the only shape the
/// buffered-I/O fallback may retry, and an `Unresolved` one must be
/// reconciled by polling before anything is dispatched or continued.
pub(super) enum MigrationWaitError {
    Terminal(String),
    Unresolved(String),
}

impl MigrationWaitError {
    pub(super) fn message(self) -> String {
        match self {
            Self::Terminal(message) | Self::Unresolved(message) => message,
        }
    }

    pub(super) fn is_terminal(&self) -> bool {
        matches!(self, Self::Terminal(_))
    }
}

/// Polls one migration direction to completion over [`poll_migration_outcome`]:
/// read timeouts and dropped connections are ridden out by reconnecting
/// within the [`MIGRATION_TIMEOUT`] budget instead of failing the attempt.
pub(super) fn wait_migrate_done(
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
