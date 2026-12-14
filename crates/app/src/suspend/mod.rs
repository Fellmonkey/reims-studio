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

use serde::{Deserialize, Serialize};

pub(crate) use format::{
    clear_pending, format_unix_label, has_suspend_state, read_suspend_info, remove_suspend_state,
    seal_config_hash, suspend_files, validate_suspend,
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

/// Pending marker: written before the migration is dispatched, removed once
/// the outcome is resolved (sealed, rolled back, or honestly abandoned).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PendingSuspend {
    /// Attached media the migration was taken with, sorted.
    media: Vec<String>,
}

#[cfg(test)]
mod tests {
    use crate::fsutil::sibling_path;
    use crate::suspend::META_FILE;
    use crate::suspend::MigrationOutcome;
    use crate::suspend::STATE_FILE;
    use crate::suspend::SuspendExpectation;
    use crate::suspend::classify_migration_outcome;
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
    use crate::suspend::reconcile_completed_suspend;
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
    fn query_migrate_read_drop_then_postmigrate_still_seals() {
        // The live incident, replayed: the migration completes on the
        // first connection but the `query-migrate` read drops (the read
        // timeout/os-error-10060 shape) instead of delivering `completed`.
        // The wait poll must drop the desynced connection, reconnect, and
        // recognise `postmigrate` on the new one — not fail the suspend
        // with the outcome unknown.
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
                let disk = server_disk.clone();
                requests.extend(crate::qmp::serve_fake_qmp(stream, move |request, _captured| {
                    let command = request["execute"].as_str().expect("command name");
                    match command {
                        "query-block" => crate::qmp::FakeAction::Reply(serde_json::json!({
                            "return": [{"device": "disk", "inserted": {"image": {"filename": disk.to_string_lossy()}}}]
                        })),
                        "query-status" => {
                            if connection == 1 {
                                crate::qmp::FakeAction::Reply(serde_json::json!({
                                    "return": {"status": "postmigrate", "running": false}
                                }))
                            } else {
                                crate::qmp::FakeAction::AutoReply
                            }
                        }
                        "query-migrate" => {
                            if connection == 0 {
                                crate::qmp::FakeAction::DropWithoutReply
                            } else {
                                crate::qmp::FakeAction::Reply(serde_json::json!({
                                    "return": {"status": "active", "ram": {"total": 1000, "remaining": 0}}
                                }))
                            }
                        }
                        "migrate" => {
                            let filename = request["arguments"]["channels"][0]["addr"]["filename"]
                                .as_str()
                                .expect("channel filename");
                            std::fs::write(filename, b"vmstate").expect("write state");
                            crate::qmp::FakeAction::Reply(serde_json::json!({"return": {}}))
                        }
                        "quit" => crate::qmp::FakeAction::ReplyThenClose(
                            serde_json::json!({"return": {}}),
                        ),
                        _ => crate::qmp::FakeAction::Reply(serde_json::json!({"return": {}})),
                    }
                }));
            }
            requests
        });
        let progress = std::sync::atomic::AtomicU64::new(0);
        let info = suspend_to_file(&socket, dir, &expected, &progress).expect("suspend");
        let requests = server.join().expect("server thread");
        let executed = executed_names(&requests);
        assert_eq!(info.vmstate_size, 7);
        assert!(has_suspend_state(dir));
        assert!(read_pending(dir).expect("readable").is_none());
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
                "qmp_capabilities",
                "query-migrate",
                "query-status",
                "quit",
            ]
        );
    }

    #[test]
    fn resume_reconcile_after_dropped_poll_seals_the_pending_snapshot() {
        // Suspend was interrupted after dispatch: pending marker and tmp
        // snapshot on disk, first poll read drops, second connection
        // reports postmigrate. Resume reconciliation must seal + quit
        // instead of answering "no suspend snapshot found".
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = expectation(dir);
        let disk = dir.join("disk.qcow2");
        std::fs::write(&disk, b"disk").expect("disk");
        let media = vec![disk.to_string_lossy().replace('\\', "/")];
        std::fs::write(sibling_path(&state_path(dir), "tmp"), b"vmstate").expect("tmp state");
        write_pending(dir, &media).expect("write pending");
        let socket = dir.join("qmp.sock");
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("qmp listener");
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for connection in 0..2 {
                let (stream, _) = listener.accept().expect("accept");
                requests.extend(crate::qmp::serve_fake_qmp(stream, move |request, _captured| {
                    let command = request["execute"].as_str().expect("command name");
                    match command {
                        "query-migrate" => {
                            if connection == 0 {
                                crate::qmp::FakeAction::DropWithoutReply
                            } else {
                                crate::qmp::FakeAction::Reply(serde_json::json!({
                                    "return": {"status": "active", "ram": {"total": 1000, "remaining": 0}}
                                }))
                            }
                        }
                        "query-status" => crate::qmp::FakeAction::Reply(serde_json::json!({
                            "return": {"status": "postmigrate", "running": false}
                        })),
                        "quit" => crate::qmp::FakeAction::ReplyThenClose(
                            serde_json::json!({"return": {}}),
                        ),
                        _ => crate::qmp::FakeAction::Reply(serde_json::json!({"return": {}})),
                    }
                }));
            }
            requests
        });
        let info = reconcile_completed_suspend(&socket, dir, &expected)
            .expect("reconcile")
            .expect("sealed during reconcile");
        let requests = server.join().expect("server thread");
        assert_eq!(info.vmstate_size, 7);
        assert_eq!(info.media, media);
        assert!(has_suspend_state(dir));
        assert!(read_pending(dir).expect("readable").is_none());
        assert_eq!(
            executed_names(&requests).as_slice(),
            [
                "qmp_capabilities",
                "query-migrate",
                "qmp_capabilities",
                "query-migrate",
                "query-status",
                "quit",
            ]
        );
    }

    #[test]
    fn resume_reconcile_postmigrate_without_marker_seals_from_live_media() {
        // No pending marker survived, but the tmp snapshot is on disk and
        // the source sits in postmigrate: the media list comes from the
        // live QEMU's `query-block`, then sealing proceeds normally.
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = expectation(dir);
        let disk = dir.join("disk.qcow2");
        std::fs::write(&disk, b"disk").expect("disk");
        std::fs::write(sibling_path(&state_path(dir), "tmp"), b"vmstate").expect("tmp state");
        let socket = dir.join("qmp.sock");
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("qmp listener");
        let server_disk = disk.clone();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            crate::qmp::serve_fake_qmp(stream, move |request, _captured| {
                let command = request["execute"].as_str().expect("command name");
                match command {
                    "query-migrate" => crate::qmp::FakeAction::Reply(serde_json::json!({
                        "return": {"status": "active", "ram": {"total": 1000, "remaining": 0}}
                    })),
                    "query-status" => crate::qmp::FakeAction::Reply(serde_json::json!({
                        "return": {"status": "postmigrate", "running": false}
                    })),
                    "query-block" => crate::qmp::FakeAction::Reply(serde_json::json!({
                        "return": [{"device": "disk", "inserted": {"image": {"filename": server_disk.to_string_lossy()}}}]
                    })),
                    "quit" => {
                        crate::qmp::FakeAction::ReplyThenClose(serde_json::json!({"return": {}}))
                    }
                    _ => crate::qmp::FakeAction::Reply(serde_json::json!({"return": {}})),
                }
            })
        });
        let info = reconcile_completed_suspend(&socket, dir, &expected)
            .expect("reconcile")
            .expect("sealed during reconcile");
        let requests = server.join().expect("server thread");
        assert_eq!(info.media, [disk.to_string_lossy().replace('\\', "/")]);
        assert!(has_suspend_state(dir));
        assert_eq!(
            executed_names(&requests).as_slice(),
            [
                "qmp_capabilities",
                "query-migrate",
                "query-status",
                "query-block",
                "quit",
            ]
        );
    }

    #[test]
    fn resume_reconcile_completed_without_snapshot_file_quits_and_reports_missing() {
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = expectation(dir);
        let disk = dir.join("disk.qcow2");
        std::fs::write(&disk, b"disk").expect("disk");
        write_pending(dir, &[disk.to_string_lossy().replace('\\', "/")]).expect("write pending");
        let socket = dir.join("qmp.sock");
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("qmp listener");
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            crate::qmp::serve_fake_qmp(stream, move |request, _captured| {
                let command = request["execute"].as_str().expect("command name");
                match command {
                    "query-migrate" => crate::qmp::FakeAction::Reply(serde_json::json!({
                        "return": {"status": "completed", "ram": {"total": 1000, "remaining": 0}}
                    })),
                    "quit" => {
                        crate::qmp::FakeAction::ReplyThenClose(serde_json::json!({"return": {}}))
                    }
                    _ => crate::qmp::FakeAction::Reply(serde_json::json!({"return": {}})),
                }
            })
        });
        let error = reconcile_completed_suspend(&socket, dir, &expected)
            .expect_err("a missing snapshot must surface");
        let requests = server.join().expect("server thread");
        assert!(error.contains("snapshot file is missing"), "{error}");
        assert!(read_pending(dir).expect("readable").is_none());
        assert_eq!(
            executed_names(&requests).as_slice(),
            ["qmp_capabilities", "query-migrate", "quit"]
        );
    }

    #[test]
    fn resume_reconcile_with_dead_qemu_leaves_a_sealed_pair_alone() {
        // The normal resume shape: sealed pair, no live QEMU. The probe
        // must conclude "nothing to reconcile" without touching the pair.
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = expectation(dir);
        let socket = dir.join("no-such-qmp.sock");
        assert!(
            reconcile_completed_suspend(&socket, dir, &expected)
                .expect("reconcile")
                .is_none()
        );
        let tmp_state = sibling_path(&state_path(dir), "tmp");
        std::fs::write(&tmp_state, b"vmstate-bytes").expect("state tmp");
        seal_suspend(dir, &tmp_state, &["C:/vm/disk.qcow2".to_owned()], &expected).expect("seal");
        assert!(
            reconcile_completed_suspend(&socket, dir, &expected)
                .expect("reconcile")
                .is_none()
        );
        assert!(validate_suspend(dir, &expected).is_ok());
        // A stale pending marker beside the sealed pair (killed between
        // publishing metadata and clearing the journal) must not block
        // the resume either: with no live QEMU to poll, reconciliation
        // falls through to validation of the pair.
        write_pending(dir, &["C:/vm/disk.qcow2".to_owned()]).expect("write pending");
        assert!(
            reconcile_completed_suspend(&socket, dir, &expected)
                .expect("reconcile")
                .is_none()
        );
        assert!(validate_suspend(dir, &expected).is_ok());
    }

    #[test]
    fn reconcile_pending_seals_from_the_published_state_when_the_tmp_is_gone() {
        // A first seal renamed the tmp state into place and died before
        // publishing metadata: the published file (not the missing tmp)
        // is the snapshot to seal on the next suspend.
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        let expected = expectation(dir);
        let disk = dir.join("disk.qcow2");
        std::fs::write(&disk, b"disk").expect("disk");
        std::fs::write(state_path(dir), b"already-published").expect("published state");
        write_pending(dir, &[disk.to_string_lossy().replace('\\', "/")]).expect("write pending");
        let socket = dir.join("qmp.sock");
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("qmp listener");
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            crate::qmp::serve_fake_qmp(stream, move |request, _captured| {
                let command = request["execute"].as_str().expect("command name");
                match command {
                    "query-migrate" => crate::qmp::FakeAction::Reply(serde_json::json!({
                        "return": {"status": "completed", "ram": {"total": 1000, "remaining": 0}}
                    })),
                    "quit" => {
                        crate::qmp::FakeAction::ReplyThenClose(serde_json::json!({"return": {}}))
                    }
                    _ => crate::qmp::FakeAction::Reply(serde_json::json!({"return": {}})),
                }
            })
        });
        let progress = std::sync::atomic::AtomicU64::new(0);
        let info = suspend_to_file(&socket, dir, &expected, &progress).expect("suspend");
        let requests = server.join().expect("server thread");
        assert_eq!(info.vmstate_size, 17);
        assert_eq!(
            std::fs::read(state_path(dir)).expect("state intact"),
            b"already-published"
        );
        assert!(has_suspend_state(dir));
        assert!(read_pending(dir).expect("readable").is_none());
        assert_eq!(
            executed_names(&requests).as_slice(),
            ["qmp_capabilities", "query-migrate", "quit"]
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
    fn migration_outcome_completed_from_migrate_status() {
        use crate::suspend::MigrateStatus;
        assert_eq!(
            classify_migration_outcome(Some(MigrateStatus::Completed), Some("paused"), true),
            MigrationOutcome::Completed
        );
        assert_eq!(
            classify_migration_outcome(Some(MigrateStatus::Completed), Some("postmigrate"), true),
            MigrationOutcome::Completed
        );
    }

    #[test]
    fn migration_outcome_failed_from_migrate_status() {
        use crate::suspend::MigrateStatus;
        for status in ["failed", "cancelled", "canceled", "blocked"] {
            assert_eq!(
                classify_migration_outcome(
                    Some(MigrateStatus::from_label(status)),
                    Some("paused"),
                    true
                ),
                MigrationOutcome::Failed,
                "{status}"
            );
        }
        // `none` is its own outcome: the wait poll rides through it, a
        // reconcile poll maps it to Failed (see poll_migration_outcome).
        assert_eq!(
            classify_migration_outcome(
                Some(MigrateStatus::from_label("none")),
                Some("paused"),
                true
            ),
            MigrationOutcome::NoMigration
        );
    }

    #[test]
    fn timeout_then_postmigrate_reconciles_as_completed() {
        use crate::suspend::MigrateStatus;
        // The live incident: the migration completed (QEMU in
        // postmigrate) but the `query-migrate` read timed out, so the
        // migrate evidence is unreadable (`None`). Postmigrate alone
        // must still classify as completed when the file is on disk.
        assert_eq!(
            classify_migration_outcome(None, Some("postmigrate"), true),
            MigrationOutcome::Completed
        );
        // Same proof when the migrate read succeeded but only reports a
        // still-active/unknown label from before the switchover.
        for status in [MigrateStatus::Active, MigrateStatus::Unknown] {
            assert_eq!(
                classify_migration_outcome(Some(status), Some("postmigrate"), true),
                MigrationOutcome::Completed,
                "{status:?}"
            );
        }
        assert_eq!(
            classify_migration_outcome(
                Some(MigrateStatus::from_label("none")),
                Some("postmigrate"),
                true
            ),
            MigrationOutcome::Completed
        );
    }

    #[test]
    fn migration_outcome_still_running_and_unknown() {
        use crate::suspend::MigrateStatus;
        for status in ["setup", "active", "pre-switchover", "device"] {
            assert_eq!(
                classify_migration_outcome(
                    Some(MigrateStatus::from_label(status)),
                    Some("paused"),
                    true
                ),
                MigrationOutcome::StillRunning,
                "{status}"
            );
        }
        // Unreadable migrate state without postmigrate proof, and
        // unknown labels, stay unknown — never guessed either way.
        assert_eq!(
            classify_migration_outcome(None, None, true),
            MigrationOutcome::Unknown
        );
        assert_eq!(
            classify_migration_outcome(None, Some("running"), true),
            MigrationOutcome::Unknown
        );
        assert_eq!(
            classify_migration_outcome(None, Some("paused"), true),
            MigrationOutcome::Unknown
        );
        assert_eq!(
            classify_migration_outcome(Some(MigrateStatus::Unknown), Some("paused"), true),
            MigrationOutcome::Unknown
        );
    }

    #[test]
    fn migration_outcome_completed_without_snapshot_file_is_missing() {
        use crate::suspend::MigrateStatus;
        assert_eq!(
            classify_migration_outcome(Some(MigrateStatus::Completed), Some("postmigrate"), false),
            MigrationOutcome::CompletedMissingSnapshot
        );
        // Even the timeout-then-postmigrate proof must not be sealed
        // when the file it would seal does not exist.
        assert_eq!(
            classify_migration_outcome(None, Some("postmigrate"), false),
            MigrationOutcome::CompletedMissingSnapshot
        );
        assert_eq!(
            classify_migration_outcome(Some(MigrateStatus::Active), Some("postmigrate"), false),
            MigrationOutcome::CompletedMissingSnapshot
        );
    }

    #[test]
    fn removing_suspend_state_also_clears_the_pending_marker() {
        let directory = tempfile::tempdir().expect("temp dir");
        let dir = directory.path();
        write_pending(dir, &[String::from("disk.qcow2")]).expect("write pending");
        std::fs::write(sibling_path(&state_path(dir), "tmp"), b"vmstate").expect("tmp state");
        remove_suspend_state(dir).expect("remove");
        assert!(read_pending(dir).expect("readable").is_none());
        assert!(!sibling_path(&state_path(dir), "tmp").exists());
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
