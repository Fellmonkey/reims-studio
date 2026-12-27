//! Pure state-machine tests for the install-app flow and its shared
//! readiness rules.

use std::time::{Duration, Instant};

use reims_core::prelude::StreamView;
use reims_stream::session_sm::{SessionPhase, SessionStatus};

use super::flow::DEDUP_WINDOW;
use super::*;

fn facts(running: bool) -> LaunchFacts {
    LaunchFacts {
        vm_exists: true,
        capability: true,
        vm_running: running,
        stream_attached: running,
        suspended: false,
        phase: if running {
            SessionPhase::Live
        } else {
            SessionPhase::Stopped
        },
        status: if running {
            SessionStatus::Connected
        } else {
            SessionStatus::Stopped
        },
        view: StreamView::AppWindows,
        error: None,
    }
}

fn install_intent(path: &str) -> InstallIntent {
    InstallIntent {
        vm: Some(String::from("vm")),
        path: String::from(path),
    }
}

fn install_request(path: &str, running: bool, now: Instant) -> LaunchEvent {
    LaunchEvent::InstallRequest {
        intent: install_intent(path),
        facts: facts(running),
        now,
    }
}

fn install_submitted(path: &str, result: LaunchSinkResult, now: Instant) -> LaunchEvent {
    LaunchEvent::InstallSubmitted {
        vm: String::from("vm"),
        path: String::from(path),
        result,
        now,
    }
}

#[test]
fn install_flow_starts_vm_waits_for_live_and_submits_install() {
    let mut state = LaunchAppState::default();
    let t0 = Instant::now();
    let path = "/Users/u/Downloads/Foo.dmg";
    assert_eq!(
        state.step(install_request(path, false, t0)),
        vec![LaunchEffect::StartStreamVm {
            vm: String::from("vm")
        }]
    );
    assert!(
        state.step(install_request(path, false, t0)).is_empty(),
        "the same install is ignored while its flow is active"
    );
    assert!(
        state
            .step(LaunchEvent::VmStarted {
                vm: String::from("vm"),
                result: Ok(()),
                now: t0 + Duration::from_secs(1),
            })
            .is_empty()
    );
    assert_eq!(
        state.step(LaunchEvent::Status {
            vm: String::from("vm"),
            facts: facts(true),
            now: t0 + Duration::from_secs(2),
        }),
        vec![LaunchEffect::SubmitInstall {
            vm: String::from("vm"),
            path: String::from(path),
        }]
    );
    assert_eq!(
        state.step(install_submitted(path, LaunchSinkResult::Accepted, t0)),
        vec![LaunchEffect::Finished(LaunchOutcome::InstallSubmitted {
            vm: String::from("vm"),
            path: String::from(path),
        })]
    );
    assert!(
        !state.has_attention(),
        "accepted install needs no attention"
    );
    assert!(!state.is_active());

    let duplicate = state.step(install_request(path, true, t0 + Duration::from_secs(1)));
    assert_eq!(
        duplicate,
        vec![LaunchEffect::Finished(LaunchOutcome::Duplicate {
            vm: String::from("vm"),
            target: String::from(path),
        })]
    );
    assert_eq!(
        state.step(install_request(
            path,
            true,
            t0 + Duration::from_secs(2) + DEDUP_WINDOW
        )),
        vec![LaunchEffect::SubmitInstall {
            vm: String::from("vm"),
            path: String::from(path),
        }]
    );
}

#[test]
fn install_flow_shares_preconditions_and_maps_sink_failures() {
    let t0 = Instant::now();
    let path = "/tmp/Foo.pkg";
    let cases = [
        (
            LaunchFacts {
                vm_exists: false,
                ..facts(false)
            },
            LaunchFailure::UnknownVm {
                vm: String::from("vm"),
            },
        ),
        (
            LaunchFacts {
                capability: false,
                ..facts(true)
            },
            LaunchFailure::NoCapability,
        ),
        (
            LaunchFacts {
                suspended: true,
                ..facts(false)
            },
            LaunchFailure::Hibernated {
                vm: String::from("vm"),
            },
        ),
    ];
    for (case_facts, expected) in cases {
        let mut state = LaunchAppState::default();
        assert_eq!(
            state.step(LaunchEvent::InstallRequest {
                intent: install_intent(path),
                facts: case_facts,
                now: t0,
            }),
            vec![LaunchEffect::Finished(LaunchOutcome::Failed(expected))]
        );
        assert!(state.has_attention());
    }
    let mut window_state = LaunchAppState::default();
    let window = LaunchFacts {
        stream_attached: false,
        ..facts(true)
    };
    assert_eq!(
        window_state.step(LaunchEvent::InstallRequest {
            intent: install_intent(path),
            facts: window,
            now: t0,
        }),
        vec![LaunchEffect::Finished(LaunchOutcome::NeedsStreamProfile {
            vm: String::from("vm"),
        })]
    );
    let mut failed = LaunchAppState::default();
    let _ = failed.step(install_request(path, true, t0));
    assert_eq!(
        failed.step(install_submitted(
            path,
            LaunchSinkResult::Failed(String::from("Busy")),
            t0
        )),
        vec![LaunchEffect::Finished(LaunchOutcome::Failed(
            LaunchFailure::Install {
                path: String::from(path),
                detail: String::from("Busy"),
            }
        ))]
    );
    assert!(failed.has_attention());
}

