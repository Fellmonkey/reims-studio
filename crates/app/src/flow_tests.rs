//! Internal flow tests that need the launcher state.

use crate::ActionKind;
use crate::ActionResult;
use crate::CatalogState;
use crate::CtlClient;
use crate::CtlReplyKind;
use crate::DEFAULT_RAM_MIB;
use crate::Field;
use crate::InstallerJob;
use crate::InstallerKind;
use crate::InstallerState;
use crate::Message;
use crate::Modal;
use crate::Ports;
use crate::SetupStep;
use crate::Stage;
use crate::Studio;
use crate::TICKS_TO_CLEAR_SENTINEL;
use crate::animation_frames_needed;
use crate::apply_catalog;
use crate::apply_edit;
use crate::bootstrap_settings;
use crate::can_continue;
use crate::catalog;
use crate::catalog::engine_is_installed;
use crate::create_vm;
use crate::diagnose_into;
use crate::engine_ready;
use crate::finish_action;
use crate::gpu_probe;
use crate::host_facts;
use crate::host_setup::set_portable_env;
use crate::installer_version;
use crate::is_udif_dmg;
use crate::kexts_in_order;
use crate::load_vm_config;
use crate::preflight_input;
use crate::prepare_guest_agent;
use crate::prepare_installer_sync;
use crate::run_with_progress;
use crate::save_settings;
use crate::start_bridge;
use crate::state::Job;
use crate::state::Load;
use crate::stop_bridge;
use crate::test_support::{boot_with_root, suspended_info};
use crate::ui;
use crate::ui::screens::dashboard;
use crate::ui::screens::setup::doctor;
use crate::ui::screens::setup::forward_label;
use crate::ui::theme::Notice;
use crate::ui::theme::Tone;
use crate::update;
use crate::vm::vm_config;
use crate::vm_create_job;
use crate::warning_signature;
use reims_core::prelude::Channel;
use reims_core::prelude::EngineManifest;
use reims_core::prelude::HostOs;
use reims_core::prelude::Settings as StudioSettings;
use reims_core::prelude::Validate;
use reims_core::prelude::VmConfig;
use reims_core::prelude::load_json;
use reims_core::prelude::load_toml;
use reims_platform::Finding;
use reims_platform::HostMetrics;
use reims_platform::Level;
use reims_platform::PreflightReport;
use reims_platform::WhpxState;
use shadcn_iced::prelude::Mode;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::Ordering;

#[test]
fn dropped_files_land_in_the_incoming_folder() {
    let directory = tempfile::tempdir().expect("temp dir");
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let source = directory.path().join("note.txt");
    std::fs::write(&source, b"hello drop").expect("source file");
    let share = directory.path().join("share");
    let summary = crate::copy_dropped_file(&source, &share, &tr).expect("copy drop");
    assert!(summary.contains("1 file"), "{summary}");
    let incoming = share.join("incoming");
    let copied = std::fs::read_dir(&incoming)
        .expect("incoming")
        .next()
        .expect("one copied file")
        .expect("entry")
        .path();
    assert_eq!(std::fs::read(&copied).expect("copied"), b"hello drop");
    assert!(
        copied
            .file_name()
            .expect("name")
            .to_string_lossy()
            .contains("note.txt")
    );

    // A second drop of the same name never overwrites the first copy.
    let _ = crate::copy_dropped_file(&source, &share, &tr).expect("second copy");
    let count = std::fs::read_dir(&incoming).expect("incoming").count();
    assert_eq!(count, 2);
    assert!(crate::copy_dropped_file(&directory.path().join("missing.txt"), &share, &tr).is_err());
}

#[test]
fn a_suspended_vm_offers_resume_and_discard_only() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.suspend.info = Some(suspended_info(&studio));
    assert_eq!(
        dashboard::state(
            &studio,
            &crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH)
        )
        .0,
        "suspended"
    );
    let actions = dashboard::actions(&studio);
    assert!(actions.resume && actions.discard);
    assert!(!actions.start && !actions.stop && !actions.snapshot && !actions.suspend);
}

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

#[test]
fn vm_restart_refuses_a_suspended_vm() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.suspend.info = Some(suspended_info(&studio));

    let _ = update(&mut studio, Message::RestartVm);
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio.status.text.contains("Resume or discard"),
        "{}",
        studio.status.text
    );
    assert!(studio.pending_action.is_none());
}

#[test]
fn vm_restarted_success_marks_the_vm_running() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.pending_action = Some(Job::start(ActionKind::Restart));

    let config = VmConfig::new(studio.vm_name.clone());
    let _ = update(
        &mut studio,
        Message::VmRestarted(Ok(crate::VmRestartOutcome {
            config,
            was_running: true,
            stopped: true,
        })),
    );
    assert!(studio.vm.launched);
    assert!(studio.vm.started_at.is_some());
    assert!(studio.vm.launch_error.is_none());
    assert!(studio.vm_config.is_some());
    assert!(studio.pending_action.is_none());
    stop_bridge(&mut studio);
}

#[test]
fn vm_restarted_error_distinguishes_stopped_from_still_running() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());

    // Start half failed after the stop: the VM is off, with the launch error.
    studio.vm.launched = true;
    studio.pending_action = Some(Job::start(ActionKind::Restart));
    let _ = update(
        &mut studio,
        Message::VmRestarted(Err(crate::VmRestartError {
            message: String::from("start boom"),
            was_running: true,
            stopped: true,
            suspended: false,
        })),
    );
    assert!(!studio.vm.launched);
    assert_eq!(
        studio.vm.launch_error.as_deref(),
        Some("start boom"),
        "partial stop must surface as a launch failure"
    );
    assert!(studio.pending_action.is_none());

    // Stop half failed: the running VM is untouched and stays launched.
    studio.vm.launched = true;
    studio.vm.launch_error = None;
    studio.pending_action = Some(Job::start(ActionKind::Restart));
    let _ = update(
        &mut studio,
        Message::VmRestarted(Err(crate::VmRestartError {
            message: String::from("stop boom"),
            was_running: true,
            stopped: false,
            suspended: false,
        })),
    );
    assert!(studio.vm.launched, "a failed stop must not fake a stop");
    assert!(studio.vm.launch_error.is_none());
    assert_eq!(studio.status.tone, Tone::Error);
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
    assert_eq!(
        arguments,
        [
            "snapshot",
            "-c",
            "studio-1234",
            "-f",
            "qcow2",
            &disk.to_string_lossy(),
        ]
    );
}

#[tokio::test]
async fn loopback_bridge_client_allows_http() {
    let directory = tempfile::tempdir().expect("temp dir");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("address").port();
    let config = reims_guest_bridge::BridgeConfig::new(port, "token", directory.path());
    let server = tokio::spawn(reims_guest_bridge::serve_on(listener, config));
    let url = format!("http://127.0.0.1:{port}/health");
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
    // ureq is blocking: move it off the single-threaded test runtime so the
    // server task can answer while the request waits.
    let body = tokio::task::spawn_blocking(move || {
        let mut response = agent.get(&url).call().expect("loopback health request");
        response.body_mut().read_to_string().expect("body")
    })
    .await
    .expect("request task");
    assert_eq!(body, "ok");
    server.abort();
}

#[test]
fn clipboard_sync_tracks_both_directions_without_echo() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.bridge.clipboard_local = String::from("old");
    studio.bridge.clipboard_remote = String::from("old");

    // The boot-seeded form policy allows typed kinds, so the host read
    // defers its text decision to the typed capture's answer; the
    // Unchanged answer then posts the text and stamps both markers.
    let _ = update(
        &mut studio,
        Message::HostClipboardRead(Some(String::from("fresh"))),
    );
    let _ = update(
        &mut studio,
        Message::HostTypedClipboard(crate::bridge::HostTypedCapture::Unchanged(1)),
    );
    assert_eq!(studio.bridge.clipboard_local, "fresh");
    assert_eq!(studio.bridge.clipboard_remote, "fresh");
    let _ = update(&mut studio, Message::ClipboardPosted(Ok(())));
    assert!(!studio.bridge.clipboard_capture_pending);

    // The guest contour is separate: its pending flag clears on the
    // typed outcome, and an already-known text only advances the ids.
    studio.bridge.clipboard_guest_pending = true;
    let _ = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Text {
            id: 5,
            text: String::from("fresh"),
        })),
    );
    assert!(!studio.bridge.clipboard_guest_pending);
    assert_eq!(studio.bridge.clipboard_applied_id, 5);
    assert_eq!(studio.bridge.clipboard_guest_since, 5);
    assert_eq!(studio.bridge.clipboard_remote, "fresh");
}

#[test]
fn clipboard_policy_messages_write_vm_toml_and_bridge_handle() {
    use reims_core::prelude::{ClipboardDirection, ClipboardPolicy};

    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join("vms/macos-tahoe/vm.toml");
    std::fs::create_dir_all(path.parent().expect("vm dir")).expect("create vm dir");
    std::fs::write(
        &path,
        toml::to_string(&VmConfig::new("macos-tahoe")).expect("serialize"),
    )
    .expect("write vm.toml");
    let mut studio = boot_with_root(directory.path());
    assert!(studio.vm_config.is_some(), "the saved VM loaded at boot");
    let handle = std::sync::Arc::new(std::sync::RwLock::new(ClipboardPolicy::default()));
    studio.bridge.clipboard_policy_handle = Some(handle.clone());

    let _ = update(&mut studio, Message::SetClipboardEnabled(false));
    let saved = std::fs::read_to_string(&path).expect("vm.toml after disable");
    assert!(saved.contains("[clipboard]"), "{saved}");
    assert!(saved.contains("enabled = false"), "{saved}");
    assert!(!handle.read().expect("policy lock").enabled);
    assert!(!studio.form.clipboard.enabled);

    let _ = update(&mut studio, Message::ToggleClipboardSyncFiles(true));
    let _ = update(
        &mut studio,
        Message::SetClipboardDirection(ClipboardDirection::GuestToHost),
    );
    let saved = std::fs::read_to_string(&path).expect("vm.toml after retune");
    assert!(saved.contains("sync_files = true"), "{saved}");
    assert!(saved.contains("direction = \"guest_to_host\""), "{saved}");
    assert!(
        !saved.contains("clipboard_files"),
        "the first policy write migrates the legacy bool off: {saved}"
    );
    let live = *handle.read().expect("policy lock");
    assert!(!live.enabled && live.sync_files);
    assert_eq!(live.direction, ClipboardDirection::GuestToHost);
    let config = load_vm_config(directory.path(), "macos-tahoe").expect("saved config");
    assert_eq!(
        reims_core::contracts::effective_clipboard_policy(&config),
        live
    );
}

