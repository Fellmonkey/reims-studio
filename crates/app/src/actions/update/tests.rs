//! Reducer tests: one message in, observable state (and files) out.

mod engine_fixtures;

use crate::Message;
use crate::update;
use engine_fixtures::{engine_release_at, record_engine};
use std::sync::atomic::Ordering;

use super::bridge::{bridge_credentials, host_drop_pre_click};
use crate::bridge::staged_drop;
use crate::host_setup::HostFix;
use crate::test_support::{boot_with_root, host_drop_ready_studio};
use crate::ui::theme::Tone;
use crate::update_check::UpdateState;
use reims_core::prelude::{Channel, VmConfig, load_toml};
use reims_platform::{Finding, Level, PreflightReport};

use crate::{ActionKind, Diagnosis, InstallerKind, SetupStep, Stage, can_continue, fsutil};
use shadcn_iced::prelude::Mode;

#[test]
fn host_drop_pre_click_maps_norm_to_device_units_only_in_image() {
    let event = |norm_x: f64, norm_y: f64, in_image: bool| reims_guest_bridge::DropEvent {
        display_index: 0,
        norm_x,
        norm_y,
        in_image,
        paths: vec![String::from("C:/a.txt")],
    };
    // round(norm × 32767) on the tablet's absolute range.
    assert_eq!(
        host_drop_pre_click(&event(0.5, 0.25, true)),
        Some((16_384, 8_192))
    );
    assert_eq!(host_drop_pre_click(&event(0.0, 0.0, true)), Some((0, 0)));
    assert_eq!(
        host_drop_pre_click(&event(1.0, 1.0, true)),
        Some((32_767, 32_767))
    );
    // Outside the display image: no click, the paste lands at focus.
    assert_eq!(host_drop_pre_click(&event(0.5, 0.25, false)), None);
}

/// The two frontmost-send origins arm their pendings with opposite
/// methods: the host-drop kick (`HostDropStaged` → send) stamps
/// `drag`, a dashboard incoming-folder send stamps `copy`. The
/// capture contour reads the method off the pending when it posts
/// the send's payload (see `method_for_capture`).
#[test]
fn frontmost_send_pending_method_marks_drop_drag_and_dashboard_copy() {
    let directory = tempfile::tempdir().expect("temp dir");
    let file = directory.path().join("share/incoming/a.txt");
    std::fs::create_dir_all(file.parent().expect("incoming dir")).expect("incoming dir");
    std::fs::write(&file, b"hello").expect("incoming file");

    // Dashboard-style send (incoming folder): copy.
    let mut studio = host_drop_ready_studio(directory.path());
    let _ = update(&mut studio, Message::SendIncomingToGuest);
    assert!(studio.bridge.frontmost_write_pending);
    assert_eq!(
        studio.bridge.frontmost_write_method,
        reims_guest_bridge::ClipboardMethod::Copy
    );
    let _ = update(
        &mut studio,
        Message::FrontmostClipboardWritten(Ok((vec![file.clone()], String::from("a.txt:5"), None))),
    );
    assert_eq!(
        studio
            .bridge
            .frontmost_paste
            .as_ref()
            .expect("pending")
            .method,
        reims_guest_bridge::ClipboardMethod::Copy
    );

    // Host-drop kick: drag (with or without an in-image pre-click).
    let mut studio = host_drop_ready_studio(directory.path());
    let _ = update(
        &mut studio,
        Message::HostDropStaged {
            pre_click: Some((4000, 9000)),
            result: Ok(staged_drop(vec![file.clone()])),
        },
    );
    assert!(studio.bridge.frontmost_write_pending);
    assert_eq!(
        studio.bridge.frontmost_write_method,
        reims_guest_bridge::ClipboardMethod::Drag
    );
    let _ = update(
        &mut studio,
        Message::FrontmostClipboardWritten(Ok((
            vec![file.clone()],
            String::from("a.txt:5"),
            Some((4000, 9000)),
        ))),
    );
    assert_eq!(
        studio
            .bridge
            .frontmost_paste
            .as_ref()
            .expect("pending")
            .method,
        reims_guest_bridge::ClipboardMethod::Drag
    );
}

#[test]
fn host_drop_refusals_name_the_reason_and_never_write() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = host_drop_ready_studio(directory.path());

    // File sync host-to-guest off: the staged drop is refused by the
    // same gate as a dashboard send — notice, no clipboard write.
    studio.form.clipboard.sync_files = false;
    let _ = update(
        &mut studio,
        Message::HostDropStaged {
            pre_click: None,
            result: Ok(staged_drop(vec![std::path::PathBuf::from(
                "share/.host-drop/1/a.txt",
            )])),
        },
    );
    assert!(!studio.bridge.frontmost_write_pending);
    assert!(studio.bridge.frontmost_paste.is_none());
    assert!(
        studio.status.text.contains("file sync is off"),
        "{}",
        studio.status.text
    );

    // An empty stage (every file skipped or gone) is an error notice.
    let _ = update(
        &mut studio,
        Message::HostDropStaged {
            pre_click: None,
            result: Ok(staged_drop(Vec::new())),
        },
    );
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio
            .status
            .text
            .contains("No files in the incoming folder"),
        "{}",
        studio.status.text
    );

    // A failed stage surfaces the copy failure.
    let _ = update(
        &mut studio,
        Message::HostDropStaged {
            pre_click: None,
            result: Err(String::from("cannot copy: gone")),
        },
    );
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio.status.text.contains("cannot copy"),
        "{}",
        studio.status.text
    );
}

/// End-to-end host drop: a real bridge accepts the engine's POST with the
/// persistent drop token, the drain reads it back, the handler stages and
/// arms the send, and the tick presses the click plus the paste chord.
// The line ratchet counts this test-only file as production; cfg(test) is stripped.
#[cfg(test)]
mod host_drop_pipeline {
    use super::*;
    use reims_guest_bridge::DropEvent;

    /// A drop report for `paths` at normalized `norm_x`, in or out of the image.
    fn drop_event(paths: &[&std::path::Path], norm_x: f64, in_image: bool) -> DropEvent {
        DropEvent {
            display_index: 0,
            norm_x,
            norm_y: 0.25,
            in_image,
            paths: paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
        }
    }

    /// Stages `event` into stage `id` through the kick's worker seam and
    /// feeds the answer, returning the seam's pre-click and the staged files.
    async fn stage(
        studio: &mut crate::Studio,
        event: &DropEvent,
        id: u64,
    ) -> (Option<(u32, u32)>, Vec<std::path::PathBuf>) {
        let base = studio.portable_root.join("share/.host-drop");
        let stage_dir = base.join(id.to_string());
        let (pre_click, result) = studio
            .stage_host_drop_event_for_test(event.clone(), stage_dir)
            .await;
        let files = result.as_ref().expect("stage").files.clone();
        let _ = update(studio, Message::HostDropStaged { pre_click, result });
        (pre_click, files)
    }

    /// Feeds the clipboard write's answer and returns the armed click.
    fn arm(
        studio: &mut crate::Studio,
        files: Vec<std::path::PathBuf>,
        pre_click: Option<(u32, u32)>,
    ) -> Option<(u32, u32)> {
        let _ = update(
            studio,
            Message::FrontmostClipboardWritten(Ok((
                files,
                String::from("dropped-report.txt:17"),
                pre_click,
            ))),
        );
        studio
            .bridge
            .frontmost_paste
            .as_ref()
            .expect("pending")
            .pre_click
    }

    /// Drives the pending send past its deadlines and presses it, returning
    /// every captured QMP request.
    fn tick_and_press(studio: &mut crate::Studio) -> Vec<serde_json::Value> {
        studio.bridge.clipboard_posted_fingerprint = studio
            .bridge
            .frontmost_paste
            .as_ref()
            .expect("pending")
            .expected_fingerprint
            .clone();
        let pending = studio.bridge.frontmost_paste.as_mut().expect("pending");
        pending.started_at = std::time::Instant::now() - std::time::Duration::from_secs(2);
        let _ = update(studio, Message::Tick);
        let pending = studio.bridge.frontmost_paste.as_mut().expect("pending");
        pending.published_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        let _ = update(studio, Message::Tick);
        assert!(
            studio
                .bridge
                .frontmost_paste
                .as_ref()
                .expect("pending")
                .sending,
            "the tick armed the press"
        );
        let keys = crate::actions::update::bridge::paste_chord_keys(studio);
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let (outcome, requests) = studio
            .press_pending_frontmost_for_test(&keys, |_request| crate::qmp::FakeAction::AutoReply);
        outcome.expect("the press succeeds");
        requests
    }

    /// The absolute click request the press sends to the drop point.
    fn click_request() -> serde_json::Value {
        serde_json::json!({
            "execute": "input-send-event",
            "arguments": { "events": [
                { "type": "abs", "data": { "axis": "x", "value": 16_384 } },
                { "type": "abs", "data": { "axis": "y", "value": 8_192 } },
            ] },
        })
    }

    /// The paste chord request the press sends.
    fn paste_chord_request() -> serde_json::Value {
        serde_json::json!({
            "execute": "send-key",
            "arguments": {
                "keys": [
                    { "type": "qcode", "data": "meta_l" },
                    { "type": "qcode", "data": "v" },
                ],
                "hold-time": 40,
            },
        })
    }

    /// A press's meaningful subsequence: everything but the button
    /// press/release pair (implementation detail of the click).
    fn click_and_chord(requests: &[serde_json::Value]) -> Vec<serde_json::Value> {
        requests
            .iter()
            .filter(|request| {
                request["execute"] != "input-send-event"
                    || request["arguments"]["events"][0]["type"] != "btn"
            })
            .cloned()
            .collect()
    }

