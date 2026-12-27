use super::status::{failure_reason_key, status_name};
use super::*;

use crate::cli_cmd::stream::start_inline_outcome;
use crate::stream_engine::engine::EngineEffect;
use reims_core::prelude::{
    ModTarget, PowerConfig as CorePowerConfig, StreamView, VmConfig, load_toml,
};
use reims_stream::session_sm::{
    DegradeReason, FailureReason, LogTag, PauseReason, SessionPhase, SessionStatus, WakeReason,
};

fn status_for_effect_tests() -> StreamStatus {
    StreamStatus::stopped("vm1", StreamView::AppWindows)
}

#[test]
fn view_conversion_and_view_argument_parse_round_trip() {
    for view in [StreamView::AppWindows, StreamView::MacMode] {
        assert_eq!(core_view(engine_view(view)), view);
    }
    assert_eq!(parse_view_arg(&[]), Ok(None));
    assert_eq!(
        parse_view_arg(&[String::from("app_windows")]),
        Ok(Some(StreamView::AppWindows))
    );
    assert_eq!(
        parse_view_arg(&[String::from("mac_mode")]),
        Ok(Some(StreamView::MacMode))
    );
    let bad = parse_view_arg(&[String::from("window")]).expect_err("window is not a Stream view");
    assert!(bad.contains("app_windows or mac_mode"), "{bad}");
    let extra = parse_view_arg(&[String::from("app_windows"), String::from("mac_mode")])
        .expect_err("two views are refused");
    assert!(extra.contains("at most one"), "{extra}");
}

#[test]
fn initial_view_prefers_stream_view_and_falls_back_to_app_windows() {
    let mut config = VmConfig::new("vm1");
    assert_eq!(initial_view(&config), StreamView::AppWindows);
    config.default_view_mode = reims_core::prelude::DefaultViewMode::MacMode;
    assert_eq!(initial_view(&config), StreamView::MacMode);
    config.default_view_mode = reims_core::prelude::DefaultViewMode::AppWindows;
    assert_eq!(initial_view(&config), StreamView::AppWindows);
    config.default_view_mode = reims_core::prelude::DefaultViewMode::Window;
    assert_eq!(initial_view(&config), StreamView::AppWindows);
}

#[test]
fn power_mapping_uses_effective_seconds_and_disables_hibernate() {
    let config = VmConfig::new("vm1");
    let power = power_from_config(&config);
    assert!(power.idle_pause);
    assert_eq!(power.idle_pause_delay_ms, 300_000);
    assert_eq!(power.hibernate_after_ms, None);
    assert!(power.wake_on_input);

    let mut custom = VmConfig::new("vm1");
    custom.power = Some(CorePowerConfig {
        idle_pause: false,
        idle_pause_delay_secs: 120,
        hibernate_after_secs: Some(1800),
        wake_on_input: false,
    });
    let power = power_from_config(&custom);
    assert!(!power.idle_pause);
    assert_eq!(power.idle_pause_delay_ms, 120_000);
    assert_eq!(
        power.hibernate_after_ms, None,
        "Phase 1 never enables hibernation"
    );
    assert!(!power.wake_on_input);
}

#[test]
fn keymap_mapping_copies_modifier_rows_and_keeps_smart_mode() {
    let mut config = VmConfig::new("vm1");
    config.keymap = reims_core::prelude::KeymapConfig::macos();
    let keymap = keymap_from_config(&config);
    assert_eq!(keymap.base, ModifierMap::macos());
    assert_eq!(keymap.smart.mode, SmartModifierMode::Smart);
    assert!(!keymap.smart.terminal_bundles.is_empty());

    config.keymap.ctrl = ModTarget::None;
    config.keymap.alt = ModTarget::Ctrl;
    let keymap = keymap_from_config(&config);
    assert_eq!(keymap.base.ctrl, ModifierTarget::None);
    assert_eq!(keymap.base.alt, ModifierTarget::Ctrl);
    assert_eq!(keymap.base.super_key, ModifierTarget::Meta);
    assert_eq!(keymap.base.shift, ModifierTarget::Shift);
}