#[test]
fn guest_typed_clipboard_skips_a_policy_forbidden_kind_without_applying() {
    use reims_core::prelude::ClipboardPolicy;

    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    // Guest-to-host is off entirely in the form policy (no saved VM at
    // boot): a typed text outcome must not be written or marked applied.
    studio.form.clipboard = ClipboardPolicy {
        direction: reims_core::prelude::ClipboardDirection::HostToGuest,
        ..ClipboardPolicy::default()
    };
    let _ = update(
        &mut studio,
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Text {
            id: 9,
            text: String::from("guest secret"),
        })),
    );
    assert_eq!(
        studio.bridge.clipboard_applied_id, 0,
        "never marked applied"
    );
    assert_eq!(
        studio.bridge.clipboard_guest_since, 9,
        "since skips past it"
    );
    assert_eq!(studio.bridge.clipboard_local, "", "never written locally");
    assert!(!studio.bridge.agent_active);
}

/// A launched, agent-proven studio whose form policy lets files travel
/// host-to-guest (no saved VM at boot, so the form policy is effective).
fn frontmost_ready_studio(root: &Path) -> Studio {
    use reims_core::prelude::ClipboardPolicy;

    let mut studio = boot_with_root(root);
    studio.vm.launched = true;
    studio.bridge.agent_active = true;
    studio.form.clipboard = ClipboardPolicy {
        sync_files: true,
        ..ClipboardPolicy::default()
    };
    studio
}

#[test]
fn frontmost_send_gates_refuse_without_arming_a_pending() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = frontmost_ready_studio(directory.path());
    let incoming = directory.path().join("share/incoming");
    std::fs::create_dir_all(&incoming).expect("incoming");
    std::fs::write(incoming.join("a.txt"), b"hello").expect("incoming file");

    // VM stopped: refused before anything else.
    studio.vm.launched = false;
    let _ = update(&mut studio, Message::SendIncomingToGuest);
    assert!(studio.bridge.frontmost_paste.is_none());
    assert!(studio.status.text.contains("Start the VM first"));
    studio.vm.launched = true;

    // Agent has not proved itself: refused.
    studio.bridge.agent_active = false;
    let _ = update(&mut studio, Message::SendIncomingToGuest);
    assert!(studio.bridge.frontmost_paste.is_none());
    assert!(studio.status.text.contains("has not connected yet"));
    studio.bridge.agent_active = true;

    // File sync off in the effective policy: refused, no pending armed
    // (and the write task below is never spawned, so the host clipboard
    // is untouched — the returned task is dropped unrun in tests).
    studio.form.clipboard.sync_files = false;
    let _ = update(&mut studio, Message::SendIncomingToGuest);
    assert!(studio.bridge.frontmost_paste.is_none());
    assert_eq!(studio.status.tone, Tone::Warning);
    assert!(studio.status.text.contains("file sync is off"));
}

#[test]
fn frontmost_send_without_incoming_files_says_so() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = frontmost_ready_studio(directory.path());

    let _ = update(&mut studio, Message::SendIncomingToGuest);
    assert!(studio.bridge.frontmost_paste.is_none());
    assert_eq!(studio.status.tone, Tone::Warning);
    assert!(
        studio
            .status
            .text
            .contains("No files in the incoming folder")
    );
}

#[test]
fn frontmost_send_presses_cmd_v_once_after_publication() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = frontmost_ready_studio(directory.path());
    let incoming = directory.path().join("share/incoming");
    std::fs::create_dir_all(&incoming).expect("incoming");
    let file = incoming.join("a.txt");
    std::fs::write(&file, b"hello").expect("incoming file");

    // The click spawns the clipboard write; the write's answer arms the
    // pending (tasks are dropped unrun here, their answers are fed in).
    let _ = update(&mut studio, Message::SendIncomingToGuest);
    assert!(studio.bridge.frontmost_paste.is_none());
    assert!(
        studio.bridge.frontmost_write_pending,
        "the write-in-flight flag closes the double-click window"
    );
    let _ = update(
        &mut studio,
        Message::FrontmostClipboardWritten(Ok((vec![file], String::from("a.txt:5"), None))),
    );
    assert!(!studio.bridge.frontmost_write_pending);
    fn pending(studio: &Studio) -> &crate::state::PendingFrontmostPaste {
        studio.bridge.frontmost_paste.as_ref().expect("pending")
    }
    assert_eq!(pending(&studio).files.len(), 1);
    assert_eq!(pending(&studio).expected_fingerprint, "a.txt:5");
    assert!(!pending(&studio).sending);

    // Past the soft deadline but not yet published: no press.
    if let Some(p) = studio.bridge.frontmost_paste.as_mut() {
        p.started_at = std::time::Instant::now() - std::time::Duration::from_secs(2);
    }
    let _ = update(&mut studio, Message::Tick);
    assert!(!pending(&studio).sending, "no press before publication");

    // Published, but a staged guest paste owns the chord: still no press.
    studio.bridge.clipboard_posted_fingerprint = String::from("a.txt:5");
    studio.bridge.paste_sending = true;
    let _ = update(&mut studio, Message::Tick);
    assert!(
        !pending(&studio).sending,
        "staged paste in flight defers the press"
    );
    studio.bridge.paste_sending = false;

    // By now a tick has sighted the publication and stamped it; the
    // press still waits out the agent's apply grace from that sighting.
    let _ = update(&mut studio, Message::Tick);
    assert!(
        pending(&studio).published_at.is_some(),
        "publication sighted"
    );
    assert!(!pending(&studio).sending, "apply grace has not elapsed yet");
    if let Some(p) = studio.bridge.frontmost_paste.as_mut() {
        p.published_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
    }

    // Now the tick presses exactly once: `sending` latches, further
    // ticks do not re-press.
    let _ = update(&mut studio, Message::Tick);
    assert!(pending(&studio).sending);
    let _ = update(&mut studio, Message::Tick);
    assert!(studio.bridge.frontmost_paste.is_some());
    assert!(pending(&studio).sending);

    let _ = update(&mut studio, Message::FrontmostPastePressed(Ok(())));
    assert!(studio.bridge.frontmost_paste.is_none());
    assert_eq!(studio.status.tone, Tone::Success);
    assert!(
        studio
            .status
            .text
            .contains("Sent 1 file to the guest clipboard")
    );

    // And it stays pressed-once: later ticks find no pending.
    let _ = update(&mut studio, Message::Tick);
    assert!(studio.bridge.frontmost_paste.is_none());
}

#[test]
fn frontmost_send_times_out_when_the_capture_never_publishes() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = frontmost_ready_studio(directory.path());
    let _ = update(
        &mut studio,
        Message::FrontmostClipboardWritten(Ok((
            vec![std::path::PathBuf::from("incoming/a.txt")],
            String::from("a.txt:5"),
            None,
        ))),
    );
    assert!(studio.bridge.frontmost_paste.is_some());
    if let Some(pending) = studio.bridge.frontmost_paste.as_mut() {
        pending.started_at = std::time::Instant::now() - std::time::Duration::from_secs(4);
    }

    let _ = update(&mut studio, Message::Tick);
    assert!(studio.bridge.frontmost_paste.is_none());
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio
            .status
            .text
            .contains("never reached the guest clipboard"),
        "{}",
        studio.status.text
    );
}

#[test]
fn guest_bridge_runs_in_process_and_reports_health() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.bridge_port = String::from("18081");
    // The old implementation looked for reims-guest-bridge.exe beside the
    // launcher and silently did nothing when it was absent.
    let _task = start_bridge(&mut studio);
    assert!(studio.bridge.stop.is_some());
    assert!(studio.bridge.healthy);
    stop_bridge(&mut studio);
    assert!(studio.bridge.stop.is_none());
    assert!(!studio.bridge.healthy);
}

#[test]
fn an_attached_installer_is_ready_at_boot() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut config = VmConfig::new(String::from("macos-tahoe"));
    config.installer_attached = true;
    let path = directory.path().join("vms/macos-tahoe/vm.toml");
    std::fs::create_dir_all(path.parent().expect("vm dir")).expect("create vm dir");
    std::fs::write(&path, toml::to_string(&config).expect("serialize")).expect("write vm.toml");
    assert!(boot_with_root(directory.path()).installer.state.ready());

    config.installer_attached = false;
    std::fs::write(&path, toml::to_string(&config).expect("serialize")).expect("write vm.toml");
    assert!(!boot_with_root(directory.path()).installer.state.ready());
}

#[test]
fn a_blank_screen_dump_never_replaces_the_last_preview() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let good = crate::screen::Frame {
        handle: iced::widget::image::Handle::from_rgba(1, 1, vec![255, 0, 0, 255]),
        width: 1,
        height: 1,
        blank: false,
    };
    let _ = update(&mut studio, Message::ScreenCaptured(Ok(good)));
    assert!(studio.preview.frame.is_some());

    let blank = crate::screen::Frame {
        handle: iced::widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]),
        width: 1,
        height: 1,
        blank: true,
    };
    let _ = update(&mut studio, Message::ScreenCaptured(Ok(blank)));
    assert!(!studio.preview.frame.as_ref().expect("last frame").blank);

    studio.vm.launched = true;
    studio.preview.error = Some(String::from("QMP is not answering"));
    let _ = update(
        &mut studio,
        Message::VmCommandDone {
            kind: crate::actions::ctl::CtlReplyKind::Stop,
            result: Ok(String::from("stopped")),
        },
    );
    assert!(studio.preview.error.is_none());
    assert!(studio.preview.frame.is_some());
}

#[test]
fn guest_scripts_use_the_qemu_default_gateway() {
    let directory = tempfile::tempdir().expect("temp dir");
    prepare_guest_agent(directory.path(), "token-123", "8080").expect("prepare guest agent");
    let share = directory.path().join("share");
    let install = std::fs::read_to_string(share.join("install.sh")).expect("install.sh");
    let agent = std::fs::read_to_string(share.join("clip-agent.sh")).expect("clip-agent.sh");
    let plist = std::fs::read_to_string(share.join("reims-clip-agent.plist")).expect("plist");
    // Guest shells choke on CR: a Windows checkout must not leak CRLF through.
    assert!(!install.contains('\r'));
    assert!(!agent.contains('\r'));
    assert!(!plist.contains('\r'));
    assert!(install.contains("http://10.0.2.2:8080"));
    assert!(agent.contains(":-10.0.2.2}"));
    assert!(agent.contains("/dav\""));
    assert!(!install.contains("10.222.0.2"));
    assert!(!agent.contains("10.222.0.2"));
    assert!(!agent.contains("REPLACE_WITH_SLIRP_GATEWAY"));
    // /usr/local/bin is not writable for a standard macOS user: the agent
    // installs into the home directory and the plist is rewritten to match.
    // Atomic install: downloads land on .tmp siblings, then move into place.
    assert!(install.contains("-o \"$HOME/.local/bin/reims-clip-agent.sh.tmp\""));
    assert!(install.contains("-o \"$HOME/Library/LaunchAgents/reims-clip-agent.plist.tmp\""));
    assert!(install.contains(
        "mv \"$HOME/.local/bin/reims-clip-agent.sh.tmp\" \"$HOME/.local/bin/reims-clip-agent.sh\""
    ));
    assert!(install.contains(
        "mv \"$HOME/Library/LaunchAgents/reims-clip-agent.plist.tmp\" \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\""
    ));
    assert!(
        install.contains("sed -i '' \"s|/usr/local/bin/reims-clip-agent.sh|$agent_bin_escaped|\"")
    );
    assert!(install.contains("--connect-timeout 5 --max-time 30 --retry 2 --retry-delay 1"));
    assert!(!install.contains("-o /usr/local/bin"));
    // O4: install seeds overlay.conf defaults, create-if-absent only.
    assert!(install.contains("[ -f \"$HOME/.local/share/reims/overlay.conf\" ] || printf 'position=top-right\\nautohide_secs=6\\nclickthrough=0\\nshow_on_start=1\\n' > \"$HOME/.local/share/reims/overlay.conf\""));
}

