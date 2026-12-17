//! QMP migration state machine: suspend, reconcile, resume and quit.

mod poll;
mod save;

use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

use super::attached_files;
use super::format::snapshot_file_present;
use crate::qmp::{QmpStream, connect_unix, execute_command};
use poll::{
    MigrationWaitError, configure_mapped_ram, file_channels, query_status, wait_migrate_done,
};
pub(crate) use save::{discard_suspend_state, reconcile_completed_suspend, suspend_to_file};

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
