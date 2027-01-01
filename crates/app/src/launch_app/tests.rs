use std::time::{Duration, Instant};

use reims_core::prelude::{StreamView, VmConfig};
use reims_stream::session_sm::{DegradeReason, FailureReason, SessionPhase, SessionStatus};

use super::flow::{DEDUP_WINDOW, FLOW_TIMEOUT, LaunchTarget, parse_target};
use super::*;

fn live_facts() -> LaunchFacts {
    LaunchFacts {
        vm_exists: true,
        capability: true,
        vm_running: true,
        stream_attached: true,
        suspended: false,
        phase: SessionPhase::Live,
        status: SessionStatus::Connected,
        view: StreamView::AppWindows,
        error: None,
    }
}

fn stopped_facts() -> LaunchFacts {
    LaunchFacts {
        vm_exists: true,
        capability: true,
        vm_running: false,
        stream_attached: false,
        suspended: false,
        phase: SessionPhase::Stopped,
        status: SessionStatus::Stopped,
        view: StreamView::AppWindows,
        error: None,
    }
}

fn intent(target: &str) -> LaunchIntent {
    LaunchIntent {
        vm: Some(String::from("vm")),
        target: String::from(target),
    }
}

fn start_event(target: &str, facts: LaunchFacts, now: Instant) -> LaunchEvent {
    LaunchEvent::Request {
        intent: intent(target),
        facts,
        now,
    }
}

fn submitted(target: &str, result: LaunchSinkResult, now: Instant) -> LaunchEvent {
    LaunchEvent::Submitted {
        vm: String::from("vm"),
        target: String::from(target),
        result,
        now,
    }
}

fn status(facts: LaunchFacts, now: Instant) -> LaunchEvent {
    LaunchEvent::Status {
        vm: String::from("vm"),
        facts,
        now,
    }
}

#[test]
fn stopped_vm_starts_in_stream_waits_for_live_and_submits() {
    let mut state = LaunchAppState::default();
    let t0 = Instant::now();
    assert_eq!(
        state.step(start_event("com.apple.Safari", stopped_facts(), t0)),
        vec![LaunchEffect::StartStreamVm {
            vm: String::from("vm")
        }]
    );
    assert!(state.is_active());
    assert_eq!(state.active_vm(), Some("vm"));

    // The same target is ignored while its flow is active; a distinct one
    // waits in the bounded queue.
    assert!(
        state
            .step(start_event("com.apple.Safari", stopped_facts(), t0))
            .is_empty()
    );
    assert!(
        state
            .step(start_event("com.apple.Notes", stopped_facts(), t0))
            .is_empty()
    );

    let t1 = t0 + Duration::from_secs(2);
    assert!(
        state
            .step(LaunchEvent::VmStarted {
                vm: String::from("vm"),
                result: Ok(()),
                now: t1,
            })
            .is_empty()
    );
    let connecting = LaunchFacts {
        phase: SessionPhase::Connecting { attempt: 0 },
        status: SessionStatus::Connecting,
        ..live_facts()
    };
    assert!(state.step(status(connecting, t1)).is_empty());

    let t2 = t1 + Duration::from_secs(5);
    assert_eq!(
        state.step(status(live_facts(), t2)),
        vec![LaunchEffect::Submit {
            vm: String::from("vm"),
            target: String::from("com.apple.Safari"),
        }]
    );
    assert!(
        state
            .step(status(live_facts(), t2 + Duration::from_secs(1)))
            .is_empty(),
        "a submitting flow never submits twice"
    );

    let effects = state.step(submitted(
        "com.apple.Safari",
        LaunchSinkResult::Accepted,
        t2,
    ));
    assert_eq!(
        effects,
        vec![
            LaunchEffect::Finished(LaunchOutcome::Submitted {
                vm: String::from("vm"),
                target: String::from("com.apple.Safari"),
            }),
            LaunchEffect::Pump(RequestKind::Open(intent("com.apple.Notes"))),
        ]
    );
    assert!(!state.has_attention(), "success needs no notification");
    assert!(!state.is_active(), "the queue drained into Pump");

    // Dedup window: the same target inside 3 s reuses the submit.
    let duplicate = state.step(start_event(
        "com.apple.Safari",
        live_facts(),
        t2 + Duration::from_secs(1),
    ));
    assert_eq!(
        duplicate,
        vec![LaunchEffect::Finished(LaunchOutcome::Duplicate {
            vm: String::from("vm"),
            target: String::from("com.apple.Safari"),
        })]
    );
    assert!(!state.is_active(), "no orphan pending state after dedup");

    // Outside the window the request runs again.
    assert_eq!(
        state.step(start_event(
            "com.apple.Safari",
            live_facts(),
            t2 + DEDUP_WINDOW,
        )),
        vec![LaunchEffect::Submit {
            vm: String::from("vm"),
            target: String::from("com.apple.Safari"),
        }]
    );
}

