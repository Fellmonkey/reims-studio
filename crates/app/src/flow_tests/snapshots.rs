//! Snapshot flow tests: confirmation gating and list/command
//! replies. Split out of `flow_tests.rs` to keep every file
//! reviewable.

use crate::Message;
use crate::test_support::boot_with_root;
use crate::update;
use std::path::Path;

#[test]
fn snapshot_confirmation_gates_restore_and_delete() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let _ = update(
        &mut studio,
        Message::AskRestoreSnapshot(String::from("studio-1")),
    );
    assert_eq!(
        studio.snapshots.confirm,
        Some(crate::SnapshotConfirm::Restore(String::from("studio-1")))
    );
    let _ = update(&mut studio, Message::CancelSnapshotConfirm);
    assert!(studio.snapshots.confirm.is_none());
    let _ = update(
        &mut studio,
        Message::AskDeleteSnapshot(String::from("studio-2")),
    );
    assert_eq!(
        studio.snapshots.confirm,
        Some(crate::SnapshotConfirm::Delete(String::from("studio-2")))
    );
}

#[test]
fn snapshot_reply_updates_the_list_newest_first() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.snapshots.busy = true;
    let _ = update(
        &mut studio,
        Message::SnapshotsListed(Ok(crate::snapshot::SnapshotList {
            snapshots: vec![
                crate::snapshot::SnapshotInfo {
                    id: String::from("1"),
                    name: String::from("studio-old"),
                    created_at_unix: 1_700_000_000,
                    created_label: String::from("2023-11-14 22:13:20"),
                    vm_state_bytes: 0,
                    icount: 0,
                },
                crate::snapshot::SnapshotInfo {
                    id: String::from("2"),
                    name: String::from("studio-new"),
                    created_at_unix: 1_700_100_000,
                    created_label: String::from("2023-11-16 03:33:20"),
                    vm_state_bytes: 0,
                    icount: 0,
                },
            ],
            disk_actual_bytes: 40_000_000_000,
            disk_virtual_bytes: 137_438_953_472,
            format: String::from("qcow2"),
            pending_resize: None,
            extended_l2: None,
        })),
    );
    let loaded = studio.snapshots.list.ready().expect("loaded list");
    assert_eq!(loaded.snapshots[0].name, "studio-new");
    assert_eq!(loaded.disk_actual_bytes, 40_000_000_000);

    let _ = update(
        &mut studio,
        Message::SnapshotFinished {
            op: crate::snapshot::SnapshotOp::Delete,
            name: String::from("studio-old"),
            result: Err(String::from("locked")),
        },
    );
    assert!(!studio.snapshots.busy);
    assert!(studio.status.text.contains("failed"));
}

#[test]
fn snapshot_command_passes_the_tag_with_the_create_flag() {
    let image = Path::new("C:/engine/bin/qemu-img.exe");
    let disk = Path::new("C:/vms/mac/disk.qcow2");
    let command = crate::snapshot::snapshot_command(
        image,
        disk,
        crate::snapshot::SnapshotOp::Create,
        "studio-1234",
    );
    let arguments: Vec<String> = command
        .get_args()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    // No "-f qcow2": older qemu-img (6.2) rejects it in the snapshot
    // subcommand; probing identifies qcow2 anyway.
    assert_eq!(
        arguments,
        ["snapshot", "-c", "studio-1234", &disk.to_string_lossy(),]
    );
}
