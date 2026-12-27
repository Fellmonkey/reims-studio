//! Save and reconcile: migrating a live VM into a sealed snapshot, the
//! pending-outcome journal and reconciliation against a possibly live
//! source QEMU.

use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use super::super::format::{
    clear_pending, has_suspend_state, read_pending, read_suspend_info, remove_suspend_state,
    snapshot_file_present, state_path, write_pending,
};
use super::super::{PendingSuspend, SuspendExpectation, SuspendInfo, attached_files};
use super::poll::{
    MigrationWaitError, configure_mapped_ram, migrate_status, missing_snapshot_error,
    poll_migration_outcome, query_status, quit_over_conn, resume_paused_conn, seal_and_quit,
    try_resume_paused, with_resume_failure,
};
use super::{
    IO_TIMEOUT, MigrationOutcome, PROBE_TIMEOUT, RECONCILE_GRACE, classify_migration_outcome,
    migrate_once,
};
use crate::fsutil::sibling_path;
use crate::qmp::{QmpStream, connect_unix, execute_command};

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
        Ok(()) => {
            let info = seal_and_quit(socket, &mut conn, dir, &tmp_state, &media, expected)?;
            // The quit is sent, but the source process can linger while it
            // tears down; an immediate resume would race `reims-ctl
            // start`'s "already runs" check against the dying pid.
            wait_for_source_exit(dir);
            Ok(info)
        }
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

/// How long a sealed suspend waits for the source QEMU to finish exiting
/// before returning. Best effort: a process that outlives it is left to
/// the resume's own reconcile path.
const SOURCE_EXIT_WAIT: Duration = Duration::from_secs(20);

/// Poll interval of the source-exit wait.
const SOURCE_EXIT_POLL: Duration = Duration::from_millis(100);

/// Waits, bounded, until the QEMU pid recorded in `dir` is gone, so a
/// resume issued right after a suspend does not race a dying process.
fn wait_for_source_exit(dir: &Path) {
    let pid = std::fs::read_to_string(dir.join("qemu.pid"))
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok());
    wait_for_process_exit(pid, SOURCE_EXIT_WAIT, SOURCE_EXIT_POLL, &|pid| {
        reims_platform::qemu_process_is_alive(pid)
    });
}