#[test]
fn running_stream_mac_mode_switches_to_app_windows_then_submits() {
    let mut state = LaunchAppState::default();
    let t0 = Instant::now();
    let mac_mode = LaunchFacts {
        view: StreamView::MacMode,
        ..live_facts()
    };
    assert_eq!(
        state.step(start_event("com.apple.Safari", mac_mode, t0)),
        vec![LaunchEffect::SwitchView {
            vm: String::from("vm")
        }]
    );
    assert!(
        state
            .step(LaunchEvent::ViewSwitched {
                vm: String::from("vm"),
                result: Ok(()),
                now: t0,
            })
            .is_empty()
    );
    assert_eq!(
        state.step(status(live_facts(), t0)),
        vec![LaunchEffect::Submit {
            vm: String::from("vm"),
            target: String::from("com.apple.Safari"),
        }]
    );
    assert!(matches!(
        state
            .step(submitted(
                "com.apple.Safari",
                LaunchSinkResult::Accepted,
                t0
            ))
            .as_slice(),
        [LaunchEffect::Finished(LaunchOutcome::Submitted { .. })]
    ));
    assert!(!state.has_attention());
}

#[test]
fn running_stream_app_windows_submits_without_a_view_switch() {
    let mut state = LaunchAppState::default();
    let t0 = Instant::now();
    assert_eq!(
        state.step(start_event("com.apple.Safari", live_facts(), t0)),
        vec![LaunchEffect::Submit {
            vm: String::from("vm"),
            target: String::from("com.apple.Safari"),
        }]
    );
}

#[test]
fn paused_stream_wakes_once_then_submits_when_live() {
    let mut state = LaunchAppState::default();
    let t0 = Instant::now();
    let paused = LaunchFacts {
        phase: SessionPhase::Paused {
            reason: reims_stream::session_sm::PauseReason::User,
        },
        status: SessionStatus::Paused,
        ..live_facts()
    };
    assert_eq!(
        state.step(start_event("com.apple.Safari", paused.clone(), t0)),
        vec![LaunchEffect::ResumeSession {
            vm: String::from("vm")
        }]
    );
    assert!(
        state.step(status(paused, t0)).is_empty(),
        "a second paused tick must not send a second wake"
    );
    assert!(
        state
            .step(LaunchEvent::WakeFinished {
                vm: String::from("vm"),
                result: Ok(()),
                now: t0,
            })
            .is_empty()
    );
    let waking = LaunchFacts {
        phase: SessionPhase::Waking,
        status: SessionStatus::Waking,
        ..live_facts()
    };
    assert!(state.step(status(waking, t0)).is_empty());
    assert_eq!(
        state.step(status(live_facts(), t0)),
        vec![LaunchEffect::Submit {
            vm: String::from("vm"),
            target: String::from("com.apple.Safari"),
        }]
    );
}