/// A hostile bridge token (shell + XML metacharacters) must reach
/// install.sh only single-quoted and the plist only XML-escaped — never
/// bare, where it would break the script or the plist structure.
#[test]
fn guest_agent_escapes_a_hostile_token() {
    let directory = tempfile::tempdir().expect("temp dir");
    let hostile = "tok'en<&>|\\$`x`";
    prepare_guest_agent(directory.path(), hostile, "8080").expect("prepare guest agent");
    let share = directory.path().join("share");
    let install = std::fs::read_to_string(share.join("install.sh")).expect("install.sh");
    let plist = std::fs::read_to_string(share.join("reims-clip-agent.plist")).expect("plist");
    let quoted = crate::vm::shell_quote(hostile);
    assert!(
        install.contains(&format!("token={quoted}")),
        "install.sh must carry the single-quoted token:\n{install}"
    );
    assert!(
        !install.contains(&format!("token={hostile}")),
        "the bare hostile token must not appear in install.sh"
    );
    let escaped = crate::vm::xml_escape(hostile);
    assert!(
        plist.contains(&escaped),
        "plist must carry the XML-escaped token:\n{plist}"
    );
    assert!(
        !plist.contains(hostile),
        "the bare hostile token must not appear in the plist"
    );
}

#[test]
fn portable_env_sets_home_for_bundled_tools() {
    let root = Path::new("C:/ReimsStudio");
    let mut command = Command::new("reims-util");
    set_portable_env(&mut command, root);
    let values: Vec<_> = command
        .get_envs()
        .filter_map(|(key, value)| value.map(|value| (key.to_str(), value.to_str())))
        .collect();
    assert!(
        values
            .iter()
            .any(|(key, value)| *key == Some("HOME") && *value == root.to_str())
    );
    assert!(values.iter().any(|(key, value)| {
        *key == Some("XDG_CACHE_HOME") && *value == root.join("cache").to_str()
    }));
}

#[test]
#[ignore = "needs a locally installed engine bundle"]
fn bundled_reims_util_creates_firmware_without_an_msys2_shell() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/release/engines");
    // The bundled helper is `reims-util.exe` on Windows and `reims-util` on
    // Linux; accept either so the nightly test is host-independent. A host
    // without a locally installed engine bundle skips instead of failing.
    let installed = std::fs::read_dir(&root).ok().and_then(|entries| {
        entries.flatten().find_map(|entry| {
            ["reims-util.exe", "reims-util"]
                .into_iter()
                .map(|name| entry.path().join("bin").join(name))
                .find(|util| util.is_file())
                .map(|util| (entry.path(), util))
        })
    });
    let Some((_bundle, util)) = installed else {
        eprintln!(
            "skipping: no installed engine bundle under {}",
            root.display()
        );
        return;
    };
    let directory = tempfile::tempdir().expect("temp dir");
    let vm = directory.path();
    let mut command = Command::new(&util);
    set_portable_env(&mut command, directory.path());
    command
        .current_dir(vm)
        .args(["opencore", "-o", "OpenCore.qcow2"]);
    let output = command.output().expect("reims-util");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(vm.join("OpenCore.qcow2").is_file());
    assert!(vm.join("OVMF_CODE.fd").is_file());
    assert!(vm.join("OVMF_VARS.fd").is_file());
}

#[test]
#[ignore = "needs locally built reims-ctl and reims-util"]
fn registers_vm_with_bundled_reims_ctl() {
    // Skip, do not fail, when the nightly host has no locally built tools.
    let (Some(ctl_path), Some(util_path)) = (
        std::env::var_os("REIMS_TEST_CTL"),
        std::env::var_os("REIMS_TEST_UTIL"),
    ) else {
        eprintln!("skipping: REIMS_TEST_CTL/REIMS_TEST_UTIL are not set");
        return;
    };
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let id = if cfg!(windows) {
        "win64-master-test"
    } else {
        "linux64-master-test"
    };
    let engine = reims_engine_mgr::engine_dir(root, id);
    std::fs::create_dir_all(engine.join("bin")).expect("engine bin");
    std::fs::create_dir_all(engine.join("firmware")).expect("engine firmware");
    std::fs::write(
        engine.join("firmware").join("OVMF_CODE.fd"),
        vec![0u8; 4096],
    )
    .expect("ovmf code");
    // Host-aware names: `.exe` on Windows, bare names on Linux.
    std::fs::copy(
        &ctl_path,
        engine
            .join("bin")
            .join(reims_engine_mgr::Tool::ReimsCtl.file_name()),
    )
    .expect("copy ctl");
    std::fs::copy(
        &util_path,
        engine
            .join("bin")
            .join(reims_engine_mgr::Tool::ReimsUtil.file_name()),
    )
    .expect("copy util");
    std::fs::write(
        engine
            .join("bin")
            .join(reims_engine_mgr::Tool::Qemu.file_name()),
        b"qemu",
    )
    .expect("fake qemu");
    let bios = engine.join("share").join("qemu");
    std::fs::create_dir_all(&bios).expect("bios dir");
    std::fs::write(bios.join("kvmvapic.bin"), b"rom").expect("rom");
    let vm_dir = root.join("vms").join("macos-tahoe");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    for name in [
        "disk.qcow2",
        "OpenCore.qcow2",
        "installer.img",
        "OVMF_VARS.fd",
    ] {
        std::fs::write(vm_dir.join(name), vec![0u8; 4096]).expect("vm file");
    }
    let mut studio = boot_with_root(root);
    studio.installed_engine_id = Some(String::from(id));
    studio.vm_name = String::from("macos-tahoe");
    let config = vm_config(&studio).expect("valid config");
    let client = CtlClient::for_studio(&studio).expect("ctl client");
    client
        .register(
            &config,
            studio.installer.kind == InstallerKind::Offline,
            &studio.gpu.select,
        )
        .expect("register VM");
    client
        .register(
            &config,
            studio.installer.kind == InstallerKind::Offline,
            &studio.gpu.select,
        )
        .expect("re-register VM");
    let config_text = std::fs::read_to_string(
        crate::actions::ctl::ctl_vm_dir(root, "macos-tahoe").join("vm.toml"),
    )
    .expect("ctl config");
    assert!(config_text.contains("extra_args"));
    assert!(config_text.contains("\"-L\""));
    assert!(
        client
            .run(&["show", "macos-tahoe"])
            .expect("show")
            .contains("macos-tahoe")
    );
}

#[test]
fn apply_edit_routes_every_field_to_its_own_state() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    for (field, value) in [
        (Field::MacVersion, "26.4"),
        (Field::VmName, "vm-name"),
        (Field::Ram, "16384"),
        (Field::Vcpus, "8"),
        (Field::Resolution, "2560x1440"),
        (Field::BridgePort, "9090"),
        (Field::QmpPort, "4445"),
        (Field::GpuSelect, "10de:2204"),
        (Field::InstallerSource, "C:\\installer.dmg"),
    ] {
        apply_edit(&mut studio, field, value.to_owned());
    }
    assert_eq!(studio.form.macos_version, "26.4");
    assert_eq!(studio.vm_name, "vm-name");
    assert_eq!(studio.form.ram, "16384");
    assert_eq!(studio.form.vcpus, "8");
    assert_eq!(studio.form.resolution, "2560x1440");
    assert_eq!(studio.form.bridge_port, "9090");
    assert_eq!(studio.form.qmp_port, "4445");
    assert_eq!(studio.gpu.select, "10de:2204");
    assert_eq!(studio.installer.source, "C:\\installer.dmg");
    let config = vm_config(&studio).expect("fields form a valid config");
    assert_eq!(config.ram_mib, 16384);
    assert_eq!(config.resolution.width, 2560);
}

#[test]
fn installer_version_maps_wizard_versions_to_reims_util_slugs() {
    assert_eq!(installer_version("26.4"), "tahoe");
    assert_eq!(installer_version("15"), "sequoia");
    assert_eq!(installer_version("macOS Tahoe"), "tahoe");
    assert_eq!(installer_version(""), "latest");
}

#[test]
fn udif_dmg_trailer_is_recognised() {
    let directory = tempfile::tempdir().expect("temp dir");
    let dmg = directory.path().join("recovery.dmg");
    let mut bytes = vec![0u8; 1024];
    bytes[512..516].copy_from_slice(b"koly");
    std::fs::write(&dmg, bytes).expect("write");
    assert!(is_udif_dmg(&dmg).expect("probe"));
    std::fs::write(&dmg, vec![0u8; 1024]).expect("rewrite");
    assert!(!is_udif_dmg(&dmg).expect("probe"));
}

#[test]
fn install_step_waits_for_the_installer_and_the_launch() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert!(!can_continue(&studio, SetupStep::Install).0);
    studio.installer.state = InstallerState::Ready;
    assert!(!can_continue(&studio, SetupStep::Install).0);
    studio.vm.launched = true;
    assert!(can_continue(&studio, SetupStep::Install).0);
}

/// An existing-disk VM skips the macOS-version/engine-range check: the
/// Configure gate turns on a non-empty path to an existing image file,
/// and the Install gate waits on the disk import, not the installer.
#[test]
fn existing_disk_continue_gates_on_the_source_path_and_the_import() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.installer.kind = crate::InstallerKind::ExistingDisk;

    assert!(
        !can_continue(&studio, SetupStep::Configure).0,
        "no source path yet"
    );
    let missing = directory.path().join("nope.qcow2");
    studio.installer.source = missing.display().to_string();
    assert!(
        !can_continue(&studio, SetupStep::Configure).0,
        "a nonexistent source still refuses"
    );
    let source = directory.path().join("old-disk.vmdk");
    std::fs::write(&source, b"vmdk").expect("source image");
    studio.installer.source = source.display().to_string();
    assert!(
        can_continue(&studio, SetupStep::Configure).0,
        "an existing source file opens Configure with no version check"
    );

    assert!(
        !can_continue(&studio, SetupStep::Install).0,
        "import not started"
    );
    studio.disk_import.state = crate::DiskImportState::Running;
    assert!(
        !can_continue(&studio, SetupStep::Install).0,
        "import running"
    );
    studio.disk_import.state = crate::DiskImportState::Failed(String::from("bad source"));
    assert!(
        !can_continue(&studio, SetupStep::Install).0,
        "import failed"
    );
    assert!(!crate::setup_succeeded(&studio));
    studio.disk_import.state = crate::DiskImportState::Ready;
    assert!(
        !can_continue(&studio, SetupStep::Install).0,
        "imported but not launched yet"
    );
    studio.vm.launched = true;
    assert!(can_continue(&studio, SetupStep::Install).0);
    assert!(crate::setup_succeeded(&studio));
}