/// [`wait_for_source_exit`] with the pid, budget and liveness probe
/// injected, so the wait is unit-testable without a real QEMU.
fn wait_for_process_exit(
    pid: Option<u32>,
    budget: Duration,
    poll: Duration,
    alive: &dyn Fn(u32) -> bool,
) {
    let Some(pid) = pid else {
        return;
    };
    let deadline = std::time::Instant::now() + budget;
    while alive(pid) {
        if std::time::Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(poll);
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
            // The fresh suspend dials a new connection, and QEMU's socket
            // chardev accepts one client at a time: close this one first, or
            // the two coexist and the redial waits for a greeting that
            // cannot arrive until the old connection drops.
            drop(conn);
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

/// One probe dial: `Ok(Some(connection))` when QEMU answers, `Ok(None)` when
/// no live QEMU is reachable, and `Err` when the QMP socket is owned by
/// another operation. The busy case is deliberately not folded into
/// "absent": a running migration owns the socket, and taking the absent-QEMU
/// branch could destroy the snapshot it is writing.
fn probe_connect(
    socket: &Path,
    timeout: Duration,
    action: &str,
) -> Result<Option<BufReader<QmpStream>>, String> {
    match connect_unix(socket, timeout) {
        Ok(reader) => Ok(Some(reader)),
        Err(error) if error == crate::qmp::QmpBusy::MESSAGE => Err(format!(
            "QMP is busy: another operation or a suspend/resume connection owns the \
             socket, so {action} was not attempted; retry once it is free"
        )),
        Err(_) => Ok(None),
    }
}

/// One-shot live probe for the sealed fast path: a sealed pair with no
/// marker is the normal resume shape (QEMU long quit), so this must stay
/// a single short dial — an unreachable QEMU means "proceed normally",
/// not an error. Only a positively answering postmigrate/completed
/// source (its quit was lost after sealing) is acted on: quit it, so the
/// resume's incoming QEMU does not fight a second owner of the media.
fn reconcile_sealed_live(socket: &Path, dir: &Path) -> Result<Option<SuspendInfo>, String> {
    let Some(mut conn) = probe_connect(
        socket,
        PROBE_TIMEOUT,
        "reconciling the sealed suspend snapshot",
    )?
    else {
        return Ok(None);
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
    let Some(mut conn) = probe_connect(
        socket,
        PROBE_TIMEOUT,
        "checking for an interrupted suspend migration",
    )?
    else {
        return Ok(None);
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
    discard_suspend_state_with_timeout(socket, dir, PROBE_TIMEOUT)
}

/// [`discard_suspend_state`] under an explicit probe timeout (a parameter so
/// tests can prove the busy refusal without waiting the production budget).
fn discard_suspend_state_with_timeout(
    socket: &Path,
    dir: &Path,
    timeout: Duration,
) -> Result<(), String> {
    if let Some(mut reader) = probe_connect(socket, timeout, "discarding the suspend state")? {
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

#[cfg(test)]
mod tests {
    use super::{discard_suspend_state_with_timeout, probe_connect};
    use crate::qmp::{QmpSocketOwner, lock_for_test};
    use std::path::Path;
    use std::time::Duration;

    /// A sealed suspend returns only once the source QEMU is gone: the
    /// quit was sent, but the process can linger, and an immediate resume
    /// then hits `reims-ctl`'s "already runs" refusal. The probe is
    /// injected here; production passes `qemu_process_is_alive`.
    #[test]
    fn a_sealed_suspend_waits_for_the_source_qemu_to_exit() {
        use std::cell::Cell;

        let polls = Cell::new(0_u32);
        // Alive for two polls, then gone: the wait follows it to the end.
        super::wait_for_process_exit(
            Some(4242),
            Duration::from_secs(5),
            Duration::from_millis(1),
            &|_| {
                polls.set(polls.get() + 1);
                polls.get() < 3
            },
        );
        assert_eq!(polls.get(), 3, "polls until the process is gone");

        // No pid (QEMU already exited, or no pidfile): no probe at all.
        let probed = Cell::new(false);
        super::wait_for_process_exit(
            None,
            Duration::from_secs(5),
            Duration::from_millis(1),
            &|_| {
                probed.set(true);
                true
            },
        );
        assert!(!probed.get(), "a missing pid is not polled");
    }

    /// Holds the single QMP socket owner on another thread for `hold`, so a
    /// probe with a shorter timeout sees exactly the busy refusal.
    fn with_held_qmp_owner<R>(hold: Duration, socket: &Path, run: impl FnOnce() -> R) -> R {
        let socket = socket.to_path_buf();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let owner = QmpSocketOwner::acquire_timeout(Duration::from_secs(10), &socket)
                .expect("test owns QMP");
            ready_tx.send(()).expect("ready");
            std::thread::sleep(hold);
            drop(owner);
        });
        ready_rx.recv().expect("holder owns the socket");
        let result = run();
        holder.join().expect("holder thread");
        result
    }

    /// A busy socket is not an absent QEMU: the probe reports the ownership
    /// conflict instead of the "nothing there" answer the reconcilers use to
    /// take the no-VM branch.
    #[test]
    fn a_busy_qmp_socket_is_distinct_from_an_absent_qemu() {
        let _session = lock_for_test();
        // No listener: the dial would answer "absent" if it were reached.
        let socket = Path::new("no-such-qmp.sock");
        let busy =
            with_held_qmp_owner(Duration::from_millis(300), socket, || {
                match probe_connect(socket, Duration::from_millis(50), "probing") {
                    Err(error) => error,
                    Ok(_) => panic!("a busy socket must not read as absent"),
                }
            });
        assert!(busy.contains("QMP is busy"), "{busy}");
        assert!(!busy.contains("not answering"), "{busy}");
    }

    /// Discarding while another operation (a running migration) owns the QMP
    /// socket refuses and removes nothing: the snapshot may still be being
    /// written.
    #[test]
    fn discarding_a_suspend_state_refuses_while_the_qmp_socket_is_busy() {
        use super::super::super::format::{has_suspend_state, meta_path, state_path};

        let _session = lock_for_test();
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(state_path(dir.path()), b"vmstate").expect("state file");
        std::fs::write(meta_path(dir.path()), b"{}").expect("meta file");
        assert!(has_suspend_state(dir.path()), "fixture is sealed");

        let error = with_held_qmp_owner(
            Duration::from_millis(300),
            Path::new("no-such-qmp.sock"),
            || {
                discard_suspend_state_with_timeout(
                    Path::new("no-such-qmp.sock"),
                    dir.path(),
                    Duration::from_millis(50),
                )
                .expect_err("a busy socket must refuse the discard")
            },
        );
        assert!(error.contains("QMP is busy"), "{error}");
        assert!(
            has_suspend_state(dir.path()),
            "the snapshot must survive a busy discard"
        );
    }

    /// Without an owner the same dial is the ordinary absent-QEMU answer.
    #[test]
    fn an_unowned_missing_socket_reads_as_absent() {
        let _session = lock_for_test();
        assert!(
            probe_connect(
                Path::new("no-such-qmp.sock"),
                Duration::from_millis(50),
                "probing"
            )
            .expect("absent is not an error")
            .is_none(),
            "no listener is the absent-QEMU branch"
        );
    }

    /// The reconcile connection must be closed before the fresh suspend dials
    /// again: QEMU's socket chardev accepts one client at a time, so keeping
    /// the old connection alive makes the redial wait on a greeting that
    /// cannot arrive until it drops.
    #[test]
    fn reconcile_pending_closes_its_connection_before_redialing() {
        use super::super::super::format::write_pending;
        use crate::qmp::{FakeAction, bind_fake_qmp_socket, serve_fake_qmp};
        use crate::suspend::SuspendExpectation;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let _session = lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = SuspendExpectation {
            vm_name: String::from("macos-tahoe"),
            ram_mib: 8192,
            vcpus: 4,
            resolution: String::from("1920x1080"),
            graphics: String::from("Reims"),
            disk_bus: String::from("Nvme"),
            engine_id: String::from("win64-test-engine"),
            qemu_revision: String::from("0123456789abcdef0123456789abcdef01234567"),
            display_profile: reims_core::prelude::DisplayProfile::Window,
        };
        // A pending marker routes suspend_to_file through reconcile_pending.
        write_pending(dir, &[String::from("C:/vm/disk.qcow2")]).expect("pending marker");
        let socket = dir.join("qmp.sock");
        let listener = bind_fake_qmp_socket(&socket).expect("qmp listener");

        // Fake connections still open, and whether the redial was served
        // while the first one was still alive.
        let open = Arc::new(AtomicUsize::new(0));
        let overlapped = Arc::new(AtomicBool::new(false));
        let server = {
            let open = Arc::clone(&open);
            let overlapped = Arc::clone(&overlapped);
            std::thread::spawn(move || {
                // First connection: the interrupted migration reads as
                // failed, so the reconcile resumes the guest and re-suspends.
                let (stream, _) = listener.accept().expect("accept first");
                let first_open = Arc::clone(&open);
                let first = std::thread::spawn(move || {
                    first_open.fetch_add(1, Ordering::SeqCst);
                    serve_fake_qmp(stream, |request, _captured| {
                        if request["execute"].as_str() == Some("query-migrate") {
                            FakeAction::Reply(serde_json::json!({
                                "return": {"status": "failed"}
                            }))
                        } else {
                            FakeAction::AutoReply
                        }
                    });
                    first_open.fetch_sub(1, Ordering::SeqCst);
                });
                // Second connection: the fresh suspend's dial. It is only
                // served once the first connection is gone; a redial that
                // finds it open is exactly the regression this guards.
                let (stream, _) = listener.accept().expect("accept second");
                let mut checked = false;
                serve_fake_qmp(stream, |_request, _captured| {
                    if !checked {
                        checked = true;
                        let deadline = std::time::Instant::now() + Duration::from_secs(3);
                        while open.load(Ordering::SeqCst) != 0
                            && std::time::Instant::now() < deadline
                        {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        overlapped.store(open.load(Ordering::SeqCst) != 0, Ordering::SeqCst);
                    }
                    FakeAction::DropWithoutReply
                });
                first.join().expect("first connection thread");
            })
        };

        let progress = std::sync::atomic::AtomicU64::new(0);
        assert!(
            super::suspend_to_file(&socket, dir, &expected, &progress).is_err(),
            "the redial is scripted to fail, but it must be reached"
        );
        server.join().expect("server thread");
        assert!(
            !overlapped.load(Ordering::SeqCst),
            "the reconcile connection must close before the redial"
        );
    }
}