#[test]
fn host_geometry_converts_work_area_to_logical_pixels() {
    let monitor = MonitorInfo {
        name: String::from("primary"),
        width: 3840,
        height: 2160,
        scale_percent: 150,
        primary: true,
        x: 0,
        y: 0,
        work_width: 3840,
        work_height: 2080,
    };
    let geometry = host_geometry_from_monitor(&monitor);
    assert!((geometry.host_scale - 1.5).abs() < f32::EPSILON);
    assert_eq!(geometry.work_area.x, 0);
    assert_eq!(geometry.work_area.y, 0);
    assert_eq!(geometry.work_area.w, 2560);
    assert_eq!(geometry.work_area.h, 1387);
    assert!(!geometry.compositor_managed);

    let no_work_area = MonitorInfo {
        work_width: 0,
        work_height: 0,
        scale_percent: 100,
        ..monitor.clone()
    };
    let geometry = host_geometry_from_monitor(&no_work_area);
    assert_eq!(geometry.work_area.w, 3840);
    assert_eq!(geometry.work_area.h, 2160);

    let offset = MonitorInfo {
        name: String::from("secondary"),
        width: 1920,
        height: 1080,
        scale_percent: 200,
        primary: false,
        x: 3840,
        y: -1080,
        work_width: 1920,
        work_height: 1040,
    };
    let geometry = host_geometry_from_monitor(&offset);
    assert_eq!(geometry.work_area.x, 1920);
    assert_eq!(geometry.work_area.y, -540);
    assert_eq!(geometry.work_area.w, 960);
    assert_eq!(geometry.work_area.h, 520);
}