#[test]
fn running_window_profile_asks_for_stream_without_a_restart() {
    let mut state = LaunchAppState::default();
    let t0 = Instant::now();
    let window = LaunchFacts {
        stream_attached: false,
        ..live_facts()
    };
    assert_eq!(
        state.step(start_event("com.apple.Safari", window, t0)),
        vec![LaunchEffect::Finished(LaunchOutcome::NeedsStreamProfile {
            vm: String::from("vm"),
        })]
    );
    assert!(state.has_attention());
    assert!(!state.is_active());
    assert!(
        state.last_submit.is_none(),
        "a profile mismatch is not a submitted launch"
    );
}

#[test]
fn missing_capability_wins_over_every_other_precondition() {
    let t0 = Instant::now();
    for base in [stopped_facts(), live_facts()] {
        let mut state = LaunchAppState::default();
        let facts = LaunchFacts {
            capability: false,
            ..base
        };
        assert_eq!(
            state.step(start_event("com.apple.Safari", facts, t0)),
            vec![LaunchEffect::Finished(LaunchOutcome::Failed(
                LaunchFailure::NoCapability
            ))]
        );
        assert!(state.has_attention());
    }
    // The worker's capability refusal maps to the same outcome.
    let mut state = LaunchAppState::default();
    let _ = state.step(start_event("com.apple.Safari", stopped_facts(), t0));
    let effects = state.step(LaunchEvent::VmStarted {
        vm: String::from("vm"),
        result: Err(String::from(
            "stream-error-no-capability: the installed engine cannot run the Stream display profile",
        )),
        now: t0,
    });
    assert_eq!(
        effects,
        vec![LaunchEffect::Finished(LaunchOutcome::Failed(
            LaunchFailure::NoCapability
        ))]
    );
}

#[test]
fn waiting_for_login_finishes_with_login_required() {
    for (phase, status_value) in [
        (
            SessionPhase::Degraded {
                reason: DegradeReason::NoAquaSession,
            },
            SessionStatus::WaitingForLogin,
        ),
        (
            SessionPhase::Failed {
                reason: FailureReason::NoAquaSession,
            },
            SessionStatus::Failed,
        ),
    ] {
        let mut state = LaunchAppState::default();
        let t0 = Instant::now();
        let _ = state.step(start_event("com.apple.Safari", stopped_facts(), t0));
        let _ = state.step(LaunchEvent::VmStarted {
            vm: String::from("vm"),
            result: Ok(()),
            now: t0,
        });
        let login = LaunchFacts {
            phase,
            status: status_value,
            ..live_facts()
        };
        assert_eq!(
            state.step(status(login, t0)),
            vec![LaunchEffect::Finished(LaunchOutcome::LoginRequired {
                vm: String::from("vm"),
            })]
        );
        assert!(state.has_attention());
        assert!(!state.is_active());
    }
}

#[test]
fn timeout_bounds_both_the_vm_start_and_the_live_wait() {
    let t0 = Instant::now();
    // Still starting the VM.
    let mut state = LaunchAppState::default();
    let _ = state.step(start_event("com.apple.Safari", stopped_facts(), t0));
    assert_eq!(
        state.step(status(live_facts(), t0 + FLOW_TIMEOUT)),
        vec![LaunchEffect::Finished(LaunchOutcome::Failed(
            LaunchFailure::Timeout {
                vm: String::from("vm"),
            }
        ))]
    );
    assert!(!state.is_active());
    // A late worker completion after the timeout is ignored.
    assert!(
        state
            .step(LaunchEvent::VmStarted {
                vm: String::from("vm"),
                result: Ok(()),
                now: t0 + FLOW_TIMEOUT + Duration::from_secs(1),
            })
            .is_empty()
    );

    // Attached, waiting for live.
    let mut state = LaunchAppState::default();
    let _ = state.step(start_event("com.apple.Safari", stopped_facts(), t0));
    let _ = state.step(LaunchEvent::VmStarted {
        vm: String::from("vm"),
        result: Ok(()),
        now: t0,
    });
    let connecting = LaunchFacts {
        phase: SessionPhase::Connecting { attempt: 1 },
        status: SessionStatus::Connecting,
        ..live_facts()
    };
    assert!(
        state
            .step(status(connecting.clone(), t0 + Duration::from_secs(30)))
            .is_empty()
    );
    assert_eq!(
        state.step(status(
            connecting,
            t0 + FLOW_TIMEOUT + Duration::from_secs(1)
        )),
        vec![LaunchEffect::Finished(LaunchOutcome::Failed(
            LaunchFailure::Timeout {
                vm: String::from("vm"),
            }
        ))]
    );
}