    #[tokio::test]
    async fn host_drop_pipeline_from_bridge_post_to_paste_chord() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = host_drop_ready_studio(directory.path());
        let drop_token =
            crate::host_drop_token(&directory.path().join("vms").join(&studio.vm.name));
        // The real bridge on an ephemeral loopback port, serving this
        // root's share: the drop route and the drain both carry the VM's
        // drop token; the guest bridge token cannot drain the queue.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let port = listener.local_addr().expect("address").port();
        let bridge_token = String::from("pipeline-bridge-token");
        let config = reims_guest_bridge::BridgeConfig::new(
            port,
            bridge_token.clone(),
            directory.path().join("share"),
        )
        .with_drop_token(Some(drop_token.clone()));
        let server = tokio::spawn(reims_guest_bridge::serve_on(listener, config));

        // A real temp file dropped inside the display image.
        let source = directory.path().join("dropped-report.txt");
        std::fs::write(&source, b"host drop payload").expect("source file");
        let inside = drop_event(&[&source], 0.5, true);
        let body = serde_json::to_string(&inside).expect("event json");
        let url = format!("http://127.0.0.1:{port}/host-drop");
        let token = drop_token.clone();
        tokio::task::spawn_blocking(move || {
            crate::http::loopback_agent(std::time::Duration::from_secs(2))
                .post(&url)
                .header("Authorization", format!("Bearer {token}"))
                .send(body)
                .expect("host-drop post")
        })
        .await
        .expect("post task");

        // Drain -> HostDropEvents: the kick pops the report and stages it.
        let events = studio
            .drain_host_drop_events_for_test(
                port,
                directory.path().join("vms").join(&studio.vm.name),
            )
            .await
            .expect("drain");
        assert_eq!(events, vec![inside.clone()]);
        let _ = update(&mut studio, Message::HostDropEvents(Ok(events)));
        assert!(studio.bridge.host_drop_staging);
        assert_eq!(studio.bridge.host_drop_counter, 1);

        // Stage -> HostDropStaged -> clipboard write -> tick -> press.
        let (pre_click, files) = stage(&mut studio, &inside, 1).await;
        assert_eq!(pre_click, Some((16_384, 8_192)));
        assert_eq!(arm(&mut studio, files, pre_click), pre_click);
        let pending = studio.bridge.frontmost_paste.as_ref().expect("pending");
        assert_eq!(pending.method, reims_guest_bridge::ClipboardMethod::Drag);
        assert_eq!(
            click_and_chord(&tick_and_press(&mut studio)),
            vec![click_request(), paste_chord_request()],
            "the click lands on the drop point first, the chord follows"
        );
        assert_eq!(
            std::fs::read(
                directory
                    .path()
                    .join("share/.host-drop/1/incoming/dropped-report.txt")
            )
            .expect("staged file"),
            b"host drop payload"
        );

        // FIFO + refusal: two more reports queue; the first is refused by
        // the gate, the kick must stage the second, which runs to a paste.
        let _ = update(&mut studio, Message::FrontmostPastePressed(Ok(())));
        let outside = drop_event(&[&source], 0.0, false);
        let second = drop_event(&[&source], 0.5, true);
        let _ = update(
            &mut studio,
            Message::HostDropEvents(Ok(vec![outside.clone(), second.clone()])),
        );
        assert_eq!(studio.bridge.host_drop_counter, 2);
        assert_eq!(
            studio.bridge.host_drop_queue.front(),
            Some(&second),
            "the queue is FIFO: the first report staged, the second waits"
        );
        studio.form.clipboard.sync_files = false;
        let _ = stage(&mut studio, &outside, 2).await;
        assert!(
            !studio.bridge.frontmost_write_pending,
            "the send was refused"
        );
        assert_eq!(studio.bridge.host_drop_counter, 3);
        assert!(
            studio.bridge.host_drop_staging,
            "a refused stage kicks the next queued drop"
        );
        studio.form.clipboard.sync_files = true;
        let (pre_click, files) = stage(&mut studio, &second, 3).await;
        assert_eq!(pre_click, Some((16_384, 8_192)));
        assert_eq!(arm(&mut studio, files, pre_click), pre_click);
        assert_eq!(
            click_and_chord(&tick_and_press(&mut studio)),
            vec![click_request(), paste_chord_request()],
            "the second queued drop runs to its own paste"
        );

        // Outside the image: no click is armed, so the press is the chord alone.
        let _ = update(&mut studio, Message::FrontmostPastePressed(Ok(())));
        let outside = drop_event(&[&source], 0.0, false);
        let events = vec![outside.clone()];
        let _ = update(&mut studio, Message::HostDropEvents(Ok(events)));
        assert_eq!(studio.bridge.host_drop_counter, 4);
        let (pre_click, files) = stage(&mut studio, &outside, 4).await;
        assert_eq!(pre_click, None);
        assert_eq!(arm(&mut studio, files, pre_click), None);
        let requests = tick_and_press(&mut studio);
        assert_eq!(click_and_chord(&requests), vec![paste_chord_request()]);
        server.abort();
    }
}

#[test]
fn bridge_credentials_use_the_portable_vm_token() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let vm_dir = directory.path().join("vms").join(&studio.vm.name);
    std::fs::create_dir_all(&vm_dir).expect("create vm dir");
    std::fs::write(vm_dir.join("bridge.token"), "portable-token").expect("token");
    // A stale reims-ctl copy must not win: the bridge is started with the
    // token from the portable VM folder.
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(directory.path(), &studio.vm.name);
    std::fs::create_dir_all(&ctl_dir).expect("create ctl dir");
    std::fs::write(ctl_dir.join("bridge.token"), "ctl-token").expect("ctl token");
    studio.bridge.token = String::from("generated-token");
    let (_, token) = bridge_credentials(&studio).expect("credentials");
    assert_eq!(token, "portable-token");
}

fn resize_ready_studio(root: &std::path::Path) -> crate::Studio {
    let mut studio = boot_with_root(root);
    studio.installed_engine_id = Some(String::from("test-engine"));
    studio.vm.liveness_override = Some(false);
    studio.snapshots.list = crate::state::Load::Ready(crate::snapshot::SnapshotList {
        snapshots: Vec::new(),
        disk_actual_bytes: 1 << 30,
        disk_virtual_bytes: 128 << 30,
        format: String::from("qcow2"),
        pending_resize: None,
        extended_l2: None,
    });
    studio.snapshots.resize_open = true;
    studio.snapshots.resize_draft = String::from("256G");
    studio
}

#[test]
fn resize_dialog_opens_and_cancels_without_spawning() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = resize_ready_studio(directory.path());
    studio.snapshots.resize_open = false;
    let _ = update(&mut studio, Message::AskResizeDisk);
    assert!(studio.snapshots.resize_open);
    let _ = update(&mut studio, Message::CancelResizeDisk);
    assert!(!studio.snapshots.resize_open);
    assert!(!studio.snapshots.resizing && !studio.snapshots.busy);
}

#[test]
fn resize_refuses_a_running_vm_before_spawning() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = resize_ready_studio(directory.path());
    studio.vm.liveness_override = Some(true);

    let _ = update(&mut studio, Message::ResizeDiskConfirmed);

    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio.status.text.contains("Stop the VM"),
        "{}",
        studio.status.text
    );
    assert!(!studio.snapshots.resizing && !studio.snapshots.busy);
    assert!(studio.snapshots.resize_open, "dialog stays for the user");
}

#[test]
fn resize_refuses_a_suspended_vm_before_spawning() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = resize_ready_studio(directory.path());
    studio.suspend.info = Some(crate::test_support::suspended_info(&studio));

    let _ = update(&mut studio, Message::ResizeDiskConfirmed);

    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio.status.text.contains("Resume or discard"),
        "{}",
        studio.status.text
    );
    assert!(!studio.snapshots.resizing && !studio.snapshots.busy);
}

#[test]
fn resize_with_an_invalid_draft_never_spawns() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = resize_ready_studio(directory.path());
    studio.snapshots.resize_draft = String::from("abc");

    let _ = update(&mut studio, Message::ResizeDiskConfirmed);

    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio.status.text.contains("invalid disk size"),
        "{}",
        studio.status.text
    );
    assert!(!studio.snapshots.resizing && !studio.snapshots.busy);
    assert!(studio.snapshots.resize_open, "dialog stays for a fix");
}

#[test]
fn resize_finished_updates_the_saved_disk_size_and_shows_pending() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = resize_ready_studio(directory.path());
    let vm_dir = directory.path().join("vms").join(&studio.vm.name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let config = VmConfig::new(studio.vm.name.clone());
    std::fs::write(
        vm_dir.join("vm.toml"),
        toml::to_string(&config).expect("config toml"),
    )
    .expect("vm.toml");
    studio.snapshots.busy = true;
    studio.snapshots.resizing = true;

    let _ = update(
        &mut studio,
        Message::ResizeFinished(Ok(crate::disk::ResizeResult {
            path: vm_dir.join("disk.qcow2"),
            old_virtual_bytes: 128 << 30,
            new_virtual_bytes: 256 << 30,
            guest_expand_cmd: crate::disk::GUEST_APFS_EXPAND_COMMAND.to_owned(),
        })),
    );

    assert!(!studio.snapshots.busy && !studio.snapshots.resizing);
    assert_eq!(
        studio.vm_config.as_ref().expect("config").disk_size_gib,
        256,
        "a whole-GiB resize updates the saved disk size"
    );
    assert_eq!(studio.form.disk_size_gib, "256");
    let pending = studio
        .snapshots
        .pending_resize
        .as_ref()
        .expect("pending banner state");
    assert_eq!(pending.current_bytes, 256 << 30);
    assert_eq!(pending.marker.old_virtual_bytes, 128 << 30);
    assert_eq!(pending.marker.new_virtual_bytes, 256 << 30);
    assert_eq!(pending.marker.state, crate::disk::RESIZE_STATE_HOST_DONE);
}