#[test]
fn sentinel_is_removed_after_three_seconds() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert!(studio.sentinel.exists());
    for _ in 0..TICKS_TO_CLEAR_SENTINEL {
        let _ = update(&mut studio, Message::Tick);
    }
    assert!(!studio.sentinel.exists());
}

#[test]
fn first_launch_starts_at_welcome_and_setup_finishes_to_dashboard() {
    let directory = tempfile::tempdir().expect("temp dir");
    let studio = boot_with_root(directory.path());
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Welcome));
    let mut studio = studio;
    studio.installer.state = InstallerState::Ready;
    studio.vm.launched = true;
    let _ = update(&mut studio, Message::FinishSetup);
    assert_eq!(studio.stage, Stage::Dashboard);
    assert!(directory.path().join("setup_done.flag").exists());
}

#[test]
fn finish_setup_refuses_a_failed_installer() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.installer.state = InstallerState::Failed(String::from("no image"));
    let _ = update(&mut studio, Message::FinishSetup);
    assert!(matches!(studio.stage, Stage::Setup(_)));
    assert!(!directory.path().join("setup_done.flag").exists());
    assert!(!can_continue(&studio, SetupStep::Install).0);
}

#[test]
fn boot_creates_a_default_settings_file() {
    let directory = tempfile::tempdir().expect("temp dir");
    let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let (settings, notice) = bootstrap_settings(directory.path(), &english);
    assert!(notice.is_none());
    let path = directory.path().join("settings.toml");
    assert!(path.exists());
    let loaded: StudioSettings = load_toml(&path).expect("settings");
    loaded.validate().expect("valid settings");
    assert_eq!(loaded.channel, settings.channel);
    assert_eq!(loaded.bridge_port, 8080);
}

#[test]
fn doctor_warnings_require_acknowledgement() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.stage = Stage::Setup(SetupStep::Doctor);
    assert!(!can_continue(&studio, SetupStep::Doctor).0);
    studio.doctor.report = Some(PreflightReport {
        findings: vec![Finding {
            code: "advisory",
            level: Level::Warning,
            variant: "",
            params: Vec::new(),
            message: String::from("advisory finding"),
        }],
        disable_video_decode: false,
        allow_wgpu: false,
        gpu_selection: reims_platform::GpuSelection::Default,
    });
    assert!(!can_continue(&studio, SetupStep::Doctor).0);
    let signature = warning_signature(studio.doctor.report.as_ref().unwrap()).unwrap();
    studio.doctor.warning_signature = Some(signature);
    assert!(can_continue(&studio, SetupStep::Doctor).0);
    studio.doctor.report.as_mut().unwrap().findings[0].level = Level::Blocker;
    assert!(!can_continue(&studio, SetupStep::Doctor).0);
}

#[test]
fn setup_navigation_is_present_on_every_step() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    // Pin the locale: boot resolves the developer machine's system
    // language, and these assertions spell the English labels.
    studio.locale.set_explicit(crate::i18n::Locale::ENGLISH);
    for step in SetupStep::ALL {
        assert!(
            !forward_label(step, false, &studio.locale.translator).is_empty(),
            "missing forward label on {step:?}"
        );
        assert_eq!(
            step.previous().is_some(),
            step != SetupStep::Welcome,
            "Back availability on {step:?}"
        );
    }
    assert_eq!(
        forward_label(SetupStep::Configure, true, &studio.locale.translator),
        "Continue to macOS installer"
    );
    studio.stage = Stage::Setup(SetupStep::Engine);
    write_index(directory.path());
    let engines = catalog::load(&directory.path().join("index.json")).expect("index");
    let _ = update(&mut studio, Message::CatalogFetched(Ok(engines)));
    let _ = update(&mut studio, Message::SelectEngine(0));
    let id = if cfg!(windows) {
        "win64-master-test"
    } else {
        "linux64-master-test"
    };
    write_manifest(directory.path(), id);
    let _ = update(
        &mut studio,
        Message::EngineInstalled {
            engine_id: String::from(id),
            result: Ok(()),
        },
    );
    assert_eq!(
        forward_label(SetupStep::Engine, false, &studio.locale.translator),
        "Continue"
    );
    assert!(can_continue(&studio, SetupStep::Engine).0);
}

#[test]
fn completed_actions_record_their_duration() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let started = std::time::Instant::now() - std::time::Duration::from_millis(42);
    studio.pending_action = Some(Job {
        kind: ActionKind::Doctor,
        state: Load::Loading {
            started,
            progress: None,
        },
    });
    let toast = finish_action(&mut studio, ActionKind::Doctor, ActionResult::Succeeded);
    let action = studio.last_action.as_ref().expect("action");
    assert_eq!(action.kind, ActionKind::Doctor);
    assert!(action.ok);
    assert!((42..200).contains(&action.elapsed_ms));
    let result = studio
        .toasts
        .items()
        .iter()
        .find(|item| item.id == toast)
        .expect("result toast");
    assert_eq!(result.title, "Host checks done");
    assert_eq!(
        result.description.as_deref(),
        Some(format!("Completed in {} ms", action.elapsed_ms).as_str())
    );
}

#[test]
fn catalog_falls_back_to_the_cached_index() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    write_index(directory.path());
    apply_catalog(&mut studio, Err(String::from("network down")));
    assert_eq!(studio.catalog_state, CatalogState::Cached);
    assert_eq!(studio.engines.len(), 1);
    assert!(studio.status.text.contains("Offline"));
}

#[test]
fn configure_step_rejects_invalid_form_values() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.ram = String::from("abc");
    assert!(vm_config(&studio).is_err());
    studio.form.ram = DEFAULT_RAM_MIB.to_string();
    studio.form.vcpus = String::from("0");
    assert!(vm_config(&studio).is_err());
    studio.form.vcpus = String::from("4");
    studio.form.resolution = String::from("wide");
    assert!(vm_config(&studio).is_err());
    studio.form.resolution = String::from("1920x1080");
    assert!(vm_config(&studio).is_ok());
}

#[test]
fn dismissing_a_toast_twice_is_harmless() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let id = studio
        .toasts
        .push("Saved", None, crate::ui::toast::Kind::Success);
    let _ = update(&mut studio, Message::DismissToast(id));
    let _ = update(&mut studio, Message::DismissToast(id));
    assert!(studio.toasts.is_empty());
}

#[test]
fn notify_updates_status_and_appends_even_while_paused() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let before = studio.logs.len();
    studio.notify(Tone::Warning, "check this");
    assert_eq!(studio.status, Notice::warning("check this"));
    assert_eq!(studio.logs.len(), before + 1);
    assert!(studio.logs.page(before, 1).contains("check this"));
    // Pause freezes the view, never the ingest: the line is appended
    // underneath and becomes visible again on resume.
    let _ = update(&mut studio, Message::Pause);
    assert!(studio.paused);
    assert_eq!(studio.logs_ui.frozen_len, Some(before + 1));
    studio.notify(Tone::Error, "still shown");
    assert_eq!(studio.status, Notice::error("still shown"));
    assert_eq!(studio.logs.len(), before + 3);
    assert!(studio.logs.page(before + 2, 1).contains("still shown"));
    let _ = update(&mut studio, Message::Pause);
    assert!(!studio.paused);
    assert_eq!(studio.logs_ui.frozen_len, None);
    assert!(studio.logs.page(before + 2, 1).contains("still shown"));
}

#[test]
fn unseen_errors_grow_only_while_the_panel_is_collapsed() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert!(!studio.show_logs);
    studio.push_log("ordinary line");
    assert_eq!(studio.logs_ui.unseen_errors, 0);
    studio.push_log("fatal: something failed");
    assert_eq!(studio.logs_ui.unseen_errors, 1);
    // Expanding the panel acknowledges the badge.
    let _ = update(&mut studio, Message::ToggleLogs);
    assert!(studio.show_logs);
    assert_eq!(studio.logs_ui.unseen_errors, 0);
    studio.push_log("another fatal failure");
    assert_eq!(studio.logs_ui.unseen_errors, 0);
}

#[test]
fn theme_choice_is_persisted_and_restored() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let _ = update(&mut studio, Message::SetTheme(Mode::Light));
    assert_eq!(studio.theme.mode, Mode::Light);
    assert_eq!(ui::load_ui_prefs(directory.path()).mode, Mode::Light);
    assert_eq!(
        studio.theme.theme,
        ui::theme_for(&ui::UiPrefs {
            mode: Mode::Light,
            ..ui::UiPrefs::default()
        })
    );
}

#[test]
fn saved_theme_is_restored_at_boot() {
    let directory = tempfile::tempdir().expect("temp dir");
    ui::save_ui_prefs(
        directory.path(),
        &ui::UiPrefs {
            mode: Mode::Light,
            follow_system: false,
            ..ui::UiPrefs::default()
        },
    )
    .expect("save theme");
    let studio = boot_with_root(directory.path());
    assert_eq!(studio.theme.mode, Mode::Light);
    assert!(!studio.theme.follow_system);
    assert_eq!(
        studio.theme.theme,
        ui::theme_for(&ui::UiPrefs {
            mode: Mode::Light,
            follow_system: false,
            ..ui::UiPrefs::default()
        })
    );
}

#[test]
fn tick_rate_relaxes_only_when_idle() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let slow = std::time::Duration::from_secs(1);
    assert!(!crate::needs_fast_tick(&studio), "stopped VM ticks slowly");
    assert_eq!(crate::tick_interval(&studio), slow);

    // A launched VM alone no longer forces the fast tick: off the
    // Dashboard nothing consumes sub-second cadence (the periodic
    // divisor keeps the two-second work at two seconds there).
    studio.vm.launched = true;
    assert!(
        !crate::needs_fast_tick(&studio),
        "launched VM off-Dashboard ticks slowly"
    );
    studio.stage = Stage::Settings;
    assert!(
        !crate::needs_fast_tick(&studio),
        "launched VM on Settings ticks slowly"
    );
    assert_eq!(crate::tick_interval(&studio), slow);
    studio.stage = Stage::Dashboard;
    assert!(
        crate::needs_fast_tick(&studio),
        "launched VM on Dashboard ticks fast"
    );
    assert_eq!(crate::tick_interval(&studio), crate::constants::TICK);
    studio.vm.launched = false;
    assert!(
        !crate::needs_fast_tick(&studio),
        "stopped VM on Dashboard ticks slowly"
    );

    // Busy progress work ticks fast from any page.
    studio.suspend.busy = true;
    assert!(crate::needs_fast_tick(&studio), "busy work ticks fast");
    studio.suspend.busy = false;
    assert!(!crate::needs_fast_tick(&studio));

    // A modal or a toast on screen ticks fast.
    studio.form.modal = Some(Modal::LargeLogCopy);
    assert!(crate::needs_fast_tick(&studio), "modal ticks fast");
    studio.form.modal = None;
    studio
        .toasts
        .push("Working", None, crate::ui::toast::Kind::Default);
    assert!(crate::needs_fast_tick(&studio), "toast ticks fast");
    studio.toasts = crate::ui::toast::Store::default();
    assert!(!crate::needs_fast_tick(&studio));

    // An in-flight frontmost send or staged paste claim ticks fast
    // (their deadlines are sub-second), from any page.
    studio.stage = Stage::Settings;
    studio.bridge.frontmost_write_pending = true;
    assert!(
        crate::needs_fast_tick(&studio),
        "pending frontmost send ticks fast"
    );
    studio.bridge.frontmost_write_pending = false;
    studio.bridge.paste_claim = Some((1, String::new(), false));
    assert!(crate::needs_fast_tick(&studio), "paste claim ticks fast");
    studio.bridge.paste_claim = None;
    assert!(!crate::needs_fast_tick(&studio));
}