#[test]
fn start_decision_requires_capability_without_silent_fallback() {
    let directory = tempfile::tempdir().expect("temp dir");
    let error = ensure_stream_supported(directory.path(), "missing-engine")
        .expect_err("missing engine cannot run Stream");
    assert_eq!(error, STREAM_NO_CAPABILITY);
    assert!(error.starts_with("stream-error-no-capability:"));
    // A manifest without the window-stream capability is refused even when
    // the engine folder exists.
    let engine = directory.path().join("engines").join("no-stream");
    std::fs::create_dir_all(&engine).expect("engine dir");
    std::fs::write(engine.join("manifest.json"), br#"{"capabilities":[]}"#).expect("manifest");
    assert_eq!(
        ensure_stream_supported(directory.path(), "no-stream"),
        Err(String::from(STREAM_NO_CAPABILITY))
    );
}

#[test]
fn effect_mapping_tracks_phase_rfb_dimensions_and_notices() {
    let mut status = status_for_effect_tests();
    let outcomes = apply_effect(
        &mut status,
        &EngineEffect::PhaseChanged {
            phase: SessionPhase::Starting,
            status: SessionStatus::Connecting,
        },
    );
    assert_eq!(status.phase, SessionPhase::Starting);
    assert_eq!(status.status, SessionStatus::Connecting);
    assert!(matches!(outcomes.as_slice(), [EffectOutcome::Log(line)] if line.contains("starting")));

    apply_effect(
        &mut status,
        &EngineEffect::RfbReady {
            width: 1920,
            height: 1080,
        },
    );
    assert_eq!((status.width, status.height), (1920, 1080));

    let outcomes = apply_effect(
        &mut status,
        &EngineEffect::Notice {
            key: "stream-notice-no-aqua-session",
        },
    );
    assert_eq!(
        status.notice.as_deref(),
        Some("stream-notice-no-aqua-session")
    );
    assert_eq!(outcomes, vec![EffectOutcome::WaitingLogin]);

    let outcomes = apply_effect(
        &mut status,
        &EngineEffect::Notice {
            key: "stream-notice-aqua-session-ready",
        },
    );
    assert!(
        matches!(outcomes.as_slice(), [EffectOutcome::Log(line)] if line.contains("Aqua session detected"))
    );

    apply_effect(
        &mut status,
        &EngineEffect::PhaseChanged {
            phase: SessionPhase::Degraded {
                reason: DegradeReason::RfbDisconnected,
            },
            status: SessionStatus::Reconnecting,
        },
    );
    assert_eq!(status.status, SessionStatus::Reconnecting);
    let outcomes = apply_effect(
        &mut status,
        &EngineEffect::RfbDisconnected {
            message: Some(String::from("reset")),
        },
    );
    assert!(matches!(outcomes.as_slice(), [EffectOutcome::Log(line)] if line.contains("reset")));

    apply_effect(
        &mut status,
        &EngineEffect::PhaseChanged {
            phase: SessionPhase::Paused {
                reason: PauseReason::User,
            },
            status: SessionStatus::Paused,
        },
    );
    assert_eq!(status.status, SessionStatus::Paused);
    let outcomes = apply_effect(
        &mut status,
        &EngineEffect::PauseRequested {
            reason: PauseReason::Idle,
        },
    );
    assert!(matches!(outcomes.as_slice(), [EffectOutcome::Log(line)] if line.contains("idle")));
}

#[test]
fn effect_mapping_records_terminal_errors_and_stop_and_text() {
    let mut status = status_for_effect_tests();
    let outcomes = apply_effect(
        &mut status,
        &EngineEffect::VncPasswordFailed {
            message: String::from("rejected"),
        },
    );
    assert_eq!(status.error.as_deref(), Some("stream-error-qmp: rejected"));
    assert_eq!(
        outcomes,
        vec![EffectOutcome::Failed(String::from(
            "stream-error-qmp: rejected"
        ))]
    );

    let mut auth = status_for_effect_tests();
    let outcomes = apply_effect(
        &mut auth,
        &EngineEffect::RfbAuthFailed {
            message: String::from("denied"),
        },
    );
    assert!(
        auth.error
            .as_deref()
            .is_some_and(|e| e.contains("stream-error-vnc-auth: denied"))
    );
    assert!(matches!(outcomes.as_slice(), [EffectOutcome::Failed(_)]));

    let mut protocol = status_for_effect_tests();
    apply_effect(
        &mut protocol,
        &EngineEffect::RfbProtocolFailed {
            message: String::from("bad banner"),
        },
    );
    assert!(
        protocol
            .error
            .as_deref()
            .is_some_and(|e| e.contains("stream-error-vnc-protocol"))
    );

    let mut failed = status_for_effect_tests();
    let outcomes = apply_effect(
        &mut failed,
        &EngineEffect::Failed {
            reason: FailureReason::Timeout,
        },
    );
    assert_eq!(failed.status, SessionStatus::Failed);
    assert!(
        failed
            .error
            .as_deref()
            .is_some_and(|e| e.contains("stream-error-timeout"))
    );
    assert!(matches!(outcomes.as_slice(), [EffectOutcome::Failed(_)]));

    let mut stopped = status_for_effect_tests();
    assert_eq!(
        apply_effect(&mut stopped, &EngineEffect::StopEngineRequested),
        vec![EffectOutcome::StopVm]
    );

    let mut text = status_for_effect_tests();
    assert_eq!(
        apply_effect(
            &mut text,
            &EngineEffect::TypeText {
                text: String::from("héllo")
            }
        ),
        vec![EffectOutcome::PostText(String::from("héllo"))]
    );
    assert!(
        apply_effect(
            &mut text,
            &EngineEffect::TypeText {
                text: String::new()
            }
        )
        .is_empty()
    );
    let oversized = "x".repeat(MAX_TYPE_TEXT_BYTES + 1);
    let outcomes = apply_effect(&mut text, &EngineEffect::TypeText { text: oversized });
    assert!(
        matches!(outcomes.as_slice(), [EffectOutcome::Log(line)] if line.contains("dropped type text"))
    );
}

#[test]
fn effect_mapping_covers_logs_bell_clipboard_and_faults() {
    let mut status = status_for_effect_tests();
    let mut outcomes = Vec::new();
    outcomes.extend(apply_effect(&mut status, &EngineEffect::RfbConnected));
    outcomes.extend(apply_effect(
        &mut status,
        &EngineEffect::RfbDisconnected { message: None },
    ));
    outcomes.extend(apply_effect(
        &mut status,
        &EngineEffect::VncPasswordInstalled,
    ));
    outcomes.extend(apply_effect(&mut status, &EngineEffect::ResyncComplete));
    outcomes.extend(apply_effect(&mut status, &EngineEffect::Log(LogTag::Live)));
    outcomes.extend(apply_effect(
        &mut status,
        &EngineEffect::Fault(reims_platform::present::PresentFault::LostDevice),
    ));
    outcomes.extend(apply_effect(
        &mut status,
        &EngineEffect::DragOutFinished {
            request_id: 7,
            outcome: reims_platform::present::DragOutStatus::Dropped,
        },
    ));
    outcomes.extend(apply_effect(
        &mut status,
        &EngineEffect::ClosedByUser { surface: 3 },
    ));
    outcomes.extend(apply_effect(
        &mut status,
        &EngineEffect::GeometryChangedByUser { surface: 4 },
    ));
    outcomes.extend(apply_effect(
        &mut status,
        &EngineEffect::RaiseWindow {
            surface: 5,
            pid: 502,
            window_id: 42,
        },
    ));
    outcomes.extend(apply_effect(&mut status, &EngineEffect::Bell));
    outcomes.extend(apply_effect(
        &mut status,
        &EngineEffect::CutText {
            text: String::from("secret clipboard text"),
        },
    ));
    outcomes.extend(apply_effect(
        &mut status,
        &EngineEffect::Error {
            message: String::from("non fatal"),
        },
    ));
    outcomes.extend(apply_effect(
        &mut status,
        &EngineEffect::Notice {
            key: "stream-notice-windows-stale",
        },
    ));
    assert_eq!(outcomes.len(), 14);
    assert!(
        outcomes
            .iter()
            .all(|outcome| matches!(outcome, EffectOutcome::Log(_)))
    );
    assert!(outcomes.iter().any(|outcome| match outcome {
        EffectOutcome::Log(line) => line.contains("activated guest window 42 (pid 502)"),
        _ => false,
    }));
    assert!(
        !outcomes.iter().any(|outcome| match outcome {
            EffectOutcome::Log(line) => line.contains("secret clipboard text"),
            _ => false,
        }),
        "clipboard text must never reach the log"
    );
}

#[test]
fn phase_and_status_names_are_stable_machine_labels() {
    assert_eq!(phase_name(SessionPhase::Stopped), "stopped");
    assert_eq!(phase_name(SessionPhase::Live), "live");
    assert_eq!(
        phase_name(SessionPhase::Degraded {
            reason: DegradeReason::NoAquaSession
        }),
        "degraded:no_aqua_session"
    );
    assert_eq!(
        phase_name(SessionPhase::Paused {
            reason: PauseReason::Idle
        }),
        "paused:idle"
    );
    assert_eq!(
        phase_name(SessionPhase::Failed {
            reason: FailureReason::RfbAuth
        }),
        "failed:rfb_auth"
    );
    assert_eq!(
        status_name(SessionStatus::WaitingForLogin),
        "waiting_for_login"
    );
    assert_eq!(status_name(SessionStatus::Connected), "connected");
    assert_eq!(
        failure_reason_key(FailureReason::RfbAuth),
        "stream-error-vnc-auth"
    );
    assert_eq!(
        failure_reason_key(FailureReason::ResumeProfileMismatch),
        "view-resume-profile-mismatch"
    );
    let _ = WakeReason::Tray;
}

#[test]
fn status_json_and_human_report_phase_status_view_and_error() {
    let mut status = StreamStatus::stopped("vm1", StreamView::MacMode);
    assert_eq!(status.to_json()["view"], "mac_mode");
    assert_eq!(status.to_json()["active"], false);
    assert!(status.human().contains("stopped (view mac_mode)"));

    status.active = true;
    status.running = true;
    status.phase = SessionPhase::Live;
    status.status = SessionStatus::Connected;
    status.width = 1920;
    status.height = 1080;
    status.fps = 30;
    status.window_count = 2;
    status.windows_stale = true;
    status.error = Some(String::from("boom"));
    let json = status.to_json();
    assert_eq!(json["phase"], "live");
    assert_eq!(json["status"], "connected");
    assert_eq!(json["width"], 1920);
    assert_eq!(json["height"], 1080);
    assert_eq!(json["windows"], 2);
    assert_eq!(json["windows_stale"], true);
    assert_eq!(json["error"], "boom");
    let human = status.human();
    assert!(human.contains("phase live"), "{human}");
    assert!(human.contains("view mac_mode"), "{human}");
    assert!(human.contains("rfb 1920x1080"), "{human}");
    assert!(human.contains("error: boom"), "{human}");

    let running = StreamStatus {
        active: false,
        running: true,
        ..StreamStatus::stopped("vm2", StreamView::AppWindows)
    };
    assert!(
        running
            .human()
            .contains("running without an active Stream session")
    );
}

#[test]
fn shutdown_for_cleans_runtime_is_idempotent_and_keeps_app_state() {
    let (directory, mut studio) = crate::test_support::test_studio();
    let name = "vm-stream";
    let runtime = StreamRuntime::prepare(&studio.portable_root, name, StreamView::AppWindows)
        .expect("prepare runtime");
    runtime
        .publish_endpoint(&runtime.endpoint())
        .expect("publish endpoint");
    std::fs::write(runtime.runtime_dir.join("apps.json"), b"{\"apps\":[]}").expect("apps registry");
    let icons = runtime.runtime_dir.join("app-icons");
    std::fs::create_dir_all(&icons).expect("icons dir");
    std::fs::write(icons.join("a.ico"), b"ico").expect("icon");

    shutdown_for(&mut studio, name);
    assert!(!runtime.endpoint_path.exists());
    assert!(!runtime.password_path.exists());
    assert!(!runtime.runtime_dir.join("session.view").exists());
    assert!(!runtime.socket_path.exists());
    assert!(runtime.runtime_dir.join("apps.json").exists());
    assert!(icons.join("a.ico").exists());
    // Idempotent on a second call.
    shutdown_for(&mut studio, name);
    drop(directory);
}

#[test]
fn shutdown_cleans_the_active_vm_runtime_files() {
    let (_directory, mut studio) = crate::test_support::test_studio();
    let runtime = StreamRuntime::prepare(
        &studio.portable_root,
        &studio.vm.name,
        StreamView::AppWindows,
    )
    .expect("prepare runtime");
    runtime
        .publish_endpoint(&runtime.endpoint())
        .expect("publish endpoint");
    shutdown(&mut studio);
    assert!(!runtime.endpoint_path.exists());
    assert!(!runtime.password_path.exists());
    assert!(!runtime.runtime_dir.join("session.view").exists());
}

#[test]
fn status_falls_back_to_disk_view_and_remembers_the_last_status() {
    let (_directory, mut studio) = crate::test_support::test_studio();
    let name = "vm-view";
    let mut config = VmConfig::new(name);
    config.default_view_mode = reims_core::prelude::DefaultViewMode::MacMode;
    let vm_dir = studio.portable_root.join("vms").join(name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &config).expect("vm.toml");
    let status = status_for(&studio, name);
    assert_eq!(status.view, StreamView::MacMode);
    assert!(!status.active);
    assert!(!status.running);
    assert_eq!(status.phase, SessionPhase::Stopped);

    let mut last = StreamStatus::stopped(name, StreamView::MacMode);
    last.status = SessionStatus::Failed;
    last.error = Some(String::from("last error"));
    studio.stream.last = Some(last);
    let status = status_for(&studio, name);
    assert_eq!(status.status, SessionStatus::Failed);
    assert_eq!(status.error.as_deref(), Some("last error"));
}

#[test]
fn disk_status_reports_stopped_vm_and_view_from_session_view_file() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let name = "vm-disk";
    let runtime = StreamRuntime::prepare(root, name, StreamView::MacMode).expect("prepare");
    runtime
        .publish_endpoint(&runtime.endpoint())
        .expect("publish");
    let status = disk_status(root, name);
    assert!(!status.active);
    assert!(!status.running);
    assert_eq!(status.view, StreamView::MacMode);
    assert_eq!(status.phase, SessionPhase::Stopped);
    let config_status = disk_status(root, "no-such-vm");
    assert_eq!(config_status.view, StreamView::AppWindows);
}