#[test]
fn bad_vm_hibernation_and_start_failures_are_reported() {
    let t0 = Instant::now();
    let mut state = LaunchAppState::default();
    assert_eq!(
        state.step(start_event(
            "com.apple.Safari",
            LaunchFacts {
                vm_exists: false,
                ..stopped_facts()
            },
            t0,
        )),
        vec![LaunchEffect::Finished(LaunchOutcome::Failed(
            LaunchFailure::UnknownVm {
                vm: String::from("vm"),
            }
        ))]
    );

    let mut state = LaunchAppState::default();
    assert_eq!(
        state.step(start_event(
            "com.apple.Safari",
            LaunchFacts {
                suspended: true,
                ..stopped_facts()
            },
            t0,
        )),
        vec![LaunchEffect::Finished(LaunchOutcome::Failed(
            LaunchFailure::Hibernated {
                vm: String::from("vm"),
            }
        ))]
    );

    let mut state = LaunchAppState::default();
    let _ = state.step(start_event("com.apple.Safari", stopped_facts(), t0));
    assert_eq!(
        state.step(LaunchEvent::VmStarted {
            vm: String::from("vm"),
            result: Err(String::from("qemu exploded")),
            now: t0,
        }),
        vec![LaunchEffect::Finished(LaunchOutcome::Failed(
            LaunchFailure::VmStart {
                vm: String::from("vm"),
                error: String::from("qemu exploded"),
            }
        ))]
    );
    assert!(state.has_attention());
}

#[test]
fn stream_view_switch_and_failure_outcomes_are_terminal() {
    let t0 = Instant::now();
    let mut state = LaunchAppState::default();
    let mac_mode = LaunchFacts {
        view: StreamView::MacMode,
        ..live_facts()
    };
    let _ = state.step(start_event("com.apple.Safari", mac_mode, t0));
    assert_eq!(
        state.step(LaunchEvent::ViewSwitched {
            vm: String::from("vm"),
            result: Err(String::from("the Stream engine is not running")),
            now: t0,
        }),
        vec![LaunchEffect::Finished(LaunchOutcome::Failed(
            LaunchFailure::ViewSwitch(String::from("the Stream engine is not running"))
        ))]
    );

    let mut state = LaunchAppState::default();
    let _ = state.step(start_event("com.apple.Safari", stopped_facts(), t0));
    let _ = state.step(LaunchEvent::VmStarted {
        vm: String::from("vm"),
        result: Ok(()),
        now: t0,
    });
    let failed = LaunchFacts {
        phase: SessionPhase::Failed {
            reason: FailureReason::VncConnect,
        },
        status: SessionStatus::Failed,
        error: Some(String::from("stream-error-vnc-connect: refused")),
        ..live_facts()
    };
    assert_eq!(
        state.step(status(failed, t0)),
        vec![LaunchEffect::Finished(LaunchOutcome::Failed(
            LaunchFailure::Stream(String::from("stream-error-vnc-connect: refused"))
        ))]
    );

    let mut state = LaunchAppState::default();
    let _ = state.step(start_event("com.apple.Safari", stopped_facts(), t0));
    let _ = state.step(LaunchEvent::VmStarted {
        vm: String::from("vm"),
        result: Ok(()),
        now: t0,
    });
    let stopped = LaunchFacts {
        vm_running: false,
        stream_attached: false,
        phase: SessionPhase::Stopped,
        status: SessionStatus::Stopped,
        ..live_facts()
    };
    assert!(matches!(
        state.step(status(stopped, t0)).as_slice(),
        [LaunchEffect::Finished(LaunchOutcome::Failed(
            LaunchFailure::Stream(_)
        ))]
    ));
}