#[test]
fn stopping_a_vm_clears_its_running_state() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.vm.launched = true;
    studio.vm.status = Some(String::from("running"));
    let _ = update(
        &mut studio,
        Message::VmCommandDone {
            kind: CtlReplyKind::Stop,
            result: Ok(String::from("stopped")),
        },
    );
    assert!(!studio.vm.launched);
    assert!(studio.vm.status.is_none());
}

#[test]
#[ignore = "needs a real host probe"]
fn doctor_probe_records_a_real_action() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    diagnose_into(&mut studio);
    assert_eq!(
        studio.last_action.as_ref().map(|a| a.kind),
        Some(ActionKind::Doctor)
    );
    assert!(studio.last_action.as_ref().is_some_and(|a| a.ok));
}

#[test]
fn busy_toast_shows_live_progress() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let id = studio.toasts.busy(
        "Preparing macOS installer",
        Some(String::from("Starting download...")),
    );
    studio.installer.state = InstallerState::Downloading(String::from("downloading"));
    let mib = 1024 * 1024;
    studio.installer.done.store(50 * mib, Ordering::Relaxed);
    studio.installer.total.store(100 * mib, Ordering::Relaxed);
    let _ = update(&mut studio, Message::Tick);
    let toast = studio
        .toasts
        .items()
        .iter()
        .find(|toast| toast.id == id)
        .expect("toast");
    assert_eq!(toast.description.as_deref(), Some("50% · 50 MiB / 100 MiB"));
}

#[test]
fn busy_toast_keeps_its_description_while_spinning() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let id = studio.toasts.busy(
        "Creating VM",
        Some(String::from("Writing macos-tahoe and its OpenCore image")),
    );
    let _ = update(&mut studio, Message::Tick);
    let toast = studio
        .toasts
        .items()
        .iter()
        .find(|toast| toast.id == id)
        .expect("toast");
    assert_eq!(toast.title, "Creating VM");
    assert_eq!(
        toast.description.as_deref(),
        Some("Writing macos-tahoe and its OpenCore image")
    );
}

#[test]
fn setup_requires_a_selected_engine() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.stage = Stage::Setup(SetupStep::Engine);
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Engine));
    assert_eq!(studio.status.tone, Tone::Warning);
    write_index(directory.path());
    let _ = update(&mut studio, Message::RefreshCatalog);
    // No network in tests; simulate the downloaded catalog result instead.
    let engines = catalog::load(&directory.path().join("index.json")).expect("index");
    let _ = update(&mut studio, Message::CatalogFetched(Ok(engines)));
    let _ = update(&mut studio, Message::SelectEngine(0));
    // Simulate a completed download; tests must not hit the network.
    let id = if cfg!(windows) {
        "win64-master-test"
    } else {
        "linux64-master-test"
    };
    write_manifest(directory.path(), id);
    let _ = update(
        &mut studio,
        Message::EngineInstalled {
            engine_id: String::from(id),
            result: Ok(()),
        },
    );
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Configure));
}

#[test]
fn vm_step_writes_vm_and_token() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let id = if cfg!(windows) {
        "win64-master-test"
    } else {
        "linux64-master-test"
    };
    write_manifest(directory.path(), id);
    studio.installed_engine_id = Some(String::from(id));
    studio.stage = Stage::Setup(SetupStep::Configure);
    let _ = update(&mut studio, Message::SetupNext);
    // The real app finishes this on a worker task; drive it synchronously
    // here so the test does not need a iced runtime.
    let job = vm_create_job(&studio).expect("vm job");
    let config = create_vm(&job).expect("vm created");
    // The real app runs this follow-up write off the UI thread after creation.
    crate::apply_host_settings_sync(directory.path(), &config.name).expect("host settings");
    let _ = update(&mut studio, Message::VmCreated(Ok((config, None))));
    let vm_dir = directory.path().join("vms/macos-tahoe");
    assert!(vm_dir.join("vm.toml").exists());
    assert_eq!(
        std::fs::read_to_string(vm_dir.join("bridge.token")).expect("token"),
        studio.bridge_token
    );
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Configure));
    assert!(studio.form.vm_created);
    assert!(studio.form.post_install_applied);
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Install));
    assert!(studio.form.modal.is_none());
    let config: VmConfig =
        reims_core::contracts::load_toml(&vm_dir.join("vm.toml")).expect("vm config");
    assert_eq!(config.scan_policy, crate::constants::SCAN_POLICY);
}

/// Full first-run walk with a real unpacked engine bundle: Welcome -> Doctor
/// (real host probes) -> engine selection -> macOS -> create the VM.
///
/// Needs a portable root prepared for the current host:
///
/// ```text
/// <root>/
///   settings.toml            channel = "master"
///   index.json                release index (host engine entries)
///   engines/<engine_id>/      unpacked engine archive
///     manifest.json
///     bin/                    qemu-img, qemu-system-x86_64, reims-ctl
///     firmware/               OpenCore.qcow2, OVMF_CODE.fd, OVMF_VARS.fd
/// ```
///
/// Runs only when `REIMS_E2E_PORTABLE_ROOT` points at such a root.
#[test]
#[ignore = "needs a real unpacked engine bundle in REIMS_E2E_PORTABLE_ROOT"]
fn real_engine_setup_to_vm() {
    let Some(root) = std::env::var_os("REIMS_E2E_PORTABLE_ROOT") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    assert!(root.join("settings.toml").exists(), "settings.toml missing");
    let mut studio = boot_with_root(&root);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Welcome));

    // Welcome -> Doctor. The real app runs the probe on a task; drive it
    // synchronously here.
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Doctor));
    diagnose_into(&mut studio);
    let report = studio.doctor.report.as_ref().expect("doctor ran");
    assert!(
        !report.has_blocker(),
        "Doctor must not block a healthy host: {}",
        report
            .findings
            .iter()
            .filter(|finding| finding.level == Level::Blocker)
            .map(|finding| finding.message.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    );
    if let Some(signature) = warning_signature(report) {
        studio.doctor.warning_signature = Some(signature);
    }
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Engine));

    // Engine: pick the first installed host engine for the channel.
    let engines = catalog::load(&studio.portable_root.join("index.json")).expect("index");
    let expected_id = engines
        .iter()
        .find(|engine| {
            engine.channel == studio.channel && engine_is_installed(&studio.portable_root, engine)
        })
        .map(|engine| engine.engine_id.clone())
        .expect("installed host engine in index");
    studio.engines = engines;
    studio.selected_engine = Some(0);
    assert!(
        studio.installed_engine_id.is_some(),
        "engine not installed in the root"
    );
    let id = studio.installed_engine_id.clone().unwrap();
    assert_eq!(id, expected_id);
    assert!(engine_ready(&studio), "selected engine is not ready");
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Configure));

    // macOS version default is supported by the engine manifest.
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Configure));

    // Configure -> create the VM with the real bundle (firmware + qemu-img).
    let _ = update(&mut studio, Message::SetupNext);
    let job = vm_create_job(&studio).expect("vm job");
    let config = create_vm(&job).expect("vm created");
    // The real app runs this follow-up write off the UI thread after creation.
    crate::apply_host_settings_sync(&studio.portable_root, &config.name).expect("host settings");
    let _ = update(&mut studio, Message::VmCreated(Ok((config, None))));
    let vm_dir = studio.portable_root.join("vms/macos-tahoe");
    assert!(vm_dir.join("vm.toml").exists(), "vm.toml written");
    assert!(vm_dir.join("bridge.token").exists(), "bridge.token written");
    assert!(vm_dir.join("disk.qcow2").exists(), "disk.qcow2 created");
    assert!(studio.form.vm_created);
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Install));
    assert!(studio.form.modal.is_none());
}

#[test]
fn settings_reject_an_invalid_port() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.bridge_port = String::from("not-a-port");
    let _ = update(&mut studio, Message::SaveSettings);
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(!directory.path().join("settings.toml").exists());
}

#[test]
fn animation_frames_follow_the_toast_store() {
    let mut store = crate::ui::toast::Store::default();
    assert!(!animation_frames_needed(&store));
    let id = store.busy("Downloading", None);
    assert!(animation_frames_needed(&store));
    store.dismiss(id);
    assert!(!animation_frames_needed(&store));
    // A finished action keeps a toast on screen but stops the 60 fps stream.
    store.push("Saved", None, crate::ui::toast::Kind::Success);
    assert!(!animation_frames_needed(&store));
}

#[test]
fn help_opened_from_doctor_closes_cleanly() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let _ = update(&mut studio, Message::ShowFixHelp("virtualization"));
    assert!(matches!(
        studio.form.modal,
        Some(Modal::FixHelp { help: _ })
    ));
    let _ = update(&mut studio, Message::CloseFixHelp);
    assert!(studio.form.modal.is_none());
}

/// A finished-export payload with one non-`Ok` Doctor finding.
fn diagnostics_dialog_fixture() -> crate::DiagnosticsDialogData {
    crate::DiagnosticsDialogData {
        outcome: crate::diagnostics::ExportOutcome {
            path: PathBuf::from("reports/reims-diagnostics-1.zip"),
            bytes: 123,
            entries: vec![
                crate::diagnostics::ExportEntry {
                    name: String::from("summary.txt"),
                    size: 10,
                },
                crate::diagnostics::ExportEntry {
                    name: String::from("logs/app.log"),
                    size: 20,
                },
            ],
            summary_text: String::from("app_version: test\n"),
            log_findings: vec![crate::diagnostics::LogFinding {
                code: "QMP_CLOSED",
                detail: String::from("qmp channel closed"),
            }],
        },
        findings: vec![Finding {
            code: "whpx",
            level: Level::Warning,
            variant: "",
            params: Vec::new(),
            message: String::from("WHPX is not available"),
        }],
    }
}