#[test]
fn on_task_done_only_logs_success_for_stops_and_always_logs_failures() {
    let (_directory, mut studio) = crate::test_support::test_studio();
    let before = studio.logs.len();
    on_task_done(&mut studio, "type text", "vm1", Ok(()));
    assert_eq!(studio.logs.len(), before, "successful typing is not logged");
    on_task_done(&mut studio, "stop stream VM", "vm1", Ok(()));
    assert_eq!(studio.logs.len(), before + 1);
    on_task_done(&mut studio, "type text", "vm1", Err(String::from("down")));
    assert_eq!(studio.logs.len(), before + 2);
    let last = studio
        .logs
        .page(studio.logs.len().saturating_sub(1), studio.logs.len());
    assert!(last.contains("type text failed: down"), "{last}");
}

#[test]
fn tick_without_a_session_is_a_no_op() {
    let (_directory, mut studio) = crate::test_support::test_studio();
    let _task = tick(&mut studio);
    assert!(!studio.stream.is_active());
}

#[test]
fn cli_stream_parsing_and_local_dispatch() {
    let args = ["stream", "start", "app_windows", "--vm", "demo", "--json"]
        .iter()
        .map(|word| (*word).to_owned())
        .collect::<Vec<_>>();
    let (_, path, rest, flags) = crate::cli_cmd::parse_cli(&args);
    assert_eq!(path, vec![String::from("stream"), String::from("start")]);
    assert_eq!(rest, vec![String::from("app_windows")]);
    assert_eq!(flags.vm.as_deref(), Some("demo"));
    assert!(flags.json);

    let args = ["stream", "view", "mac_mode"]
        .iter()
        .map(|word| (*word).to_owned())
        .collect::<Vec<_>>();
    let (_, path, rest, _) = crate::cli_cmd::parse_cli(&args);
    assert_eq!(path, vec![String::from("stream"), String::from("view")]);
    assert_eq!(rest, vec![String::from("mac_mode")]);

    assert!(crate::cli_cmd::HELP.contains("stream start"));
    assert!(crate::cli_cmd::HELP.contains("stream status"));
    assert!(crate::cli_cmd::HELP.contains("stream pause"));

    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let flags = crate::cli_cmd::Flags::default();
    let status = crate::cli_cmd::dispatch(
        root,
        &[String::from("stream"), String::from("status")],
        &[],
        &flags,
    );
    assert_eq!(status.code, 0, "{}", status.human);
    assert_eq!(status.data["vm"], reims_engine_mgr::DEFAULT_VM);
    assert_eq!(status.data["active"], false);
    assert_eq!(status.data["phase"], "stopped");

    let start = crate::cli_cmd::dispatch(
        root,
        &[String::from("stream"), String::from("start")],
        &[],
        &flags,
    );
    assert_eq!(start.code, 1);
    assert!(
        start.human.contains("needs the running launcher instance"),
        "{}",
        start.human
    );

    let view = crate::cli_cmd::dispatch(
        root,
        &[String::from("stream"), String::from("view")],
        &[String::from("mac_mode")],
        &flags,
    );
    assert_eq!(view.code, 1);
    assert!(view.human.contains("needs the running launcher instance"));

    let pause = crate::cli_cmd::dispatch(
        root,
        &[String::from("stream"), String::from("pause")],
        &[],
        &flags,
    );
    assert_eq!(pause.code, 1);
    let unknown = crate::cli_cmd::dispatch(
        root,
        &[String::from("stream"), String::from("bogus")],
        &[],
        &flags,
    );
    assert_eq!(unknown.code, 2);
    assert!(
        unknown.human.contains("unknown command: stream bogus"),
        "{}",
        unknown.human
    );
}

