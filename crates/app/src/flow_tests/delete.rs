//! VM-deletion flow tests: confirmation gating, keep-files and
//! failure reporting. Split out of `flow_tests.rs` to keep every
//! file reviewable.

use crate::InstallerState;
use crate::Message;
use crate::SetupStep;
use crate::Stage;
use crate::state::Load;
use crate::test_support::{boot_with_root, suspended_info};
use crate::ui::theme::Tone;
use crate::update;
use reims_core::prelude::VmConfig;

#[test]
fn vm_delete_confirmation_gates_then_full_delete_resets_to_setup() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.stage = Stage::Dashboard;
    studio.vm_config = Some(VmConfig::new(studio.vm_name.clone()));
    let flag = directory.path().join("setup_done.flag");
    std::fs::write(&flag, b"done").expect("setup flag");
    studio.vm.liveness_override = Some(false);
    studio.suspend.info = Some(suspended_info(&studio));
    studio.preview.frame = Some(crate::screen::Frame {
        handle: iced::widget::image::Handle::from_rgba(1, 1, vec![255, 0, 0, 255]),
        width: 1,
        height: 1,
        blank: false,
    });
    studio.installer.state = InstallerState::Ready;
    studio.form.vm_created = true;

    // Asking only arms the confirmation; cancelling disarms it.
    let _ = update(&mut studio, Message::AskDeleteVm);
    assert_eq!(studio.vm.vm_confirm, Some(crate::VmConfirm::Delete));
    let _ = update(&mut studio, Message::CancelVmConfirm);
    assert_eq!(studio.vm.vm_confirm, None);

    // Confirming a stopped VM starts the deletion (task discarded here)
    // and clears the dialog: no confirm may linger over the reset.
    let _ = update(&mut studio, Message::AskDeleteVm);
    let _ = update(&mut studio, Message::ToggleDeleteKeepFiles(false));
    let _ = update(&mut studio, Message::ConfirmDeleteVm);
    assert!(studio.vm.deleting);
    assert_eq!(studio.vm.vm_confirm, None);

    let vm_name = studio.vm_name.clone();
    let _ = update(
        &mut studio,
        Message::VmDeleted(Ok(crate::VmDeleteOutcome {
            name: vm_name,
            existed: true,
            keep_files: false,
            registration_removed: true,
            vm_dir_removed: true,
            suspend_discarded: true,
            provision_wiped: false,
            provision_wipe_pending: false,
        })),
    );
    assert!(!studio.vm.deleting);
    assert!(!studio.vm.launched);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Welcome));
    assert!(studio.vm_config.is_none());
    assert!(!studio.form.vm_created);
    assert!(studio.suspend.info.is_none());
    assert!(matches!(studio.snapshots.list, Load::Idle));
    assert!(studio.preview.frame.is_none());
    assert!(matches!(studio.installer.state, InstallerState::Idle));
    assert!(!flag.exists(), "full delete removes the setup-done flag");
}

#[test]
fn vm_delete_keep_files_completion_stays_on_the_dashboard() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.stage = Stage::Dashboard;
    studio.vm_config = Some(VmConfig::new(studio.vm_name.clone()));
    studio.vm.liveness_override = Some(false);
    studio.form.vm_created = true;

    let _ = update(&mut studio, Message::ToggleDeleteKeepFiles(true));
    assert!(studio.vm.delete_keep_files);
    let _ = update(&mut studio, Message::AskDeleteVm);
    let _ = update(&mut studio, Message::ConfirmDeleteVm);
    assert!(studio.vm.deleting);

    let vm_name = studio.vm_name.clone();
    let _ = update(
        &mut studio,
        Message::VmDeleted(Ok(crate::VmDeleteOutcome {
            name: vm_name,
            existed: true,
            keep_files: true,
            registration_removed: true,
            vm_dir_removed: false,
            suspend_discarded: false,
            provision_wiped: false,
            provision_wipe_pending: false,
        })),
    );
    assert!(!studio.vm.deleting);
    assert_eq!(studio.stage, Stage::Dashboard);
    assert!(studio.vm_config.is_some(), "kept files keep the VM record");
    assert!(studio.form.vm_created);
}

#[test]
fn vm_delete_on_a_running_vm_refuses_before_spawning() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.vm.launched = true;
    studio.vm.liveness_override = Some(true);

    let _ = update(&mut studio, Message::AskDeleteVm);
    assert_eq!(studio.vm.vm_confirm, Some(crate::VmConfirm::Delete));
    let _ = update(&mut studio, Message::ConfirmDeleteVm);

    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio.status.text.contains("Stop the VM"),
        "{}",
        studio.status.text
    );
    assert_eq!(studio.vm.vm_confirm, None);
    assert!(
        !studio.vm.deleting,
        "the guard must refuse before any spawn"
    );
    assert!(studio.pending_action.is_none());
    assert!(studio.vm.launched);
}

#[test]
fn vm_delete_failure_reports_the_error_and_clears_the_dialog() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.vm.deleting = true;
    studio.vm.vm_confirm = Some(crate::VmConfirm::Delete);

    let _ = update(
        &mut studio,
        Message::VmDeleted(Err(String::from("folder locked"))),
    );
    assert!(!studio.vm.deleting);
    assert_eq!(studio.vm.vm_confirm, None);
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio.status.text.contains("Could not delete VM"),
        "{}",
        studio.status.text
    );
}