#[test]
fn diagnostics_exported_opens_the_dialog_with_its_payload() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.logs_ui.export_in_flight = true;
    let _ = update(
        &mut studio,
        Message::DiagnosticsExported(Ok(diagnostics_dialog_fixture())),
    );
    assert!(!studio.logs_ui.export_in_flight);
    assert!(matches!(studio.form.modal, Some(Modal::DiagnosticsExport)));
    let data = studio
        .logs_ui
        .diagnostics_dialog
        .as_ref()
        .expect("dialog payload stored");
    assert_eq!(data.findings.len(), 1);
    assert_eq!(data.findings[0].code, "whpx");
    assert_eq!(data.outcome.log_findings.len(), 1);
    assert_eq!(data.outcome.entries.len(), 2);
    assert!(
        studio.status.text.contains("reims-diagnostics-1.zip"),
        "{}",
        studio.status.text
    );

    let _ = update(&mut studio, Message::CloseDiagnosticsExport);
    assert!(studio.form.modal.is_none());
    assert!(studio.logs_ui.diagnostics_dialog.is_none());
}

#[test]
fn diagnostics_export_error_keeps_the_dialog_closed() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.logs_ui.export_in_flight = true;
    let _ = update(
        &mut studio,
        Message::DiagnosticsExported(Err(String::from("disk full"))),
    );
    assert!(!studio.logs_ui.export_in_flight);
    assert!(studio.form.modal.is_none());
    assert!(studio.logs_ui.diagnostics_dialog.is_none());
    assert_eq!(studio.status.tone, crate::ui::theme::Tone::Error);
}

#[test]
fn export_start_closes_large_copy_and_a_repeat_is_ignored() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.logs_ui.large_copy_pending = Some(String::from("pending log text"));
    studio.form.modal = Some(Modal::LargeLogCopy);

    let _ = update(&mut studio, Message::ExportDiagnostics);
    assert!(studio.logs_ui.export_in_flight);
    assert!(studio.form.modal.is_none());
    assert!(studio.logs_ui.large_copy_pending.is_none());

    // A second request while the export runs must not touch state (the
    // large-copy slot it would clear at start stays exactly as set).
    studio.logs_ui.large_copy_pending = Some(String::from("second pending"));
    studio.form.modal = Some(Modal::LargeLogCopy);
    let _ = update(&mut studio, Message::ExportDiagnostics);
    assert!(studio.logs_ui.export_in_flight);
    assert!(matches!(studio.form.modal, Some(Modal::LargeLogCopy)));
    assert_eq!(
        studio.logs_ui.large_copy_pending.as_deref(),
        Some("second pending")
    );
}

#[test]
fn setup_steps_round_trip_between_previous_and_next() {
    for step in SetupStep::ALL {
        if let Some(next) = step.next() {
            assert_eq!(next.previous(), Some(step), "{step:?} -> {next:?}");
        }
        if let Some(previous) = step.previous() {
            assert_eq!(previous.next(), Some(step), "{step:?} <- {previous:?}");
        }
    }
    assert_eq!(SetupStep::Install.next(), None);
}

#[test]
fn dashboard_enables_only_the_actions_its_state_allows() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let stopped = dashboard::actions(&studio);
    assert!(stopped.start && stopped.snapshot);
    assert!(!stopped.stop && !stopped.status && !stopped.eject);
    // Restart/force-stop need a running VM; delete is offered while stopped.
    assert!(!stopped.restart && !stopped.force_stop && stopped.delete);

    // A suspend snapshot does not block deletion (it is discarded with it).
    studio.suspend.info = Some(suspended_info(&studio));
    let suspended = dashboard::actions(&studio);
    assert!(suspended.delete && !suspended.start && !suspended.restart);
    studio.suspend.info = None;

    studio.vm.launched = true;
    let running = dashboard::actions(&studio);
    assert!(!running.start && !running.snapshot);
    assert!(running.stop && running.status);
    assert!(running.restart && running.force_stop && !running.delete);

    // Busy work disables restart and delete; force-stop stays the escape
    // hatch while launched.
    studio.pending_action = Some(Job::start(ActionKind::Restart));
    let restarting = dashboard::actions(&studio);
    assert!(!restarting.restart && restarting.force_stop);
    studio.pending_action = None;
    studio.vm.launched = false;
    studio.vm.deleting = true;
    assert!(!dashboard::actions(&studio).delete);
    studio.vm.deleting = false;
    studio.snapshots.busy = true;
    assert!(!dashboard::actions(&studio).delete);
    studio.snapshots.busy = false;

    studio.vm_config = Some(VmConfig::new(reims_engine_mgr::DEFAULT_VM));
    assert!(dashboard::actions(&studio).eject);
    studio.vm_config.as_mut().unwrap().installer_attached = false;
    assert!(!dashboard::actions(&studio).eject);
}

#[test]
fn telemetry_replies_reach_the_dashboard_state() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let metrics = HostMetrics {
        total_memory_mib: 16_384,
        available_memory_mib: 8_192,
        logical_cpus: 8,
        physical_cpus: Some(4),
        cpu_usage_percent: 25,
        volume_total_bytes: 500_000,
        volume_free_bytes: 200_000,
        volume_mount: String::from("C:\\"),
        tracked_file_bytes: 10_000,
    };
    studio.metrics.busy = true;
    let _ = update(&mut studio, Message::MetricsFetched(metrics.clone()));
    assert!(!studio.metrics.busy);
    assert_eq!(studio.metrics.host, Some(metrics));
    assert_eq!(crate::ui::telemetry::meters(&studio).len(), 3);

    studio.preview.busy = true;
    let _ = update(
        &mut studio,
        Message::ScreenCaptured(Err(String::from("no QMP"))),
    );
    assert!(!studio.preview.busy);
    assert_eq!(studio.preview.error.as_deref(), Some("no QMP"));
}

#[test]
fn port_validation_names_the_offending_field() {
    assert_eq!(
        Ports::parse("not-a-port", "4444")
            .expect_err("bridge port must fail")
            .to_string(),
        "bridge port must be a number"
    );
    assert_eq!(
        Ports::parse("8080", "not-a-port")
            .expect_err("QMP port must fail")
            .to_string(),
        "QMP port must be a number"
    );
    assert_eq!(
        Ports::parse("8080", "4444").expect("valid ports"),
        Ports {
            bridge: 8080,
            qmp: 4444
        }
    );
}

#[test]
fn vm_form_validation_messages_name_the_field() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.ram = String::from("abc");
    assert!(
        vm_config(&studio)
            .expect_err("RAM must fail")
            .to_string()
            .contains("invalid RAM")
    );
    studio.form.ram = DEFAULT_RAM_MIB.to_string();
    studio.form.resolution = String::from("wide");
    assert!(
        vm_config(&studio)
            .expect_err("resolution must fail")
            .to_string()
            .contains("resolution must be WIDTHxHEIGHT")
    );
}

#[test]
fn one_edit_never_touches_another_field() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.ram = String::from("16384");
    apply_edit(&mut studio, Field::VmName, String::from("other"));
    assert_eq!(studio.vm_name, "other");
    assert_eq!(studio.form.ram, "16384");
    assert_eq!(studio.form.vcpus, "4");
    assert_eq!(studio.form.bridge_port, "8080");
}

#[test]
fn the_acknowledgement_checkbox_follows_the_report_signature() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.doctor.report = Some(PreflightReport {
        findings: vec![Finding {
            code: "advisory",
            level: Level::Warning,
            variant: "",
            params: Vec::new(),
            message: String::from("advisory finding"),
        }],
        disable_video_decode: false,
        allow_wgpu: false,
        gpu_selection: reims_platform::GpuSelection::Default,
    });
    let report = studio.doctor.report.clone().expect("report");
    assert!(!doctor::acknowledged(&studio, &report));
    let signature = warning_signature(&report).expect("signature");
    studio.doctor.warning_signature = Some(signature);
    assert!(doctor::acknowledged(&studio, &report));
    // A new report with different findings unchecks the box again.
    let mut changed = report;
    changed.findings[0].message = String::from("different finding");
    assert!(!doctor::acknowledged(&studio, &changed));
}

/// One row of the `can_continue` policy table.
struct ContinueCase {
    name: &'static str,
    step: SetupStep,
    setup: fn(&mut Studio),
    allowed: bool,
    reason: &'static str,
}

fn report_with(findings: Vec<Finding>) -> PreflightReport {
    PreflightReport {
        findings,
        disable_video_decode: false,
        allow_wgpu: false,
        gpu_selection: reims_platform::GpuSelection::Default,
    }
}

fn advisory_report() -> PreflightReport {
    report_with(vec![Finding {
        code: "advisory",
        level: Level::Warning,
        variant: "",
        params: Vec::new(),
        message: String::from("advisory finding"),
    }])
}