#[test]
fn sink_results_map_to_outcomes() {
    let t0 = Instant::now();
    let mut state = LaunchAppState::default();
    let _ = state.step(start_event("com.apple.Safari", live_facts(), t0));
    assert_eq!(
        state.step(submitted(
            "com.apple.Safari",
            LaunchSinkResult::NotWired,
            t0
        )),
        vec![LaunchEffect::Finished(LaunchOutcome::NotWired {
            vm: String::from("vm"),
            target: String::from("com.apple.Safari"),
        })]
    );
    assert!(!state.has_attention(), "not-wired is informational");

    let t1 = t0 + DEDUP_WINDOW;
    let mut state = LaunchAppState::default();
    let _ = state.step(start_event("com.apple.Safari", live_facts(), t1));
    assert_eq!(
        state.step(submitted(
            "com.apple.Safari",
            LaunchSinkResult::Failed(String::from("job queue full")),
            t1,
        )),
        vec![LaunchEffect::Finished(LaunchOutcome::Failed(
            LaunchFailure::App {
                target: String::from("com.apple.Safari"),
                detail: String::from("job queue full"),
            }
        ))]
    );
    assert!(state.has_attention());
}

#[test]
fn queued_requests_are_bounded_and_duplicates_ignored() {
    let mut state = LaunchAppState::default();
    let t0 = Instant::now();
    let _ = state.step(start_event("com.apple.Safari", stopped_facts(), t0));
    for target in [
        "com.apple.Notes",
        "com.apple.Mail",
        "com.apple.Maps",
        "com.apple.Music",
    ] {
        assert!(
            state
                .step(start_event(target, stopped_facts(), t0))
                .is_empty()
        );
    }
    assert!(
        state
            .step(start_event("com.apple.Mail", stopped_facts(), t0))
            .is_empty(),
        "a queued duplicate is ignored"
    );
    assert_eq!(
        state.step(start_event("com.apple.Pages", stopped_facts(), t0)),
        vec![LaunchEffect::Finished(LaunchOutcome::Failed(
            LaunchFailure::Busy
        ))]
    );
    assert_eq!(state.queue.len(), 4);
}

#[test]
fn targets_accept_bundle_ids_and_absolute_app_paths() {
    for target in ["com.apple.Safari", "com.example.app-1_v2", "a.b"] {
        assert!(
            matches!(parse_target(target), Ok(LaunchTarget::BundleId(_))),
            "{target} must parse as a bundle id"
        );
    }
    for target in [
        "/Applications/Safari.app",
        "/Applications/My App.app",
        "C:\\Applications\\Safari.app",
    ] {
        let parsed = parse_target(target);
        assert!(
            matches!(parsed, Ok(LaunchTarget::AppPath(_))),
            "{target} must parse as an app path: {parsed:?}"
        );
    }
    for target in [
        "",
        "Safari.app",
        "../Applications/Safari.app",
        "/Applications/Safari.dmg",
        "/Applications/.app",
        "com.apple.Safari\n",
        "bundle with space",
        &format!("com.{}", "a".repeat(140)),
        &format!("/Applications/{}.app", "a".repeat(1100)),
    ] {
        assert!(parse_target(target).is_err(), "{target:?} must be rejected");
    }
    assert_eq!(
        validate_intent("com.apple.Safari", Some("../escape")),
        Err(String::from(
            "--vm requires a VM folder name (a safe single path component)"
        ))
    );
    assert_eq!(
        validate_intent("com.apple.Safari", Some("macos-tahoe")),
        Ok(LaunchIntent {
            vm: Some(String::from("macos-tahoe")),
            target: String::from("com.apple.Safari"),
        })
    );
}