#[test]
fn mark_guest_expanded_clears_the_marker_and_banner() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = resize_ready_studio(directory.path());
    let vm_dir = directory.path().join("vms").join(&studio.vm.name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let disk = vm_dir.join("disk.qcow2");
    std::fs::write(&disk, b"qcow2").expect("disk");
    crate::disk::write_pending_resize(
        &disk,
        &crate::disk::PendingResize {
            old_virtual_bytes: 128 << 30,
            new_virtual_bytes: 256 << 30,
            state: crate::disk::RESIZE_STATE_HOST_DONE.to_owned(),
            created_unix: 1_700_000_000,
        },
    )
    .expect("marker");
    studio.snapshots.pending_resize = Some(crate::PendingResizeView {
        current_bytes: 256 << 30,
        marker: crate::disk::read_pending_resize(&disk).expect("marker reread"),
    });

    let _ = update(&mut studio, Message::MarkGuestExpanded);

    assert!(studio.snapshots.pending_resize.is_none());
    assert_eq!(crate::disk::read_pending_resize(&disk), None);
    assert_eq!(studio.status.tone, Tone::Success);
}

#[test]
fn cancel_install_sets_flag() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let _ = update(&mut studio, Message::CancelInstall);
    assert!(
        !studio.engine_install.cancel.load(Ordering::Relaxed),
        "nothing is installing, so nothing is cancelled"
    );

    studio.engine_install.installing = true;
    let _ = update(&mut studio, Message::CancelInstall);
    assert!(studio.engine_install.cancel.load(Ordering::Relaxed));
    assert_eq!(studio.status.tone, Tone::Warning);
    assert!(
        studio.status.text.contains("Cancelling"),
        "{}",
        studio.status.text
    );
}

#[test]
fn doctor_finished_records_signature() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.stage = Stage::Setup(SetupStep::Doctor);
    studio.doctor.warning_signature = Some(String::from("stale signature"));
    let report = PreflightReport {
        findings: vec![Finding {
            code: "gpu",
            level: Level::Warning,
            variant: "",
            params: Vec::new(),
            message: String::from("no ICD answered"),
        }],
        disable_video_decode: false,
        allow_wgpu: false,
        gpu_selection: reims_platform::GpuSelection::Default,
    };
    let signature = crate::warning_signature(&report).expect("advisory signature");

    let diagnosis = Diagnosis {
        report: report.clone(),
        gpus: Vec::new(),
        auto_gpu: None,
        gpu_probe_ok: true,
        fixes: Vec::new(),
        whpx_pending_reboot: true,
        available_memory_mib: 6144,
        logical_cpus: 8,
        physical_cpus: 4,
        screen_resolution: Some((1920, 1080)),
        network_adapters: Vec::new(),
        capture_available: false,
    };
    let _ = update(&mut studio, Message::DoctorFinished(Ok(diagnosis)));

    assert_eq!(studio.doctor.report.as_ref(), Some(&report));
    assert_eq!(
        studio.doctor.warning_signature, None,
        "a fresh report must be acknowledged again"
    );
    assert_eq!(studio.metrics.host_available_mib, Some(6144));
    assert!(studio.doctor.whpx_pending_reboot);
    assert!(studio.gpu.probe_ok);
    assert_eq!(
        studio.last_action.as_ref().map(|action| action.kind),
        Some(ActionKind::Doctor)
    );
    assert!(studio.last_action.as_ref().is_some_and(|action| action.ok));
    assert!(
        !can_continue(&studio, SetupStep::Doctor).0,
        "the new advisory is not acknowledged yet"
    );

    let _ = update(&mut studio, Message::AckWarnings(true));
    assert_eq!(studio.doctor.warning_signature, Some(signature));
    assert!(can_continue(&studio, SetupStep::Doctor).0);

    let _ = update(
        &mut studio,
        Message::DoctorFinished(Err(String::from("probe failed"))),
    );
    assert!(studio.doctor.report.is_none());
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(studio.last_action.as_ref().is_some_and(|action| !action.ok));
}

#[test]
fn eject_installer_rewrites_vm_toml() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let mut studio = boot_with_root(root);
    let vm_dir = root.join("vms").join(&studio.vm.name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let path = vm_dir.join("vm.toml");
    let config = VmConfig::new(studio.vm.name.clone());
    assert!(config.installer_attached);
    fsutil::write_toml(&path, &config).expect("vm.toml");
    studio.vm_config = None;
    studio.installer.kind = InstallerKind::Online;

    let _ = update(&mut studio, Message::EjectInstaller);

    assert_eq!(studio.status.tone, Tone::Success);
    let saved: VmConfig = load_toml(&path).expect("rewritten vm.toml");
    assert!(!saved.installer_attached);
    assert_eq!(saved.scan_policy, crate::constants::SCAN_POLICY);
    assert!(
        studio
            .vm_config
            .as_ref()
            .is_some_and(|config| !config.installer_attached),
        "the cached config follows the file"
    );
}

#[test]
fn wizard_forward_toggles_reach_the_vm_config() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let _ = update(&mut studio, Message::ToggleSshForward(true));
    let _ = update(&mut studio, Message::ToggleSmbForward(true));

    let _ = update(
        &mut studio,
        Message::SetKeymapPreset(reims_core::prelude::KeymapPreset::Mac),
    );

    let config = crate::vm::vm_config(&studio).expect("config");
    assert_eq!(
        config.forwards,
        vec![
            reims_core::prelude::GuestForward::ssh_loopback(),
            reims_core::prelude::GuestForward::smb_lan(),
        ]
    );
    assert!(config.keymap.is_macos());
}

#[test]
fn dashboard_keymap_edits_save_vm_toml() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let mut studio = boot_with_root(root);
    let vm_dir = root.join("vms").join(&studio.vm.name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let path = vm_dir.join("vm.toml");
    let config = VmConfig::new(studio.vm.name.clone());
    fsutil::write_toml(&path, &config).expect("vm.toml");
    studio.vm_config = Some(config);

    let _ = update(
        &mut studio,
        Message::SetKeymapPreset(reims_core::prelude::KeymapPreset::Mac),
    );
    assert_eq!(studio.status.tone, Tone::Success);
    let saved: VmConfig = load_toml(&path).expect("rewritten vm.toml");
    assert!(saved.keymap.is_macos());

    let _ = update(
        &mut studio,
        Message::SetKeymapMod(
            crate::state::KeyMod::Alt,
            reims_core::prelude::ModTarget::Ctrl,
        ),
    );
    let saved: VmConfig = load_toml(&path).expect("rewritten vm.toml");
    assert_eq!(saved.keymap.alt, reims_core::prelude::ModTarget::Ctrl);
    assert_eq!(
        saved.keymap.preset(),
        reims_core::prelude::KeymapPreset::Custom
    );
    assert_eq!(
        studio.form.keymap.preset(),
        reims_core::prelude::KeymapPreset::Custom
    );
}

#[test]
fn wizard_display_count_reaches_the_vm_config() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let _ = update(&mut studio, Message::SetDisplays(3));

    let config = crate::vm::vm_config(&studio).expect("config");
    assert_eq!(config.displays, 3);
}

#[test]
fn dashboard_display_count_saves_vm_toml_and_clamps() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let mut studio = boot_with_root(root);
    let vm_dir = root.join("vms").join(&studio.vm.name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let path = vm_dir.join("vm.toml");
    let config = VmConfig::new(studio.vm.name.clone());
    fsutil::write_toml(&path, &config).expect("vm.toml");
    studio.vm_config = Some(config);

    let _ = update(&mut studio, Message::SetDisplays(2));
    assert_eq!(studio.status.tone, Tone::Success);
    let saved: VmConfig = load_toml(&path).expect("rewritten vm.toml");
    assert_eq!(saved.displays, 2);
    assert_eq!(
        studio.vm_config.as_ref().map(|config| config.displays),
        Some(2)
    );

    // Out-of-range picks clamp into 1..=4 before persisting.
    let _ = update(&mut studio, Message::SetDisplays(9));
    let saved: VmConfig = load_toml(&path).expect("rewritten vm.toml");
    assert_eq!(saved.displays, 4);
    assert_eq!(studio.form.displays, 4);
}

/// A booted studio whose saved VM contract exists on disk and in memory,
/// the shape every Settings-saver form test needs.
fn saved_vm_studio(root: &std::path::Path) -> crate::Studio {
    let mut studio = boot_with_root(root);
    let vm_dir = root.join("vms").join(&studio.vm.name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let config = VmConfig::new(studio.vm.name.clone());
    fsutil::write_toml(&vm_dir.join("vm.toml"), &config).expect("vm.toml");
    studio.vm_config = Some(config);
    studio
}

fn next_start_toast_shown(studio: &crate::Studio) -> bool {
    studio
        .toasts
        .items()
        .iter()
        .any(|toast| toast.title == "Applies at the next VM start")
}

#[test]
fn next_start_save_on_running_vm_pops_the_toast() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = saved_vm_studio(directory.path());
    studio.vm.launched = true;

    let _ = update(&mut studio, Message::ToggleVmAudio(true));

    assert_eq!(studio.status.tone, Tone::Success);
    assert!(
        next_start_toast_shown(&studio),
        "a deferred save on a running VM says so in a popup: {:?}",
        studio.toasts.items()
    );
    let saved: VmConfig = load_toml(
        &directory
            .path()
            .join("vms")
            .join(&studio.vm.name)
            .join("vm.toml"),
    )
    .expect("rewritten vm.toml");
    assert!(saved.audio, "the save itself still lands in vm.toml");
}

#[test]
fn next_start_save_on_stopped_vm_pops_no_toast() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = saved_vm_studio(directory.path());
    assert!(!studio.vm.launched, "the VM starts stopped in this fixture");

    let _ = update(&mut studio, Message::ToggleVmAudio(true));

    assert_eq!(studio.status.tone, Tone::Success);
    assert!(
        studio.toasts.is_empty(),
        "next to a stopped VM the deferral needs no popup"
    );
}

#[test]
fn immediate_save_on_running_vm_pops_no_next_start_toast() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = saved_vm_studio(directory.path());
    studio.vm.launched = true;

    let _ = update(&mut studio, Message::SetClipboardEnabled(false));

    assert_eq!(studio.status.tone, Tone::Success);
    assert!(
        !next_start_toast_shown(&studio),
        "the clipboard policy retunes the running bridge at once"
    );
}