#[test]
fn start_inline_refuses_suspended_vm_and_returns_none_when_stopped() {
    let (_directory, mut studio) = crate::test_support::test_studio();
    let vm = studio.vm.name.clone();
    assert!(start_inline_outcome(&mut studio, &vm, &[]).is_none());

    let ctl_dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &vm);
    std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
    std::fs::write(ctl_dir.join("suspend.vmstate"), b"state").expect("state");
    std::fs::write(ctl_dir.join("suspend.json"), b"{}").expect("meta");
    let outcome =
        start_inline_outcome(&mut studio, &vm, &[]).expect("suspended VM is refused inline");
    assert_eq!(outcome.code, 1);
    assert_eq!(outcome.data["suspended"], true);
    assert!(outcome.human.contains("suspended"), "{}", outcome.human);

    let usage = start_inline_outcome(&mut studio, &vm, &[String::from("bogus")])
        .expect("bad view is a usage error");
    assert_eq!(usage.code, 2);
}

#[test]
fn view_pause_and_resume_require_an_active_session() {
    let (_directory, mut studio) = crate::test_support::test_studio();
    let vm = studio.vm.name.clone();
    let error = set_view(&mut studio, &vm, StreamView::MacMode).expect_err("no session");
    assert!(error.contains("no active Stream session"), "{error}");
    let error = pause(&mut studio, &vm).expect_err("no session");
    assert!(error.contains("no active Stream session"), "{error}");
    let error = resume(&mut studio, &vm).expect_err("no session");
    assert!(error.contains("no active Stream session"), "{error}");
    let control = crate::cli_cmd::stream::stream_control_outcome("view", false);
    assert_eq!(control.code, 1);
    assert!(
        control
            .human
            .contains("needs the running launcher instance")
    );
}