#[test]
fn can_continue_matrix() {
    fn doctor_clean(studio: &mut Studio) {
        studio.doctor.report = Some(report_with(Vec::new()));
    }
    fn doctor_advisory(studio: &mut Studio) {
        studio.doctor.report = Some(advisory_report());
    }
    fn doctor_advisory_acked(studio: &mut Studio) {
        doctor_advisory(studio);
        studio.doctor.warning_signature = studio.doctor.report.as_ref().and_then(warning_signature);
    }
    fn doctor_blocker(studio: &mut Studio) {
        studio.doctor.report = Some(report_with(vec![Finding {
            code: "virtualization",
            level: Level::Blocker,
            variant: "",
            params: Vec::new(),
            message: String::from("virtualization is off"),
        }]));
    }
    fn doctor_running(studio: &mut Studio) {
        studio.pending_action = Some(Job::start(ActionKind::Doctor));
    }
    fn engine_installed(studio: &mut Studio) {
        install_selected_engine(studio);
    }
    fn engine_and_unsupported(studio: &mut Studio) {
        engine_installed(studio);
        studio.form.macos_version = String::from("26.3");
    }
    fn engine_and_blank(studio: &mut Studio) {
        engine_installed(studio);
        studio.form.macos_version = String::from("  ");
    }
    fn engine_and_invalid_vm(studio: &mut Studio) {
        engine_installed(studio);
        studio.form.vcpus = String::from("0");
    }
    fn installer_downloading(studio: &mut Studio) {
        studio.installer.state = InstallerState::Downloading(String::from("downloading"));
    }
    fn installer_idle(studio: &mut Studio) {
        studio.installer.state = InstallerState::Idle;
    }
    fn installer_ready(studio: &mut Studio) {
        studio.installer.state = InstallerState::Ready;
    }
    fn installer_ready_launched(studio: &mut Studio) {
        studio.installer.state = InstallerState::Ready;
        studio.vm.launched = true;
    }
    fn launch_pending(studio: &mut Studio) {
        studio.installer.state = InstallerState::Ready;
        studio.pending_action = Some(Job::start(ActionKind::Launch));
    }
    fn launch_failed(studio: &mut Studio) {
        studio.installer.state = InstallerState::Ready;
        studio.vm.launched = true;
        studio.vm.launch_error = Some(String::from("qemu exited"));
    }

    let cases = [
        ContinueCase {
            name: "welcome is always allowed",
            step: SetupStep::Welcome,
            setup: |_| {},
            allowed: true,
            reason: "",
        },
        ContinueCase {
            name: "doctor needs a report",
            step: SetupStep::Doctor,
            setup: |_| {},
            allowed: false,
            reason: "Run the host checks first.",
        },
        ContinueCase {
            name: "doctor waits for its own run",
            step: SetupStep::Doctor,
            setup: doctor_running,
            allowed: false,
            reason: "Host checks are still running.",
        },
        ContinueCase {
            name: "clean doctor report is allowed",
            step: SetupStep::Doctor,
            setup: doctor_clean,
            allowed: true,
            reason: "",
        },
        ContinueCase {
            name: "an advisory must be acknowledged",
            step: SetupStep::Doctor,
            setup: doctor_advisory,
            allowed: false,
            reason: "Acknowledge the advisory findings to continue.",
        },
        ContinueCase {
            name: "acknowledged advisories are allowed",
            step: SetupStep::Doctor,
            setup: doctor_advisory_acked,
            allowed: true,
            reason: "",
        },
        ContinueCase {
            name: "a blocker stops doctor",
            step: SetupStep::Doctor,
            setup: doctor_blocker,
            allowed: false,
            reason: "Fix the blocking checks first.",
        },
        ContinueCase {
            name: "engine must be installed",
            step: SetupStep::Engine,
            setup: |_| {},
            allowed: false,
            reason: "Download and install the selected engine first.",
        },
        ContinueCase {
            name: "installed engine is allowed",
            step: SetupStep::Engine,
            setup: engine_installed,
            allowed: true,
            reason: "",
        },
        ContinueCase {
            name: "configure needs an engine",
            step: SetupStep::Configure,
            setup: |_| {},
            allowed: false,
            reason: "Finish the guest settings before continuing.",
        },
        ContinueCase {
            name: "configure with installed engine is allowed",
            step: SetupStep::Configure,
            setup: engine_installed,
            allowed: true,
            reason: "",
        },
        ContinueCase {
            name: "configure rejects an unsupported macOS version",
            step: SetupStep::Configure,
            setup: engine_and_unsupported,
            allowed: false,
            reason: "Finish the guest settings before continuing.",
        },
        ContinueCase {
            name: "configure rejects a blank macOS version",
            step: SetupStep::Configure,
            setup: engine_and_blank,
            allowed: false,
            reason: "Finish the guest settings before continuing.",
        },
        ContinueCase {
            name: "configure rejects an invalid form",
            step: SetupStep::Configure,
            setup: engine_and_invalid_vm,
            allowed: false,
            reason: "Finish the guest settings before continuing.",
        },
        ContinueCase {
            name: "installer download blocks install",
            step: SetupStep::Install,
            setup: installer_downloading,
            allowed: false,
            reason: "Preparing the macOS installer...",
        },
        ContinueCase {
            name: "pending launch blocks install",
            step: SetupStep::Install,
            setup: launch_pending,
            allowed: false,
            reason: "Starting the VM...",
        },
        ContinueCase {
            name: "missing installer blocks install",
            step: SetupStep::Install,
            setup: installer_idle,
            allowed: false,
            reason: "Installer failed. Press Retry installer to try again.",
        },
        ContinueCase {
            name: "unlaunched vm blocks install",
            step: SetupStep::Install,
            setup: installer_ready,
            allowed: false,
            reason: "Waiting for QEMU to start...",
        },
        ContinueCase {
            name: "launch error blocks install",
            step: SetupStep::Install,
            setup: launch_failed,
            allowed: false,
            reason: "The VM failed to start. Press Start VM to try again.",
        },
        ContinueCase {
            name: "running vm allows install",
            step: SetupStep::Install,
            setup: installer_ready_launched,
            allowed: true,
            reason: "",
        },
    ];
    for step in SetupStep::ALL {
        assert!(
            cases.iter().any(|case| case.step == step),
            "no policy case for {step:?}"
        );
    }
    for case in cases {
        // A fresh root per case: `engine_installed` writes an index that would
        // otherwise make later "no engine yet" cases pass on Linux, whose
        // default channel matches the fixture.
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        studio.locale.set_explicit(crate::i18n::Locale::ENGLISH);
        (case.setup)(&mut studio);
        let (allowed, reason) = can_continue(&studio, case.step);
        assert_eq!(
            (allowed, reason.as_str()),
            (case.allowed, case.reason),
            "{}",
            case.name
        );
    }
}

fn facts_fixture() -> host_facts::Facts {
    host_facts::Facts {
        filesystem: String::from("NTFS"),
        cpu_vendor: reims_core::prelude::CpuVendor::Intel,
        elevated: true,
        whpx: WhpxState::PendingReboot,
        virtualization_enabled: Some(true),
        hyperv_hypervisor_enabled: true,
        color_depth: Some(32),
        screen_resolution: Some((1920, 1080)),
        logical_cpus: 8,
        physical_cpus: 4,
        kernel_release: Some(String::from("7.2.0-debug+")),
        kvm_accessible: true,
        kvm_ignore_msrs: Some(true),
        udmabuf_accessible: false,
        udmabuf_group: Some(String::from("kvm")),
        desktop_session: true,
        vulkan_loader: false,
        vulkan_probed: false,
        gpu_count: 1,
        identical_gpu_ids: false,
        old_vulkan_loader: false,
        vulkan_ge_13: None,
        vulkan_min_version: None,
        nvidia: false,
        sound_output: Some(true),
        sound_input: Some(false),
        udev_rule_present: true,
        usb_devices_usable: false,
        vm_max_map_count: Some(65530),
        min_ttl_ms: Some(1000),
        xkbcommon_x11_present: true,
    }
}

#[test]
fn diagnose_builds_preflight_input_from_facts() {
    let os = HostOs::current();
    let facts = facts_fixture();
    let probe = gpu_probe::Probe {
        gpus: vec![gpu_probe::Gpu {
            label: String::from("NVIDIA GeForce RTX 4090"),
            vendor_id: 0x10de,
            device_id: 0x2684,
            kind: String::from("discrete"),
            driver_file: String::from("/icd/nvidia_icd.json"),
        }],
        answered: true,
        identical_ids: true,
        old_loader: true,
    };
    let input = preflight_input(os, &facts, &probe, Some(16_384), 12_288, 2);
    assert_eq!(input.host.os, os);
    assert_eq!(input.host.filesystem, "NTFS");
    assert_eq!(input.host.available_memory_mib, 12_288);
    assert_eq!(input.host.virtualization_enabled, Some(true));
    assert_eq!(input.host.whpx, WhpxState::PendingReboot);
    assert_eq!(input.host.color_depth, Some(32));
    assert!(input.host.elevated);
    assert_eq!(input.host.cpu_vendor, reims_core::prelude::CpuVendor::Intel);
    assert!(input.host.desktop_session);
    assert_eq!(input.host.windowed_vms, 2);

    assert_eq!(input.linux.kernel_release.as_deref(), Some("7.2.0-debug+"));
    assert!(input.linux.kvm_accessible);
    assert!(!input.linux.udmabuf_accessible);
    assert_eq!(input.linux.vm_max_map_count, Some(65_530));
    assert_eq!(input.linux.min_ttl_ms, Some(1000));
    assert!(input.linux.udev_rule_present);
    assert!(!input.linux.usb_devices_usable);
    assert!(input.linux.amd_debug_kernel, "a debug kernel is detected");

    // The probe answered, so its device list wins over `vulkaninfo`.
    assert_eq!(input.vulkan.gpu_count, 1);
    assert!(input.vulkan.identical_gpu_ids);
    assert!(input.vulkan.old_vulkan_loader);
    assert!(input.vulkan.vulkan_loader);
    assert!(input.vulkan.vulkan_probed);

    assert!(input.gpu.nvidia_gpu, "the device label names NVIDIA");
    assert_eq!(input.gpu.planned_memory_mib, 16_384);
    assert_eq!(
        input.gpu.wayland_nvidia,
        std::env::var_os("WAYLAND_DISPLAY").is_some()
    );
    assert!(input.audio.audio_enabled);
    assert_eq!(input.audio.sound_output, Some(true));
    assert_eq!(input.audio.sound_input, Some(false));
    // A probed NVIDIA-only list is a confirmed non-AMD host.
    assert_eq!(input.gpu.amd_gpu, Some(false));
}

#[test]
fn preflight_input_falls_back_to_host_facts_without_a_probe() {
    let facts = host_facts::Facts {
        kernel_release: Some(String::from("7.2.0-generic")),
        vulkan_probed: true,
        gpu_count: 3,
        identical_gpu_ids: true,
        old_vulkan_loader: true,
        ..facts_fixture()
    };
    let input = preflight_input(
        HostOs::current(),
        &facts,
        &gpu_probe::Probe::default(),
        None,
        1024,
        0,
    );
    assert_eq!(input.vulkan.gpu_count, 3);
    assert!(input.vulkan.identical_gpu_ids);
    assert!(input.vulkan.old_vulkan_loader);
    assert!(
        !input.vulkan.vulkan_loader,
        "no probe and no loader is not a loader"
    );
    assert!(input.vulkan.vulkan_probed);
    assert!(!input.gpu.nvidia_gpu);
    assert_eq!(input.gpu.planned_memory_mib, 0, "unknown memory is zero");
    assert!(!input.gpu.wayland_nvidia);
    assert!(!input.linux.amd_debug_kernel);
    assert_eq!(input.host.windowed_vms, 0);
}

#[cfg(windows)]
fn write_script(path: &Path, body: &str) {
    std::fs::write(path, format!("@echo off\r\n{body}")).expect("script");
}

#[cfg(unix)]
fn write_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::write(path, format!("#!/bin/sh\nset -eu\n{body}")).expect("script");
    let mut permissions = std::fs::metadata(path)
        .expect("script metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("script mode");
}

/// One JSON progress line the fake `reims-util` prints.
#[cfg(windows)]
fn progress_line(text: &str) -> String {
    format!("echo {text}\r\n")
}

#[cfg(unix)]
fn progress_line(text: &str) -> String {
    format!("echo '{text}'\n")
}

/// A minimal UDIF DMG: the `koly` trailer is what `is_udif_dmg` looks for.
fn udif_fixture() -> Vec<u8> {
    let mut bytes = vec![0u8; 2048];
    bytes[..8].copy_from_slice(b"udifdata");
    let length = bytes.len();
    bytes[length - 512..length - 508].copy_from_slice(b"koly");
    bytes
}

/// A fake `qemu-img` that copies its input to its output, standing in for the
/// real DMG -> raw conversion.
#[cfg(windows)]
const QEMU_IMG_SHIM: &str = "copy /y \"%7\" \"%8\"\r\n";

#[cfg(unix)]
const QEMU_IMG_SHIM: &str = "cp \"$7\" \"$8\"\n";