#[test]
fn display_bundle_splits_its_toast_by_field() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = saved_vm_studio(directory.path());
    studio.vm.launched = true;

    // Borderless applies to the running guest window on the next tick.
    let _ = update(&mut studio, Message::ToggleBorderless(true));
    assert_eq!(studio.status.tone, Tone::Success);
    assert!(
        !next_start_toast_shown(&studio),
        "borderless is immediate: {:?}",
        studio.toasts.items()
    );

    // The display count is baked into the registration: next start.
    let _ = update(&mut studio, Message::SetDisplays(2));
    assert_eq!(studio.status.tone, Tone::Success);
    assert!(
        next_start_toast_shown(&studio),
        "the display count defers to the next start: {:?}",
        studio.toasts.items()
    );
}

#[test]
fn failed_next_start_save_pops_no_toast() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = saved_vm_studio(directory.path());
    studio.vm.launched = true;
    // A fresh VM config has the installer attached, which refuses a
    // disk-controller change without writing anything.
    assert!(
        studio
            .vm_config
            .as_ref()
            .is_some_and(|config| config.installer_attached)
    );

    let _ = update(
        &mut studio,
        Message::SetVmDiskBus(reims_core::prelude::DiskBus::SataLegacy),
    );

    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        !next_start_toast_shown(&studio),
        "a refused save announces the refusal, never the deferral"
    );
}

#[test]
fn keymap_custom_tab_forces_selection_until_a_preset_is_picked() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let mut studio = boot_with_root(root);
    let vm_dir = root.join("vms").join(&studio.vm.name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let path = vm_dir.join("vm.toml");
    let config = VmConfig::new(studio.vm.name.clone());
    fsutil::write_toml(&path, &config).expect("vm.toml");
    studio.vm_config = Some(config);

    let _ = update(
        &mut studio,
        Message::SetKeymapPreset(reims_core::prelude::KeymapPreset::Custom),
    );
    assert!(studio.form.keymap_custom_forced);
    // Nothing persisted changed: the saved keymap is still the raw
    // default, and the forced flag is session-only.
    let saved: VmConfig = load_toml(&path).expect("vm.toml");
    assert_eq!(saved.keymap, reims_core::prelude::KeymapConfig::default());

    let _ = update(
        &mut studio,
        Message::SetKeymapPreset(reims_core::prelude::KeymapPreset::Raw),
    );
    assert!(!studio.form.keymap_custom_forced);
}

#[test]
fn keymap_binding_edits_persist_and_invalid_rows_do_not() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let mut studio = boot_with_root(root);
    let vm_dir = root.join("vms").join(&studio.vm.name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let path = vm_dir.join("vm.toml");
    let config = VmConfig::new(studio.vm.name.clone());
    fsutil::write_toml(&path, &config).expect("vm.toml");
    studio.vm_config = Some(config);

    // A chip adds a complete binding and persists it.
    let _ = update(
        &mut studio,
        Message::AddKeymapBindingPreset("alt+space", "cmd+space"),
    );
    let saved: VmConfig = load_toml(&path).expect("vm.toml");
    assert_eq!(saved.keymap.bindings.len(), 1);
    assert_eq!(saved.keymap.bindings[0].host, "alt+space");
    assert_eq!(saved.keymap.bindings[0].guest, "cmd+space");
    assert_eq!(
        saved.keymap.preset(),
        reims_core::prelude::KeymapPreset::Custom
    );

    // Typing an invalid guest side keeps the saved binding intact.
    let _ = update(
        &mut studio,
        Message::EditKeymapBindingGuest(0, String::from("cmd++space")),
    );
    let saved: VmConfig = load_toml(&path).expect("vm.toml");
    assert_eq!(saved.keymap.bindings[0].guest, "cmd+space");

    // Fixing it back persists again.
    let _ = update(
        &mut studio,
        Message::EditKeymapBindingGuest(0, String::from("ctrl+space")),
    );
    let saved: VmConfig = load_toml(&path).expect("vm.toml");
    assert_eq!(saved.keymap.bindings[0].guest, "ctrl+space");

    // A preset click sets the modifiers but keeps the binding.
    let _ = update(
        &mut studio,
        Message::SetKeymapPreset(reims_core::prelude::KeymapPreset::Mac),
    );
    let saved: VmConfig = load_toml(&path).expect("vm.toml");
    assert_eq!(saved.keymap.bindings.len(), 1);
    assert_eq!(saved.keymap.ctrl, reims_core::prelude::ModTarget::Meta);
    assert_eq!(
        crate::qmp::parse_key_chord("alt+space", &saved.keymap).expect("chord"),
        ["ctrl", "spc"]
    );

    // Deleting the row persists the empty list.
    let _ = update(&mut studio, Message::DeleteKeymapBinding(0));
    let saved: VmConfig = load_toml(&path).expect("vm.toml");
    assert!(saved.keymap.bindings.is_empty());
}

#[test]
fn keymap_shift_none_persists() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let mut studio = boot_with_root(root);
    let vm_dir = root.join("vms").join(&studio.vm.name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let path = vm_dir.join("vm.toml");
    let config = VmConfig::new(studio.vm.name.clone());
    fsutil::write_toml(&path, &config).expect("vm.toml");
    studio.vm_config = Some(config);

    let _ = update(
        &mut studio,
        Message::SetKeymapMod(
            crate::state::KeyMod::Shift,
            reims_core::prelude::ModTarget::None,
        ),
    );
    let saved: VmConfig = load_toml(&path).expect("vm.toml");
    assert_eq!(saved.keymap.shift, reims_core::prelude::ModTarget::None);
    assert_eq!(
        crate::qmp::parse_key_chord_mods("shift+a", &saved.keymap).expect("chord"),
        ["a"]
    );
}

#[test]
fn dashboard_forward_edits_save_vm_toml() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let mut studio = boot_with_root(root);
    let vm_dir = root.join("vms").join(&studio.vm.name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    let path = vm_dir.join("vm.toml");
    let config = VmConfig::new(studio.vm.name.clone());
    fsutil::write_toml(&path, &config).expect("vm.toml");
    studio.vm_config = Some(config);

    let _ = update(&mut studio, Message::AddPresetForward(1));
    assert_eq!(studio.status.tone, Tone::Success);
    let saved: VmConfig = load_toml(&path).expect("rewritten vm.toml");
    assert_eq!(
        saved.forwards,
        vec![reims_core::prelude::GuestForward::smb_lan()]
    );

    let _ = update(&mut studio, Message::CycleForwardBind(0));
    let saved: VmConfig = load_toml(&path).expect("rewritten vm.toml");
    assert_eq!(
        saved.forwards[0].bind,
        reims_core::prelude::ForwardBind::Loopback
    );

    let _ = update(&mut studio, Message::ForwardDraftHost(String::from("8080")));
    let _ = update(
        &mut studio,
        Message::ForwardDraftGuest(String::from("9090")),
    );
    let _ = update(&mut studio, Message::ForwardDraftAll(true));
    let _ = update(&mut studio, Message::AddForward);
    let saved: VmConfig = load_toml(&path).expect("rewritten vm.toml");
    assert_eq!(saved.forwards.len(), 2);
    assert_eq!(saved.forwards[1].host_port, 8080);
    assert_eq!(saved.forwards[1].guest_port, 9090);
    assert_eq!(
        saved.forwards[1].bind,
        reims_core::prelude::ForwardBind::All
    );

    let _ = update(&mut studio, Message::RemoveForward(0));
    let saved: VmConfig = load_toml(&path).expect("rewritten vm.toml");
    assert_eq!(saved.forwards.len(), 1);
    assert_eq!(saved.forwards[0].host_port, 8080);
}

#[test]
fn fix_applied_marks_fix_and_reruns() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.doctor.fixes = vec![HostFix {
        code: "whpx",
        title: String::from("Enable WHPX"),
        detail: String::from("detail"),
        variant: "",
        params: Vec::new(),
        command: String::from("command"),
        done: false,
        restart: false,
    }];
    let _ = update(
        &mut studio,
        Message::FixApplied {
            label: String::from("Enable WHPX"),
            code: String::from("whpx"),
            result: Ok(String::from("feature enabled")),
            restart: false,
        },
    );
    assert!(studio.doctor.fixes[0].done, "the fix is recorded");
    assert!(!studio.doctor.fix_busy);
    assert_eq!(
        studio.pending_action.as_ref().map(|job| job.kind),
        Some(ActionKind::Doctor),
        "a fix that needs no restart re-runs the host checks"
    );
    assert!(
        studio.status.text.contains("Checking this PC"),
        "{}",
        studio.status.text
    );

    let mut studio = boot_with_root(directory.path());
    studio.doctor.fixes = vec![HostFix {
        code: "whpx",
        title: String::from("Enable WHPX"),
        detail: String::from("detail"),
        variant: "",
        params: Vec::new(),
        command: String::from("command"),
        done: false,
        restart: true,
    }];
    let _ = update(
        &mut studio,
        Message::FixApplied {
            label: String::from("Enable WHPX"),
            code: String::from("whpx"),
            result: Ok(String::new()),
            restart: true,
        },
    );
    assert!(studio.doctor.fixes[0].done);
    assert!(studio.bridge.restart_pending);
    assert!(!studio.bridge.restart_confirm);
    assert!(
        studio.pending_action.is_none(),
        "a fix that needs a restart is not re-checked yet"
    );
    assert!(studio.logs.page(0, 64).contains("restart"));
}