/// End-to-end client path: the request built from a launch intent reaches a
/// served endpoint as a v4 `launch_app` request and its reply comes back.
#[test]
fn send_to_existing_round_trips_over_the_pipe() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().to_path_buf();
    let (requests, mut inbox) = tokio::sync::mpsc::channel::<crate::pipe_bridge::PipeRequest>(4);
    assert!(
        crate::pipe_server::serve(root.clone(), requests),
        "bind pipe"
    );
    let intent = LaunchIntent {
        vm: Some(String::from("macos-tahoe")),
        target: String::from("com.apple.Safari"),
    };
    let client = {
        let root = root.clone();
        let intent = intent.clone();
        std::thread::spawn(move || send_to_existing(&root, &intent))
    };
    let pipe_request = inbox.blocking_recv().expect("request arrives");
    assert_eq!(pipe_request.request.v, crate::pipe_proto::PROTOCOL_VERSION);
    assert_eq!(pipe_request.request.cmd, vec![String::from("launch_app")]);
    assert_eq!(pipe_request.request.vm.as_deref(), Some("macos-tahoe"));
    assert_eq!(
        pipe_request.request.target.as_deref(),
        Some("com.apple.Safari")
    );
    let _ = pipe_request.reply.send(crate::pipe_proto::Response {
        v: pipe_request.request.v,
        id: pipe_request.request.id,
        ok: true,
        data: Some(serde_json::json!({ "accepted": true })),
        error: None,
        code: None,
        human: Some(String::from("Opening com.apple.Safari in VM macos-tahoe")),
    });
    let attempt = client.join().expect("client thread");
    assert!(
        matches!(attempt, PipeAttempt::Answered(response) if response.ok),
        "the served reply reaches the client"
    );
}

#[test]
fn launch_hook_enqueues_on_the_vm_service_and_reports_refusals() {
    let (_root, mut studio) = crate::test_support::test_studio();
    // No bridge session for this VM: the hook refuses immediately instead
    // of pretending the launch was queued.
    assert!(matches!(
        request_app_open(&mut studio, "missing-vm", "com.apple.Safari"),
        LaunchSinkResult::Failed(detail) if detail.contains("not connected")
    ));
    let service = reims_guest_bridge::AppsJobService::new();
    let vm = studio.vm.name.clone();
    let (stop, _stopped) = tokio::sync::oneshot::channel();
    let session = studio.bridge.fresh_session(&vm);
    studio.bridge.vms.insert(
        vm.clone(),
        crate::state::VmBridgeSession {
            session,
            stop: std::sync::Arc::new(std::sync::Mutex::new(Some(stop))),
            healthy: true,
            health_failures: 0,
            health_pending: false,
            served_port: Some(8080),
            served_token: Some(String::from("token")),
            install_secret: None,
            guest_tools_handle: None,
            clipboard_policy_handle: None,
            dns_policy_handle: None,
            windows_feed: None,
            menubar_feed: None,
            apps_jobs: Some(service.clone()),
            drag_in: None,
        },
    );
    assert_eq!(
        request_app_open(&mut studio, &vm, "com.apple.Safari"),
        LaunchSinkResult::Accepted
    );
    let job = service
        .poll_ready(reims_guest_bridge::AppsChannel::User)
        .expect("launch job queued");
    assert_eq!(job.op, reims_guest_bridge::AppOp::Launch);
    assert_eq!(job.args, serde_json::json!({"bundle": "com.apple.Safari"}));
    assert_eq!(studio.apps.deferred_waits.len(), 1);
    assert!(matches!(
        request_app_open(&mut studio, &vm, "not a valid target"),
        LaunchSinkResult::Failed(detail) if detail.starts_with("InvalidTarget")
    ));
}

#[test]
fn asynchronous_launch_failures_raise_the_tray_attention_notice() {
    let (_root, mut studio) = crate::test_support::test_studio();
    report_app_open_failure(&mut studio, "com.apple.Safari", "NotFound", "not found");
    assert!(
        studio
            .status
            .resolve(&studio.locale.translator)
            .contains("com.apple.Safari")
    );
    assert!(studio.launch_app.has_attention());
    report_app_open_failure(&mut studio, "com.apple.Safari", "Failed", "boom");
    assert!(
        studio
            .status
            .resolve(&studio.locale.translator)
            .contains("boom")
    );
}