#[test]
fn installer_pipeline_converts_dmg_and_reports_progress() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let vm_dir = root.join("vms").join("macos-tahoe");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let installers = root.join("installers");
    std::fs::create_dir_all(&installers).expect("installers dir");
    let source_bytes = udif_fixture();
    let source = installers.join("recovery.dmg");
    std::fs::write(&source, &source_bytes).expect("installer source");
    assert!(
        is_udif_dmg(&source).expect("probe"),
        "the fixture must drive the conversion branch"
    );

    let util = root.join(if cfg!(windows) {
        "reims-util.cmd"
    } else {
        "reims-util"
    });
    // JSON-escape the path so the fake tool prints a single valid JSON string:
    // Windows separators become `\\`, which parses back to one backslash.
    let image = source.display().to_string().replace('\\', "\\\\");
    write_script(
        &util,
        &[
            progress_line("starting download"),
            progress_line(r#"{"event":"progress","done":128,"total":512}"#),
            progress_line(r#"{"event":"progress","done":512,"total":512}"#),
            progress_line(&format!(
                r#"{{"event":"done","result":{{"image":"{image}"}}}}"#
            )),
        ]
        .concat(),
    );
    // `prepare_installer_sync` runs whatever image path it is given, so the
    // shim works on both hosts without a real qemu-img binary.
    let qemu_img = root.join(if cfg!(windows) {
        "qemu-img.cmd"
    } else {
        "qemu-img"
    });
    write_script(&qemu_img, QEMU_IMG_SHIM);

    let done = std::sync::atomic::AtomicU64::new(0);
    let total = std::sync::atomic::AtomicU64::new(0);
    let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    prepare_installer_sync(InstallerJob {
        util: &util,
        img: &qemu_img,
        kind: InstallerKind::Online,
        version: "tahoe",
        full_version: "26.4",
        custom: "",
        installers: &installers,
        vm_dir: &vm_dir,
        done: &done,
        total: &total,
        tr: &english,
    })
    .expect("installer prepared");

    assert_eq!(done.load(Ordering::Relaxed), 512, "last progress wins");
    assert_eq!(total.load(Ordering::Relaxed), 512);
    let prepared = std::fs::read(vm_dir.join("installer.img")).expect("installer image");
    assert_eq!(prepared, source_bytes);
    assert!(!vm_dir.join("installer.img.part").exists());

    // An `error` event fails the run even when reims-util exits successfully.
    let failing = root.join(if cfg!(windows) {
        "reims-util-fail.cmd"
    } else {
        "reims-util-fail"
    });
    write_script(
        &failing,
        &[
            progress_line("not json at all"),
            progress_line(r#"{"event":"error","message":"recovery image unavailable"}"#),
        ]
        .concat(),
    );
    let mut command = Command::new(&failing);
    let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let error = run_with_progress(&mut command, &done, &total, &english).expect_err("error event");
    assert!(error.contains("recovery image unavailable"), "{error}");
}

#[test]
fn is_udif_dmg_handles_short_and_missing_file() {
    let directory = tempfile::tempdir().expect("temp dir");
    let short = directory.path().join("short.img");
    std::fs::write(&short, vec![0u8; 511]).expect("short fixture");
    assert!(!is_udif_dmg(&short).expect("short probe"));

    let exact = directory.path().join("exact.dmg");
    let mut bytes = vec![0u8; 512];
    bytes[..4].copy_from_slice(b"koly");
    std::fs::write(&exact, &bytes).expect("exact fixture");
    assert!(is_udif_dmg(&exact).expect("exact probe"));

    let trailing = directory.path().join("trailing.dmg");
    let mut bytes = vec![0u8; 4096];
    let length = bytes.len();
    bytes[length - 512..length - 508].copy_from_slice(b"koly");
    std::fs::write(&trailing, &bytes).expect("trailer fixture");
    assert!(is_udif_dmg(&trailing).expect("trailer probe"));

    let misplaced = directory.path().join("misplaced.dmg");
    let mut bytes = vec![0u8; 4096];
    bytes[100..104].copy_from_slice(b"koly");
    std::fs::write(&misplaced, &bytes).expect("misplaced fixture");
    assert!(!is_udif_dmg(&misplaced).expect("misplaced probe"));

    let missing = directory.path().join("missing.dmg");
    assert!(
        is_udif_dmg(&missing).is_err(),
        "a missing file is an error, not a raw image"
    );
}

#[test]
fn kexts_follow_set_toml_order() {
    let directory = tempfile::tempdir().expect("temp dir");
    let guest = directory.path().join("guest");
    for name in [
        "Lilu.kext",
        "VirtualSMC.kext",
        "WhateverGreen.kext",
        "Unlisted.kext",
    ] {
        std::fs::create_dir_all(guest.join(name)).expect("kext dir");
    }
    std::fs::write(guest.join("Notes.txt"), b"not a kext").expect("plain file");
    std::fs::write(
        guest.join("set.toml"),
        "BundlePath = \"VirtualSMC.kext\"\n\
         BundlePath = \"Lilu.kext\"\n\
         BundlePath = \"Missing.kext\"\n\
         BundlePath = \"WhateverGreen.kext\"\n",
    )
    .expect("set.toml");

    let names = |paths: Vec<PathBuf>| -> Vec<String> {
        paths
            .iter()
            .map(|path| {
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    };
    let ordered = kexts_in_order(
        &guest,
        &crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH),
    )
    .expect("set.toml order");
    assert_eq!(
        names(ordered),
        ["VirtualSMC.kext", "Lilu.kext", "WhateverGreen.kext"],
        "OpenCore's Kernel > Add order is set.toml order"
    );

    std::fs::remove_file(guest.join("set.toml")).expect("drop set.toml");
    let fallback = kexts_in_order(
        &guest,
        &crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH),
    )
    .expect("alphabetical fallback");
    assert_eq!(
        names(fallback),
        [
            "Lilu.kext",
            "Unlisted.kext",
            "VirtualSMC.kext",
            "WhateverGreen.kext"
        ],
        "older bundles fall back to sorted kext folders"
    );

    assert!(
        kexts_in_order(
            &directory.path().join("absent"),
            &crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH)
        )
        .is_err(),
        "a missing guest folder is an error"
    );
}

#[test]
fn save_settings_writes_valid_toml_and_rejects_zero_ports() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.channel = Channel::Patched;
    studio.form.bridge_port = String::from("9090");
    studio.form.qmp_port = String::from("4455");
    studio.gpu.select = String::from("10de:2684");
    save_settings(&studio).expect("settings saved");

    let path = directory.path().join("settings.toml");
    let saved: StudioSettings = load_toml(&path).expect("settings.toml");
    saved.validate().expect("saved settings are valid");
    assert_eq!(saved.channel, Channel::Patched);
    assert_eq!(saved.bridge_port, 9090);
    assert_eq!(saved.qmp_port, 4455);
    assert_eq!(saved.gpu_select, "10de:2684");

    // Port 0 parses as a number but violates the contract: nothing is written.
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.bridge_port = String::from("0");
    let error = save_settings(&studio).expect_err("zero bridge port");
    assert!(error.to_string().contains("bridge_port"), "{error}");
    assert!(!directory.path().join("settings.toml").exists());

    studio.form.bridge_port = String::from("8080");
    studio.form.qmp_port = String::from("0");
    assert!(save_settings(&studio).is_err(), "zero QMP port");
    assert!(!directory.path().join("settings.toml").exists());
}

#[test]
fn restart_requires_second_click() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let _ = update(&mut studio, Message::RestartHost);
    assert!(!studio.bridge.restart_confirm);
    assert_eq!(studio.status, Notice::info("No restart is pending."));

    studio.bridge.restart_pending = true;
    let _ = update(&mut studio, Message::RestartHost);
    assert!(
        studio.bridge.restart_confirm,
        "the first click only arms the restart"
    );
    assert!(
        studio.bridge.restart_pending,
        "the first click must never restart the PC"
    );
    assert_eq!(
        studio.status,
        Notice::warning("Click Restart PC again to confirm the restart.")
    );
    // The confirmed second click is deliberately not dispatched: it would
    // really reboot the machine running this test.

    // A pending WHPX reboot arms the same confirmation.
    let mut studio = boot_with_root(directory.path());
    studio.doctor.whpx_pending_reboot = true;
    let _ = update(&mut studio, Message::RestartHost);
    assert!(studio.bridge.restart_confirm);
    assert!(!studio.bridge.restart_pending);
}

fn install_selected_engine(studio: &mut Studio) {
    write_index(&studio.portable_root);
    let engines = catalog::load(&studio.portable_root.join("index.json")).expect("index");
    let id = engines[0].engine_id.clone();
    write_manifest(&studio.portable_root, &id);
    studio.installed_engine_id = Some(id);
    studio.engines = engines;
    studio.selected_engine = Some(0);
}

fn write_index(root: &std::path::Path) {
    let prefix = if cfg!(windows) { "win64" } else { "linux64" };
    let mut engine = reims_testkit::release();
    engine.engine_id = format!("{prefix}-master-test");
    engine.os = if cfg!(windows) {
        HostOs::Windows
    } else {
        HostOs::Linux
    };
    engine.channel = Channel::Master;
    engine.archive_sha256 = "a".repeat(64);
    engine.archive_size = 14;
    engine.url = String::from("https://example.invalid/a.tar.zst");
    let index = reims_core::prelude::EngineIndex {
        schema_version: 1,
        engines: vec![engine],
    };
    let content = serde_json::to_string(&index).expect("index json");
    std::fs::write(root.join("index.json"), content).expect("write index");
}

fn write_manifest(root: &std::path::Path, engine_id: &str) {
    let mut manifest = reims_testkit::manifest();
    manifest.engine_id = String::from(engine_id);
    manifest.os = if cfg!(windows) {
        HostOs::Windows
    } else {
        HostOs::Linux
    };
    manifest.channel = Channel::Master;
    manifest.source_revision = String::from("test");
    manifest.qemu_revision = String::from("test");
    manifest.va_driver_name = None;
    manifest.va_drivers_relpath = None;
    manifest.files = std::collections::BTreeMap::new();
    manifest.guest_kexts = Vec::new();
    let content = serde_json::to_string(&manifest).expect("manifest json");
    let path = reims_engine_mgr::engine_dir(root, engine_id).join("manifest.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("manifest dir");
    }
    std::fs::write(&path, content).expect("write manifest");
    let _: EngineManifest = load_json(&path).expect("valid manifest fixture");
    let firmware = reims_engine_mgr::engine_dir(root, engine_id).join("firmware");
    std::fs::create_dir_all(&firmware).expect("firmware dir");
    for name in ["OpenCore.qcow2", "OVMF_VARS.fd", "OVMF_CODE.fd"] {
        std::fs::write(firmware.join(name), b"fixture").expect("firmware fixture");
    }
}

/// The shipped desktop entry must not pass positional arguments: the app
/// rejects them, and no MimeType is advertised, so `%U` would only ever
/// hand it file arguments it cannot open.
#[test]
fn desktop_entry_passes_no_positional_arguments() {
    let desktop = include_str!("../assets/reims-studio.desktop");
    let exec = desktop
        .lines()
        .find_map(|line| line.strip_prefix("Exec="))
        .expect("Exec line");
    assert_eq!(exec, "reims-studio", "Exec must name the binary alone");
    assert!(
        !desktop.contains("MimeType="),
        "no MimeType is advertised, so no file arguments are expected"
    );
}