#[test]
fn attach_session_refuses_when_runtime_endpoint_is_missing() {
    // A VM without prepared Stream runtime files cannot attach an engine;
    // the refusal names the missing endpoint (or the bridge that failed to
    // start first) and never spawns an engine.
    let (_directory, mut studio) = crate::test_support::test_studio();
    let vm = studio.vm.name.clone();
    let config = VmConfig::new(&vm);
    let error = attach_session(&mut studio, &vm, &config, StreamView::AppWindows)
        .expect_err("missing runtime endpoint is refused");
    assert!(
        error.contains("Stream endpoint") || error.contains("guest bridge"),
        "{error}"
    );
    assert!(!studio.stream.is_active());
}

fn pipe_request(cmd: &[&str], args: &[&str], json: bool) -> crate::pipe_proto::Request {
    let args = args.iter().map(|word| (*word).to_owned()).collect();
    crate::pipe_proto::Request::new(cmd, args, json, false)
}

fn send_pipe(
    studio: &mut crate::Studio,
    request: crate::pipe_proto::Request,
) -> (
    iced::Task<crate::Message>,
    std::sync::mpsc::Receiver<crate::pipe_proto::Response>,
) {
    let (reply, reply_rx) = std::sync::mpsc::channel();
    let task = crate::update(
        studio,
        crate::Message::PipeCommand(crate::pipe_bridge::PipeRequest { request, reply }),
    );
    (task, reply_rx)
}