/// A VM folder with a readable config and no installed engine: the launch
/// request validates and answers with the capability failure notice.
fn studio_with_vm(root: &std::path::Path) -> Studio {
    let mut studio = crate::test_support::boot_with_root(root);
    let name = studio.vm.name.clone();
    let dir = root.join("vms").join(&name);
    std::fs::create_dir_all(&dir).expect("vm dir");
    crate::fsutil::write_toml(&dir.join("vm.toml"), &VmConfig::new(name)).expect("vm.toml");
    studio.vm_config = Some(VmConfig::new(studio.vm.name.clone()));
    studio
}

#[test]
fn reducer_reports_missing_vm_and_bad_target() {
    let (_root, mut studio) = crate::test_support::test_studio();
    let _ = crate::update(
        &mut studio,
        Message::LaunchApp(LaunchIntent {
            vm: Some(String::from("ghost")),
            target: String::from("com.apple.Safari"),
        }),
    );
    assert_eq!(studio.status.tone, Tone::Error);
    assert_eq!(
        studio.status.resolve(&studio.locale.translator),
        "No virtual machine named ghost was found."
    );
    assert!(studio.launch_app.has_attention());
    assert!(!studio.launch_app.is_active());

    let _ = crate::update(
        &mut studio,
        Message::LaunchApp(LaunchIntent {
            vm: None,
            target: String::from("Safari.app"),
        }),
    );
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(
        studio
            .status
            .resolve(&studio.locale.translator)
            .starts_with("Not a valid app bundle ID or .app path:"),
        "{}",
        studio.status.resolve(&studio.locale.translator)
    );
    assert!(studio.launch_app.has_attention());
}

#[test]
fn reducer_reports_no_capability_with_a_localized_notice_and_log() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = studio_with_vm(directory.path());
    let _ = crate::update(
        &mut studio,
        Message::LaunchApp(LaunchIntent {
            vm: None,
            target: String::from("com.apple.Safari"),
        }),
    );
    assert_eq!(studio.status.tone, Tone::Error);
    assert_eq!(
        studio.status.resolve(&studio.locale.translator),
        "This engine cannot run the Stream display profile (window-stream capability missing)."
    );
    assert!(studio.launch_app.has_attention());
    assert!(!studio.launch_app.is_active(), "no orphan pending flow");
    let log = studio.logs.page(0, studio.logs.len());
    assert!(
        log.contains("App windows need a newer engine:"),
        "the notification is logged for the tray fallback: {log}"
    );
}

#[test]
fn opening_the_window_clears_the_attention_badge_and_tooltip() {
    let (_root, mut studio) = crate::test_support::test_studio();
    let base_key = crate::tray::tray_render_key(&studio);
    let base_tooltip = crate::tray::tray_tooltip(&studio, crate::tray::vm_tray_status(&studio));
    let _ = crate::update(
        &mut studio,
        Message::LaunchApp(LaunchIntent {
            vm: Some(String::from("ghost")),
            target: String::from("com.apple.Safari"),
        }),
    );
    assert!(studio.launch_app.has_attention());
    assert_ne!(crate::tray::tray_render_key(&studio), base_key);
    assert_eq!(
        crate::tray::tray_tooltip(&studio, crate::tray::vm_tray_status(&studio)),
        format!("{base_tooltip} — Action needed")
    );
    let _task = crate::tray::tray_open_task(&mut studio);
    assert!(!studio.launch_app.has_attention());
    assert_eq!(crate::tray::tray_render_key(&studio), base_key);
    assert_eq!(
        crate::tray::tray_tooltip(&studio, crate::tray::vm_tray_status(&studio)),
        base_tooltip
    );
}