#[test]
fn set_theme_saves_file() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let _ = update(&mut studio, Message::SetTheme(Mode::Light));
    assert_eq!(studio.theme.mode, Mode::Light);
    assert_eq!(crate::ui::load_ui_prefs(directory.path()).mode, Mode::Light);
    let raw = std::fs::read_to_string(directory.path().join("ui_settings.toml"))
        .expect("ui_settings.toml");
    assert_eq!(
        raw,
        "theme = \"light\"\nbase = \"zinc\"\naccent = \"blue\"\nradius = \"default\"\nautoupdate = true\ntray_hide = true\nautostart_app = false\nautostart_vm = false\nengine_update_channels = \"master\"\nactive_vm = \"macos-tahoe\"\nlog_height_px = 220\nfullscreen_hotkey_enabled = false\nfullscreen_hotkey = \"Ctrl+Shift+F\"\n"
    );
    assert_eq!(studio.status.tone, Tone::Success);

    let _ = update(
        &mut studio,
        Message::SetUiBase(shadcn_iced::theme::BaseColor::Mauve),
    );
    assert_eq!(studio.theme.base, shadcn_iced::theme::BaseColor::Mauve);
    let prefs = crate::ui::load_ui_prefs(directory.path());
    assert_eq!(prefs.base, shadcn_iced::theme::BaseColor::Mauve);
    assert_eq!(prefs.mode, Mode::Light);

    let _ = update(
        &mut studio,
        Message::SetUiAccent(Some(shadcn_iced::theme::Accent::Amber)),
    );
    assert_eq!(studio.theme.accent, Some(shadcn_iced::theme::Accent::Amber));

    let _ = update(
        &mut studio,
        Message::SetUiRadius(shadcn_iced::theme::Radius::Large),
    );
    assert_eq!(studio.theme.radius, shadcn_iced::theme::Radius::Large);
    assert_eq!(
        crate::ui::load_ui_prefs(directory.path()).radius,
        shadcn_iced::theme::Radius::Large
    );

    let _ = update(&mut studio, Message::SetThemeSystem);
    assert!(studio.theme.follow_system);
    // Detection runs off-thread; its result arrives as a follow-up
    // message which applies and persists the detected mode.
    let _ = update(&mut studio, Message::SystemModeDetected(Mode::Light));
    assert_eq!(studio.theme.mode, Mode::Light);
    let raw = std::fs::read_to_string(directory.path().join("ui_settings.toml"))
        .expect("ui_settings.toml");
    assert!(
        !raw.contains("theme ="),
        "following the system stores no theme choice: {raw}"
    );
    assert!(crate::ui::load_ui_prefs(directory.path()).follow_system);
}

fn update_candidate(version: &str) -> crate::update_check::UpdateCandidate {
    crate::update_check::UpdateCandidate {
        version: version.to_owned(),
        asset_name: String::from("reims-studio-windows-x64.exe"),
        asset_url: String::from("https://example.invalid/update.exe"),
        asset_size: 42,
        checksum_url: Some(String::from("https://example.invalid/SHA256SUMS")),
    }
}

#[test]
fn update_check_offers_a_collapsed_pill_and_dismiss_suppresses_that_version() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());

    let _ = update(
        &mut studio,
        Message::UpdateCheckFinished {
            channel: crate::update_check::UpdateChannel::Stable,
            result: Ok(Some(update_candidate("9.9.9"))),
        },
    );
    assert!(matches!(studio.update.state, UpdateState::Available { .. }));
    assert!(!studio.update.card_open, "a fresh update starts collapsed");
    assert_eq!(studio.update.state.version(), Some("9.9.9"));

    let _ = update(&mut studio, Message::ToggleUpdateCard);
    assert!(studio.update.card_open);

    let _ = update(&mut studio, Message::DismissUpdate);
    assert_eq!(studio.update.state, UpdateState::Idle);
    assert_eq!(studio.update.dismissed_version.as_deref(), Some("9.9.9"));
    assert!(studio.update.state.candidate().is_none());
    assert!(!studio.update.card_open);

    // The same version stays suppressed; only a newer one re-offers.
    let _ = update(
        &mut studio,
        Message::UpdateCheckFinished {
            channel: crate::update_check::UpdateChannel::Stable,
            result: Ok(Some(update_candidate("9.9.9"))),
        },
    );
    assert_eq!(studio.update.state, UpdateState::Idle);
    let _ = update(
        &mut studio,
        Message::UpdateCheckFinished {
            channel: crate::update_check::UpdateChannel::Stable,
            result: Ok(Some(update_candidate("10.0.0"))),
        },
    );
    assert!(matches!(studio.update.state, UpdateState::Available { .. }));
    assert_eq!(studio.update.state.version(), Some("10.0.0"));
}

#[test]
fn failed_update_download_keeps_the_retry_candidate() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let candidate = update_candidate("1.0.0");
    studio.update.state = UpdateState::Downloading {
        candidate: candidate.clone(),
    };
    studio.update.card_open = true;

    let _ = update(
        &mut studio,
        Message::UpdateDownloadFinished(Err(crate::error::AppError::Task(String::from(
            "network down",
        )))),
    );
    assert_eq!(
        studio.update.state,
        UpdateState::Failed {
            message: String::from("network down"),
            candidate: Some(candidate),
        }
    );
    assert!(studio.update.card_open, "the failure stays visible");

    // Retry starts a fresh download from the kept candidate.
    let _ = update(&mut studio, Message::DownloadUpdate);
    assert!(matches!(
        studio.update.state,
        UpdateState::Downloading { .. }
    ));
}

#[test]
fn cancelled_update_download_returns_to_available() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let candidate = update_candidate("1.0.0");
    studio.update.state = UpdateState::Downloading { candidate };
    studio.update.downloaded.store(10, Ordering::Relaxed);

    let _ = update(
        &mut studio,
        Message::UpdateDownloadFinished(Err(crate::error::AppError::Cancelled)),
    );
    assert!(matches!(studio.update.state, UpdateState::Available { .. }));
    assert_eq!(studio.update.downloaded.load(Ordering::Relaxed), 0);
}

#[test]
fn cancel_update_download_only_while_downloading() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let _ = update(&mut studio, Message::CancelUpdateDownload);
    assert!(!studio.update.cancel.load(Ordering::Relaxed));

    studio.update.state = UpdateState::Downloading {
        candidate: update_candidate("1.0.0"),
    };
    let _ = update(&mut studio, Message::CancelUpdateDownload);
    assert!(studio.update.cancel.load(Ordering::Relaxed));
}

#[test]
fn set_autoupdate_persists_the_kill_switch() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert!(studio.update.autoupdate);

    let _ = update(&mut studio, Message::SetAutoUpdate(false));
    assert!(!studio.update.autoupdate);
    assert!(!crate::ui::load_ui_prefs(directory.path()).autoupdate);
    let raw = std::fs::read_to_string(directory.path().join("ui_settings.toml"))
        .expect("ui_settings.toml");
    assert!(raw.contains("autoupdate = false"), "{raw}");
    assert_eq!(
        crate::ui::load_ui_prefs(directory.path()).mode,
        studio.theme.mode
    );

    let _ = update(&mut studio, Message::SetAutoUpdate(true));
    assert!(studio.update.autoupdate);
    assert!(crate::ui::load_ui_prefs(directory.path()).autoupdate);
    assert!(
        studio.update.last_check.is_none(),
        "enabling re-arms the boot check"
    );
}

#[test]
fn update_result_from_another_channel_is_dropped() {
    use crate::update_check::UpdateChannel;
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.update.channel = UpdateChannel::Alpha;
    studio.update.check_pending = true;
    let _ = update(
        &mut studio,
        Message::UpdateCheckFinished {
            channel: UpdateChannel::Stable,
            result: Ok(Some(update_candidate("9.9.9"))),
        },
    );
    assert!(
        matches!(studio.update.state, UpdateState::Idle),
        "a result from the channel the user left must not surface"
    );
    assert!(!studio.update.check_pending);
}

#[test]
fn set_update_channel_persists_and_rearms_the_check() {
    use crate::update_check::UpdateChannel;
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert_eq!(studio.update.channel, UpdateChannel::Stable);

    studio.update.state = UpdateState::Available {
        candidate: update_candidate("1.0.0"),
    };
    studio.update.last_check = Some(std::time::Instant::now());
    let _ = update(&mut studio, Message::SetUpdateChannel(UpdateChannel::Alpha));
    assert_eq!(studio.update.channel, UpdateChannel::Alpha);
    assert_eq!(
        crate::ui::load_ui_prefs(directory.path()).update_channel,
        UpdateChannel::Alpha
    );
    assert!(
        studio.update.last_check.is_none(),
        "switching channel re-arms the boot check"
    );
    assert!(
        matches!(studio.update.state, UpdateState::Idle),
        "an offer from the old channel is hidden"
    );
    assert_eq!(
        studio.update.dismissed_version, None,
        "switching channels does not dismiss the version for the session"
    );

    // Selecting the current channel changes nothing (no save, no reset).
    studio.update.last_check = Some(std::time::Instant::now());
    let _ = update(&mut studio, Message::SetUpdateChannel(UpdateChannel::Alpha));
    assert!(studio.update.last_check.is_some());
}

#[test]
fn engine_update_offer_dismiss_and_reoffer_on_newer_build() {
    use crate::state::EngineUpdateState;
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let vm_name = studio.vm.name.clone();
    let old = engine_release_at(
        "win64-master-20261201T000000Z",
        Channel::Master,
        "2026-12-01T00:00:00Z",
    );
    let newer = engine_release_at(
        "win64-master-20261202T000000Z",
        Channel::Master,
        "2026-12-02T00:00:00Z",
    );
    record_engine(directory.path(), &vm_name, &old.engine_id, Channel::Master);

    let _ = update(
        &mut studio,
        Message::CatalogBootRefreshed(Ok(vec![old.clone(), newer.clone()])),
    );
    assert!(
        matches!(&studio.engine_update.state, EngineUpdateState::Available { candidate, current_id } if candidate.engine_id == newer.engine_id && current_id == &old.engine_id),
        "a newer mastered build is offered against the recorded engine"
    );
    assert!(studio.engine_update.banner_open);

    let _ = update(&mut studio, Message::DismissEngineUpdate);
    assert!(matches!(
        studio.engine_update.state,
        EngineUpdateState::Idle
    ));
    assert_eq!(
        studio.engine_update.dismissed_engine_id.as_deref(),
        Some(newer.engine_id.as_str())
    );

    // The same build stays suppressed after a fresh catalog...
    let _ = update(
        &mut studio,
        Message::CatalogBootRefreshed(Ok(vec![old.clone(), newer.clone()])),
    );
    assert!(matches!(
        studio.engine_update.state,
        EngineUpdateState::Idle
    ));

    // ...but a strictly newer build re-offers.
    let newest = engine_release_at(
        "win64-master-20261203T000000Z",
        Channel::Master,
        "2026-12-03T00:00:00Z",
    );
    let _ = update(
        &mut studio,
        Message::CatalogBootRefreshed(Ok(vec![old, newer.clone(), newest.clone()])),
    );
    assert!(
        matches!(&studio.engine_update.state, EngineUpdateState::Available { candidate, .. } if candidate.engine_id == newest.engine_id)
    );
}