#[test]
fn pipe_stream_status_and_control_commands_answer_inline() {
    let (_directory, mut studio) = crate::test_support::test_studio();
    let (task, reply) = send_pipe(&mut studio, pipe_request(&["stream", "status"], &[], true));
    assert_eq!(task.units(), 0, "status is answered inline");
    let response = reply.recv().expect("status reply");
    assert!(response.ok, "{response:?}");
    assert_eq!(response.data.expect("data")["active"], false);

    let (task, reply) = send_pipe(
        &mut studio,
        pipe_request(&["stream", "view"], &["mac_mode"], true),
    );
    assert_eq!(task.units(), 0);
    let response = reply.recv().expect("view reply");
    assert!(!response.ok);
    assert!(
        response
            .error
            .as_deref()
            .is_some_and(|error| error.contains("no active Stream session")),
        "{response:?}"
    );

    let (task, reply) = send_pipe(&mut studio, pipe_request(&["stream", "pause"], &[], true));
    assert_eq!(task.units(), 0);
    let response = reply.recv().expect("pause reply");
    assert!(!response.ok);
    assert_eq!(studio.pipe.op_inflight, 0);

    let (task, reply) = send_pipe(&mut studio, pipe_request(&["stream", "bogus"], &[], false));
    assert_eq!(task.units(), 0);
    let response = reply.recv().expect("unknown stream reply");
    assert!(!response.ok);
    assert_eq!(response.code, Some(2));
}