#[test]
fn install_targets_validate_absolute_paths_and_vm_names() {
    let absolute = std::env::temp_dir()
        .join("Foo.dmg")
        .to_string_lossy()
        .into_owned();
    assert!(validate_install_target(&absolute));
    if cfg!(windows) {
        assert!(validate_install_target(r"C:\Users\u\Foo.pkg"));
        assert!(!validate_install_target("/tmp/Foo.dmg"));
    } else {
        assert!(validate_install_target("/tmp/Foo.pkg"));
    }
    for invalid in ["", "Foo.dmg", "relative/Foo.dmg"] {
        assert!(!validate_install_target(invalid), "{invalid:?}");
    }
    assert!(!validate_install_target("/tmp/bad\n.dmg"));
    assert_eq!(
        validate_install_intent(&absolute, Some("macos-tahoe")),
        Ok(InstallIntent {
            vm: Some(String::from("macos-tahoe")),
            path: absolute.clone(),
        })
    );
    assert!(validate_install_intent(&absolute, Some("../escape")).is_err());
    assert!(validate_install_intent("Foo.dmg", None).is_err());
}

/// End-to-end client path: an install intent reaches a served endpoint as a
/// v4 `install_app` request carrying the absolute path and VM.
#[test]
fn send_install_to_existing_round_trips_over_the_pipe() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().to_path_buf();
    let (requests, mut inbox) = tokio::sync::mpsc::channel::<crate::pipe_bridge::PipeRequest>(4);
    assert!(
        crate::pipe_server::serve(root.clone(), requests),
        "bind pipe"
    );
    let intent = InstallIntent {
        vm: Some(String::from("macos-tahoe")),
        path: root.join("Foo.dmg").to_string_lossy().into_owned(),
    };
    let client = {
        let root = root.clone();
        let intent = intent.clone();
        std::thread::spawn(move || send_install_to_existing(&root, &intent))
    };
    let pipe_request = inbox.blocking_recv().expect("request arrives");
    assert_eq!(pipe_request.request.cmd, vec![String::from("install_app")]);
    assert_eq!(pipe_request.request.vm.as_deref(), Some("macos-tahoe"));
    assert_eq!(pipe_request.request.args, vec![intent.path.clone()]);
    let _ = pipe_request.reply.send(crate::pipe_proto::Response {
        v: pipe_request.request.v,
        id: pipe_request.request.id,
        ok: true,
        data: Some(serde_json::json!({ "accepted": true })),
        error: None,
        code: None,
        human: Some(String::from("Installing Foo.dmg")),
    });
    let attempt = client.join().expect("client thread");
    assert!(matches!(attempt, crate::pipe_proto::PipeAttempt::Answered(response) if response.ok));
}

#[test]
fn reducer_reports_invalid_install_intents_and_accepts_valid_shapes() {
    let (_root, mut studio) = crate::test_support::test_studio();
    let _ = crate::update(
        &mut studio,
        Message::InstallApp(InstallIntent {
            vm: None,
            path: String::from("Foo.dmg"),
        }),
    );
    assert_eq!(studio.status.tone, Tone::Error);
    assert!(studio.launch_app.has_attention());
    let dir = tempfile::tempdir().expect("temp dir");
    let mut studio = crate::test_support::boot_with_root(dir.path());
    let _ = crate::update(
        &mut studio,
        Message::InstallApp(InstallIntent {
            vm: Some(String::from("ghost")),
            path: dir.path().join("Foo.dmg").to_string_lossy().into_owned(),
        }),
    );
    assert_eq!(
        studio.status.resolve(&studio.locale.translator),
        "No virtual machine named ghost was found."
    );
    assert!(studio.launch_app.has_attention());
}