#[test]
fn engine_update_subscription_persists_and_gates_offers() {
    use crate::state::EngineUpdateState;
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let vm_name = studio.vm.name.clone();
    let old = engine_release_at(
        "win64-master-20261201T000000Z",
        Channel::Master,
        "2026-12-01T00:00:00Z",
    );
    let dev_newer = engine_release_at(
        "win64-development-20261202T000000Z",
        Channel::Development,
        "2026-12-02T00:00:00Z",
    );
    record_engine(directory.path(), &vm_name, &old.engine_id, Channel::Master);
    assert_eq!(studio.engine_update.subscribed, vec![Channel::Master]);

    // Default Master-only subscription: a development build, however
    // new, is not offered (no master-fallback trap in reverse).
    let _ = update(
        &mut studio,
        Message::CatalogBootRefreshed(Ok(vec![old.clone(), dev_newer.clone()])),
    );
    assert!(matches!(
        studio.engine_update.state,
        EngineUpdateState::Idle
    ));

    let _ = update(
        &mut studio,
        Message::SetEngineUpdateChannel(Channel::Development, true),
    );
    assert!(matches!(
        &studio.engine_update.state,
        EngineUpdateState::Available { candidate, .. } if candidate.engine_id == dev_newer.engine_id
    ));
    let raw = std::fs::read_to_string(directory.path().join("ui_settings.toml"))
        .expect("ui_settings.toml");
    assert!(
        raw.contains("engine_update_channels = \"master,development\""),
        "{raw}"
    );
    assert_eq!(
        crate::ui::load_ui_prefs(directory.path()).engine_update_channels,
        vec![Channel::Master, Channel::Development]
    );

    // Another toggle must not clobber the subscription.
    let _ = update(&mut studio, Message::SetTheme(Mode::Light));
    let raw = std::fs::read_to_string(directory.path().join("ui_settings.toml"))
        .expect("ui_settings.toml");
    assert!(
        raw.contains("engine_update_channels = \"master,development\""),
        "{raw}"
    );

    // Unsubscribing everything hides the offer and persists empty.
    let _ = update(
        &mut studio,
        Message::SetEngineUpdateChannel(Channel::Development, false),
    );
    let _ = update(
        &mut studio,
        Message::SetEngineUpdateChannel(Channel::Master, false),
    );
    assert!(matches!(
        studio.engine_update.state,
        EngineUpdateState::Idle
    ));
    assert!(studio.engine_update.subscribed.is_empty());
    let raw = std::fs::read_to_string(directory.path().join("ui_settings.toml"))
        .expect("ui_settings.toml");
    assert!(raw.contains("engine_update_channels = \"\""), "{raw}");
}

#[test]
fn engine_update_applies_when_stopped_and_waits_when_running_or_suspended() {
    use crate::state::EngineUpdateState;
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let vm_name = studio.vm.name.clone();
    let old = engine_release_at(
        "win64-master-20261201T000000Z",
        Channel::Master,
        "2026-12-01T00:00:00Z",
    );
    let newer = engine_release_at(
        "win64-master-20261202T000000Z",
        Channel::Master,
        "2026-12-02T00:00:00Z",
    );
    record_engine(directory.path(), &vm_name, &old.engine_id, Channel::Master);
    record_engine(
        directory.path(),
        &vm_name,
        &newer.engine_id,
        Channel::Master,
    );
    // record_engine wrote engine.id for the newer bundle last; restore
    // the recorded (old) engine the catalog evaluation reads.
    let vm_dir = directory.path().join("vms").join(&vm_name);
    std::fs::write(vm_dir.join("engine.id"), format!("{}\n", old.engine_id)).expect("engine.id");

    let _ = update(
        &mut studio,
        Message::CatalogBootRefreshed(Ok(vec![old.clone(), newer.clone()])),
    );
    assert!(matches!(
        studio.engine_update.state,
        EngineUpdateState::Available { .. }
    ));

    // Running VM: applying is refused into ReadyToApply, engine.id
    // still records the old build.
    studio.vm.liveness_override = Some(true);
    let _ = update(&mut studio, Message::InstallEngineUpdate);
    assert!(matches!(
        studio.engine_update.state,
        EngineUpdateState::ReadyToApply { .. }
    ));
    assert_eq!(
        std::fs::read_to_string(vm_dir.join("engine.id"))
            .expect("engine.id")
            .trim(),
        old.engine_id
    );

    // Stopped VM: the same action applies and clears the offer.
    studio.vm.liveness_override = Some(false);
    let _ = update(&mut studio, Message::InstallEngineUpdate);
    assert!(matches!(
        studio.engine_update.state,
        EngineUpdateState::Idle
    ));
    assert_eq!(
        std::fs::read_to_string(vm_dir.join("engine.id"))
            .expect("engine.id")
            .trim(),
        newer.engine_id
    );
    assert!(
        studio.status.text.contains(&newer.engine_id),
        "{}",
        studio.status.text
    );

    // Suspended VM: a fresh offer (next build) parks in ReadyToApply.
    let newest = engine_release_at(
        "win64-master-20261203T000000Z",
        Channel::Master,
        "2026-12-03T00:00:00Z",
    );
    record_engine(
        directory.path(),
        &vm_name,
        &newest.engine_id,
        Channel::Master,
    );
    std::fs::write(vm_dir.join("engine.id"), format!("{}\n", newer.engine_id)).expect("engine.id");
    let _ = update(
        &mut studio,
        Message::CatalogBootRefreshed(Ok(vec![old, newer.clone(), newest.clone()])),
    );
    studio.suspend.info = Some(crate::test_support::suspended_info(&studio));
    let _ = update(&mut studio, Message::InstallEngineUpdate);
    assert!(matches!(
        studio.engine_update.state,
        EngineUpdateState::ReadyToApply { .. }
    ));
    assert_eq!(
        std::fs::read_to_string(vm_dir.join("engine.id"))
            .expect("engine.id")
            .trim(),
        newer.engine_id
    );
}

#[test]
fn engine_update_download_finish_applies_the_pending_candidate() {
    use crate::state::EngineUpdateState;
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let vm_name = studio.vm.name.clone();
    let old = engine_release_at(
        "win64-master-20261201T000000Z",
        Channel::Master,
        "2026-12-01T00:00:00Z",
    );
    let newer = engine_release_at(
        "win64-master-20261202T000000Z",
        Channel::Master,
        "2026-12-02T00:00:00Z",
    );
    record_engine(directory.path(), &vm_name, &old.engine_id, Channel::Master);
    let _ = update(
        &mut studio,
        Message::CatalogBootRefreshed(Ok(vec![old.clone(), newer.clone()])),
    );

    // The banner action starts the download; the task itself is not
    // executed here — simulate its unpack by writing the bundle.
    let _ = update(&mut studio, Message::InstallEngineUpdate);
    assert!(studio.engine_install.installing);
    assert_eq!(
        studio.engine_update.pending_apply.as_deref(),
        Some(newer.engine_id.as_str())
    );
    record_engine(
        directory.path(),
        &vm_name,
        &newer.engine_id,
        Channel::Master,
    );
    let vm_dir = directory.path().join("vms").join(&vm_name);
    std::fs::write(vm_dir.join("engine.id"), format!("{}\n", old.engine_id)).expect("engine.id");

    let _ = update(
        &mut studio,
        Message::EngineInstalled {
            engine_id: newer.engine_id.clone(),
            result: Ok(()),
        },
    );
    assert!(matches!(
        studio.engine_update.state,
        EngineUpdateState::Idle
    ));
    assert_eq!(
        std::fs::read_to_string(vm_dir.join("engine.id"))
            .expect("engine.id")
            .trim(),
        newer.engine_id
    );
}

#[test]
fn engine_update_failed_download_keeps_the_offer_without_pending_apply() {
    use crate::state::EngineUpdateState;
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let vm_name = studio.vm.name.clone();
    let old = engine_release_at(
        "win64-master-20261201T000000Z",
        Channel::Master,
        "2026-12-01T00:00:00Z",
    );
    let newer = engine_release_at(
        "win64-master-20261202T000000Z",
        Channel::Master,
        "2026-12-02T00:00:00Z",
    );
    record_engine(directory.path(), &vm_name, &old.engine_id, Channel::Master);
    let _ = update(
        &mut studio,
        Message::CatalogBootRefreshed(Ok(vec![old, newer.clone()])),
    );
    let _ = update(&mut studio, Message::InstallEngineUpdate);
    assert!(studio.engine_update.pending_apply.is_some());

    let _ = update(
        &mut studio,
        Message::EngineInstalled {
            engine_id: newer.engine_id.clone(),
            result: Err(crate::error::AppError::Task(String::from("network down"))),
        },
    );
    assert!(studio.engine_update.pending_apply.is_none());
    assert!(studio.engine_install.failed);
    assert!(matches!(
        &studio.engine_update.state,
        EngineUpdateState::Available { candidate, .. } if candidate.engine_id == newer.engine_id
    ));
}

/// Rewrites a recorded bundle's manifest with a minimum launcher version,
/// the way an archive whose index entry disagrees with its manifest would
/// arrive after unpacking.
fn set_bundle_min_launcher_version(root: &std::path::Path, engine_id: &str, minimum: Option<&str>) {
    let path = root.join("engines").join(engine_id).join("manifest.json");
    let mut manifest: reims_core::prelude::EngineManifest =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("manifest"))
            .expect("manifest json");
    manifest.min_launcher_version = minimum.map(ToOwned::to_owned);
    std::fs::write(
        &path,
        serde_json::to_string(&manifest).expect("manifest json"),
    )
    .expect("write manifest");
}