#[test]
fn pipe_stream_start_refuses_suspended_vm_inline_and_schedules_worker_when_stopped() {
    let (_directory, mut studio) = crate::test_support::test_studio();
    let vm = studio.vm.name.clone();
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &vm);
    std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
    std::fs::write(ctl_dir.join("suspend.vmstate"), b"state").expect("state");
    std::fs::write(ctl_dir.join("suspend.json"), b"{}").expect("meta");
    let (task, reply) = send_pipe(
        &mut studio,
        pipe_request(&["stream", "start"], &["app_windows"], true),
    );
    assert_eq!(task.units(), 0, "suspended VM refusal is inline");
    let response = reply.recv().expect("start reply");
    assert!(!response.ok);
    assert_eq!(response.data.expect("data")["suspended"], true);
    assert_eq!(studio.pipe.op_inflight, 0);

    std::fs::remove_file(ctl_dir.join("suspend.vmstate")).expect("remove state");
    std::fs::remove_file(ctl_dir.join("suspend.json")).expect("remove meta");
    let (task, reply) = send_pipe(&mut studio, pipe_request(&["stream", "start"], &[], true));
    assert!(task.units() > 0, "a stopped VM starts on the shared worker");
    assert!(
        reply.try_recv().is_err(),
        "the worker answers asynchronously"
    );
    assert_eq!(studio.pipe.op_inflight, 1, "the lifecycle hold is taken");
}

#[test]
fn vm_config_round_trip_keeps_stream_preferences_for_decision_helpers() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut config = VmConfig::new("vm1");
    config.default_view_mode = reims_core::prelude::DefaultViewMode::AppWindows;
    let path = directory.path().join("vm.toml");
    crate::fsutil::write_toml(&path, &config).expect("write");
    let loaded: VmConfig = load_toml(&path).expect("read");
    assert_eq!(initial_view(&loaded), StreamView::AppWindows);
    assert_eq!(
        loaded.default_view_mode.display_profile(),
        reims_core::prelude::DisplayProfile::Stream
    );
}