#[test]
fn engine_update_incompatible_newest_build_is_skipped_and_logged_once() {
    use crate::state::EngineUpdateState;
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let vm_name = studio.vm.name.clone();
    let old = engine_release_at(
        "win64-master-20261201T000000Z",
        Channel::Master,
        "2026-12-01T00:00:00Z",
    );
    let mut incompatible_newest = engine_release_at(
        "win64-master-20261202T000000Z",
        Channel::Master,
        "2026-12-02T00:00:00Z",
    );
    incompatible_newest.min_launcher_version = Some(String::from("99.0.0"));
    record_engine(directory.path(), &vm_name, &old.engine_id, Channel::Master);

    let _ = update(
        &mut studio,
        Message::CatalogBootRefreshed(Ok(vec![old.clone(), incompatible_newest.clone()])),
    );
    assert!(
        matches!(studio.engine_update.state, EngineUpdateState::Idle),
        "an incompatible newest build produces no offer"
    );
    assert!(studio.engine_update.state.candidate().is_none());
    let log = studio.logs.page(0, 256);
    assert_eq!(
        log.matches(&incompatible_newest.engine_id).count(),
        1,
        "the skipped build is logged once: {log}"
    );
    assert!(log.contains("skipped"), "{log}");

    // Evaluating the same catalog again does not repeat the log line.
    let _ = update(
        &mut studio,
        Message::CatalogBootRefreshed(Ok(vec![old, incompatible_newest.clone()])),
    );
    assert!(matches!(
        studio.engine_update.state,
        EngineUpdateState::Idle
    ));
    assert_eq!(
        studio
            .logs
            .page(0, 256)
            .matches(&incompatible_newest.engine_id)
            .count(),
        1,
        "already-logged skipped builds stay quiet"
    );
}

#[test]
fn engine_update_incompatible_newest_still_offers_next_compatible_build() {
    use crate::state::EngineUpdateState;
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let vm_name = studio.vm.name.clone();
    let old = engine_release_at(
        "win64-master-20261201T000000Z",
        Channel::Master,
        "2026-12-01T00:00:00Z",
    );
    let compatible_next = engine_release_at(
        "win64-master-20261202T000000Z",
        Channel::Master,
        "2026-12-02T00:00:00Z",
    );
    let mut incompatible_newest = engine_release_at(
        "win64-master-20261203T000000Z",
        Channel::Master,
        "2026-12-03T00:00:00Z",
    );
    incompatible_newest.min_launcher_version = Some(String::from("99.0.0"));
    record_engine(directory.path(), &vm_name, &old.engine_id, Channel::Master);

    let _ = update(
        &mut studio,
        Message::CatalogBootRefreshed(Ok(vec![
            old.clone(),
            compatible_next.clone(),
            incompatible_newest,
        ])),
    );
    assert!(
        matches!(&studio.engine_update.state, EngineUpdateState::Available { candidate, .. } if candidate.engine_id == compatible_next.engine_id),
        "the newest build this launcher can use is offered"
    );
}

#[test]
fn apply_engine_refuses_incompatible_release_and_manifest() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let vm_name = studio.vm.name.clone();
    studio.vm.liveness_override = Some(false);
    let old = engine_release_at(
        "win64-master-20261201T000000Z",
        Channel::Master,
        "2026-12-01T00:00:00Z",
    );
    record_engine(directory.path(), &vm_name, &old.engine_id, Channel::Master);
    let vm_dir = directory.path().join("vms").join(&vm_name);

    // The catalog entry itself is incompatible.
    let mut incompatible = engine_release_at(
        "win64-master-20261202T000000Z",
        Channel::Master,
        "2026-12-02T00:00:00Z",
    );
    incompatible.min_launcher_version = Some(String::from("99.0.0"));
    record_engine(
        directory.path(),
        &vm_name,
        &incompatible.engine_id,
        Channel::Master,
    );
    std::fs::write(vm_dir.join("engine.id"), format!("{}\n", old.engine_id))
        .expect("restore engine.id");
    studio.engines = vec![old.clone(), incompatible.clone()];
    studio.selected_engine = Some(1);
    let _ = update(&mut studio, Message::ApplyEngine);
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio.status.text.contains("incompatible"),
        "{}",
        studio.status.text
    );
    assert_eq!(
        std::fs::read_to_string(vm_dir.join("engine.id"))
            .expect("engine.id")
            .trim(),
        old.engine_id,
        "a refused apply leaves the recorded engine untouched"
    );

    // The catalog entry is compatible but the unpacked manifest is not.
    let manifest_incompatible = engine_release_at(
        "win64-master-20261203T000000Z",
        Channel::Master,
        "2026-12-03T00:00:00Z",
    );
    record_engine(
        directory.path(),
        &vm_name,
        &manifest_incompatible.engine_id,
        Channel::Master,
    );
    set_bundle_min_launcher_version(
        directory.path(),
        &manifest_incompatible.engine_id,
        Some("99.0.0"),
    );
    std::fs::write(vm_dir.join("engine.id"), format!("{}\n", old.engine_id))
        .expect("restore engine.id");
    studio.engines = vec![old.clone(), manifest_incompatible];
    studio.selected_engine = Some(1);
    let _ = update(&mut studio, Message::ApplyEngine);
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio.status.text.contains("incompatible"),
        "{}",
        studio.status.text
    );
    assert_eq!(
        std::fs::read_to_string(vm_dir.join("engine.id"))
            .expect("engine.id")
            .trim(),
        old.engine_id
    );
}

#[test]
fn post_unpack_mismatch_is_refused_and_cleaned_up() {
    // The post-unpack half of install_with_cancel, exercised directly: the
    // index entry is compatible, the manifest inside the archive is not.
    let directory = tempfile::tempdir().expect("temp dir");
    let studio = boot_with_root(directory.path());
    let vm_name = studio.vm.name.clone();
    let release = engine_release_at(
        "win64-master-20261202T000000Z",
        Channel::Master,
        "2026-12-02T00:00:00Z",
    );
    record_engine(
        directory.path(),
        &vm_name,
        &release.engine_id,
        Channel::Master,
    );
    set_bundle_min_launcher_version(directory.path(), &release.engine_id, Some("99.0.0"));
    let destination = reims_engine_mgr::engine_dir(directory.path(), &release.engine_id);
    assert!(destination.exists());
    let error =
        crate::catalog::verify_unpacked_install(&destination, &release, env!("CARGO_PKG_VERSION"))
            .expect_err("a manifest requiring launcher 99 must be refused after unpack");
    assert!(
        error.to_string().contains("requires launcher >= 99.0.0"),
        "{error}"
    );
    assert!(
        !destination.exists(),
        "the partial install is removed so it cannot be treated as installed"
    );
    assert!(!crate::catalog::engine_is_installed(
        directory.path(),
        &release
    ));
}

#[test]
fn set_language_switches_translator_and_persists_the_choice() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.locale.set_explicit(crate::i18n::Locale::ENGLISH);

    let _ = update(
        &mut studio,
        Message::SetLanguage(crate::i18n::Locale::RUSSIAN),
    );
    assert_eq!(studio.locale.active, crate::i18n::Locale::RUSSIAN);
    assert!(!studio.locale.follow_system);
    assert_eq!(
        crate::ui::load_ui_prefs(directory.path()).language,
        Some(crate::i18n::Locale::RUSSIAN)
    );
    // The confirmation itself is already in the new language.
    assert_eq!(studio.locale.tr("language-saved"), "Язык обновлён.");
    assert!(studio.status.resolve(&studio.locale.translator) == "Язык обновлён.");
    assert_eq!(studio.status.tone, Tone::Success);

    // Following the system again drops the stored choice and must
    // not clobber the theme toggle saved before it.
    let _ = update(&mut studio, Message::SetTheme(Mode::Light));
    let _ = update(&mut studio, Message::SetLanguageSystem);
    assert!(studio.locale.follow_system);
    assert_eq!(crate::ui::load_ui_prefs(directory.path()).language, None);
    assert_eq!(crate::ui::load_ui_prefs(directory.path()).mode, Mode::Light);
}

#[test]
fn set_hide_to_tray_persists_the_preference() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert!(studio.tray.hide, "absent preference defaults to on");

    // Turning hide-to-tray off must not clobber the autoupdate switch.
    let _ = update(&mut studio, Message::SetAutoUpdate(false));
    let _ = update(&mut studio, Message::SetHideToTray(false));
    assert!(!studio.tray.hide);
    let prefs = crate::ui::load_ui_prefs(directory.path());
    assert!(!prefs.tray_hide);
    assert!(!prefs.autoupdate, "autoupdate survives the tray toggle");
    let raw = std::fs::read_to_string(directory.path().join("ui_settings.toml"))
        .expect("ui_settings.toml");
    assert!(raw.contains("tray_hide = false"), "{raw}");
    assert!(!raw.contains("tray_minimize"), "{raw}");

    let _ = update(&mut studio, Message::SetHideToTray(true));
    assert!(studio.tray.hide);
    assert!(crate::ui::load_ui_prefs(directory.path()).tray_hide);
    assert!(
        !crate::ui::load_ui_prefs(directory.path()).autoupdate,
        "autoupdate still survives the second toggle"
    );
}

#[test]
fn set_autostart_vm_persists_the_preference() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert!(!studio.tray.autostart_vm, "autostart VM defaults off");

    let _ = update(&mut studio, Message::SetAutostartVm(true));
    assert!(studio.tray.autostart_vm);
    let raw = std::fs::read_to_string(directory.path().join("ui_settings.toml"))
        .expect("ui_settings.toml");
    assert!(raw.contains("autostart_vm = true"), "{raw}");

    let _ = update(&mut studio, Message::SetAutostartVm(false));
    assert!(!studio.tray.autostart_vm);
    assert!(!crate::ui::load_ui_prefs(directory.path()).autostart_vm);
}

#[test]
fn window_close_minimizes_to_tray_only_when_enabled() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert!(studio.tray.hide);
    // Tests never create a real tray, so `available` is false and the
    // close decision minimizes (the pre-hide behaviour) rather than
    // hiding or exiting.
    assert!(!studio.tray.available);

    let _ = update(
        &mut studio,
        Message::WindowCloseRequested(iced::window::Id::unique()),
    );
    let log = studio.logs.page(0, 256);
    assert!(
        log.contains("minimized to the system tray"),
        "close with the preference on minimizes instead of exiting: {log}"
    );

    studio.tray.hide = false;
    let before = studio.logs.page(0, 256);
    let _ = update(
        &mut studio,
        Message::WindowCloseRequested(iced::window::Id::unique()),
    );
    assert_eq!(
        studio.logs.page(0, 256),
        before,
        "close with the preference off exits without minimizing"
    );
}

/// The hide result message is the only place `hidden` sets: success
/// records the hidden window (and logs it), failure keeps it visible
/// and falls back to the minimized log line, never to exiting.
#[test]
fn window_hidden_applied_sets_hidden_only_on_success() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let id = iced::window::Id::unique();

    let _ = update(&mut studio, Message::WindowHiddenApplied(id, true));
    assert!(studio.tray.hidden);
    let log = studio.logs.page(0, 256);
    assert!(log.contains("hidden to the system tray"), "{log}");

    let _ = update(&mut studio, Message::WindowHiddenApplied(id, false));
    assert!(!studio.tray.hidden);
    let log = studio.logs.page(0, 256);
    assert!(log.contains("minimized to the system tray"), "{log}");
}

/// A failed autostart-entry write rolls the toggle back in memory and
/// on disk and reports the error instead of claiming success; a
/// successful apply confirms the requested state.
#[test]
fn autostart_finished_rolls_back_on_failure() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());

    let _ = update(
        &mut studio,
        Message::AutostartFinished {
            enabled: true,
            result: Err(String::from("no entry for you")),
        },
    );
    assert!(!studio.tray.autostart_app, "rolled back in memory");
    assert!(
        !crate::ui::load_ui_prefs(directory.path()).autostart_app,
        "rolled back on disk"
    );
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(studio.status.text.contains("no entry for you"));

    let _ = update(
        &mut studio,
        Message::AutostartFinished {
            enabled: true,
            result: Ok(()),
        },
    );
    assert!(studio.tray.autostart_app);
    assert_eq!(studio.status.tone, Tone::Success);
}

#[test]
fn boot_tick_triggers_one_update_check_after_the_delay() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    // Still inside the boot delay: no check yet.
    let _ = update(&mut studio, Message::Tick);
    assert!(!studio.update.check_pending);
    // Backdate boot past the delay: the next tick starts exactly one check.
    studio.booted_at = std::time::Instant::now()
        - (crate::update_check::BOOT_CHECK_DELAY + std::time::Duration::from_secs(1));
    let _ = update(&mut studio, Message::Tick);
    assert!(studio.update.check_pending);
    assert!(studio.update.last_check.is_some());
    // Further ticks do not stack a second check while one is pending.
    let first_stamp = studio.update.last_check;
    for _ in 0..8 {
        let _ = update(&mut studio, Message::Tick);
    }
    assert_eq!(studio.update.last_check, first_stamp);
}

#[test]
fn paste_failure_retains_its_claim_and_the_retry_reuses_it() {
    use crate::bridge::PasteSendResult;
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.bridge_port = String::from("18080");
    studio.bridge.paste_claim = Some((7, String::from("tok"), true));
    studio.bridge.paste_handled_seq = 7;
    studio.bridge.paste_sending = true;

    // A confirm failure after the chord went out: the handled
    // sequence resets so the next poll retries, but the exact
    // token/phase is retained for that retry.
    let _ = update(
        &mut studio,
        Message::GuestPasteSent(PasteSendResult::Failed {
            seq: 7,
            token: String::from("tok"),
            pressed: true,
            error: String::from("boom"),
        }),
    );
    assert!(!studio.bridge.paste_sending);
    assert_eq!(studio.bridge.paste_handled_seq, 0);
    assert_eq!(
        studio.bridge.paste_claim,
        Some((7, String::from("tok"), true)),
        "retry must re-present the same token and skip the press"
    );

    // The retry dispatch reuses the retained claim unchanged.
    let _ = update(&mut studio, Message::GuestPastePending(Ok(Some(7))));
    assert!(studio.bridge.paste_sending);
    assert_eq!(studio.bridge.paste_handled_seq, 7);
    assert_eq!(
        studio.bridge.paste_claim,
        Some((7, String::from("tok"), true))
    );

    // Confirmation clears the retained claim.
    let _ = update(
        &mut studio,
        Message::GuestPasteSent(PasteSendResult::Confirmed(7)),
    );
    assert!(!studio.bridge.paste_sending);
    assert_eq!(studio.bridge.paste_claim, None);
    assert_eq!(studio.bridge.paste_handled_seq, 7);

    // A stand-down also drops a stale retained claim for the seq.
    studio.bridge.paste_claim = Some((9, String::from("stale"), false));
    let _ = update(
        &mut studio,
        Message::GuestPasteSent(PasteSendResult::StoodDown(9)),
    );
    assert_eq!(studio.bridge.paste_claim, None);
}

#[test]
fn guest_active_window_read_updates_activity_and_logs_only_frontmost_changes() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let report = |front_pid: u64, app: &str| {
        format!(
            "{{\"front_pid\":{front_pid},\"disp\":[1920,1080],\"wins\":[{{\"pid\":{front_pid},\"app\":\"{app}\"}}]}}"
        )
    };

    studio.bridge.active_window_pending = true;
    let _ = update(
        &mut studio,
        Message::GuestActiveWindowRead(Ok(report(20, "Terminal"))),
    );
    assert!(!studio.bridge.active_window_pending);
    let activity = studio
        .bridge
        .guest_activity
        .as_ref()
        .expect("activity stored");
    assert_eq!(activity.frontmost_app.as_deref(), Some("Terminal"));
    assert_eq!(activity.window_count, Some(1));
    assert_eq!(activity.display_size, Some((1920, 1080)));
    let logged_once = studio.logs.page(0, 256).matches("Terminal").count();
    assert_eq!(logged_once, 1, "first frontmost report logs once");

    // Same frontmost again: state refreshes silently.
    let _ = update(
        &mut studio,
        Message::GuestActiveWindowRead(Ok(report(20, "Terminal"))),
    );
    assert_eq!(studio.logs.page(0, 256).matches("Terminal").count(), 1);

    // A malformed report keeps the previous activity.
    let _ = update(
        &mut studio,
        Message::GuestActiveWindowRead(Ok(String::from("{broken"))),
    );
    assert_eq!(
        studio
            .bridge
            .guest_activity
            .as_ref()
            .and_then(|a| a.frontmost_app.as_deref()),
        Some("Terminal")
    );

    // A new frontmost app logs again.
    let _ = update(
        &mut studio,
        Message::GuestActiveWindowRead(Ok(report(30, "Safari"))),
    );
    assert_eq!(
        studio
            .bridge
            .guest_activity
            .as_ref()
            .and_then(|a| a.frontmost_app.as_deref()),
        Some("Safari")
    );
    assert!(studio.logs.page(0, 256).contains("Safari"));
}

#[test]
fn guest_reports_prove_the_agent_active() {
    // A live guest report is liveness proof even before any
    // clipboard traffic: the network and active-window reads stamp
    // `agent_active` (the IME bridge and Guest Tools gates read it),
    // while empty/error/malformed reports do not.
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert!(!studio.bridge.agent_active);

    // Empty and failed network reads prove nothing.
    let _ = update(
        &mut studio,
        Message::GuestNetworkRead(Ok(String::from("  "))),
    );
    assert!(!studio.bridge.agent_active);
    assert_eq!(studio.bridge.network_report, None);
    let _ = update(
        &mut studio,
        Message::GuestNetworkRead(Err(String::from("down"))),
    );
    assert!(!studio.bridge.agent_active);

    // A malformed active-window report proves nothing either.
    let _ = update(
        &mut studio,
        Message::GuestActiveWindowRead(Ok(String::from("{broken"))),
    );
    assert!(!studio.bridge.agent_active);

    // A real network report: agent proven, report stored.
    let _ = update(
        &mut studio,
        Message::GuestNetworkRead(Ok(String::from("en0=10.0.2.15"))),
    );
    assert!(studio.bridge.agent_active);
    assert_eq!(
        studio.bridge.network_report.as_deref(),
        Some("en0=10.0.2.15")
    );

    // The active-window path alone proves it too (fresh studio).
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert!(!studio.bridge.agent_active);
    let _ = update(
        &mut studio,
        Message::GuestActiveWindowRead(Ok(String::from(
            "{\"front_pid\":20,\"disp\":[1920,1080],\"wins\":[{\"pid\":20,\"app\":\"Terminal\"}]}",
        ))),
    );
    assert!(studio.bridge.agent_active);
    assert!(studio.bridge.guest_activity.is_some());

    // Bridge exit still clears it (existing reset semantics kept).
    let exit = crate::state::BridgeExit {
        session: studio.bridge.session.clone(),
        result: Ok(()),
    };
    let _ = update(&mut studio, Message::BridgeExited(exit));
    assert!(!studio.bridge.agent_active);
}

#[test]
fn reinstall_guest_agent_without_a_valid_bridge_port_refuses_honestly() {
    // No valid bridge port = no bootstrap URL to copy: say so instead of
    // copying a dead command. (Prepare/copy success depends on the embed,
    // so those branches stay with the pure state/badge/Doctor tests.)
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    studio.form.bridge_port = String::from("not-a-port");
    let _ = update(&mut studio, Message::ReinstallGuestAgent);
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio.status.text.contains("Bridge port is invalid"),
        "{}",
        studio.status.text
    );
}
