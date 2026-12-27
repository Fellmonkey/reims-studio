//! Unit tests for the Apps screen helpers and gate table.

use reims_stream::session_sm::{
    DegradeReason, FailureReason, PauseReason, SessionPhase, SessionStatus,
};

use super::tiles::grid_columns;
use super::{
    AppsGate, ErrorDisplay, GateInputs, apps_gate, error_display, live_for_jobs, notice_key,
    phase_step_key, status_key, status_spinner, status_tone,
};
use crate::stream_session::StreamStatus;
use crate::ui::theme::Tone;

fn ok_input() -> GateInputs {
    GateInputs {
        capable: true,
        profile_stream: true,
        vm_running: true,
        suspended: false,
        session_active: true,
        status: SessionStatus::Connected,
        list_failed: false,
        windows_stale: false,
    }
}

#[test]
fn no_capability_gate_wins_over_every_other_case() {
    let mut input = ok_input();
    input.capable = false;
    input.vm_running = false;
    assert_eq!(apps_gate(input), Some(AppsGate::NoCapability));
}

#[test]
fn window_profile_gates_start_in_stream_then_needs_stream() {
    let mut input = ok_input();
    input.profile_stream = false;
    input.vm_running = false;
    assert_eq!(apps_gate(input), Some(AppsGate::StartInStream));

    input.vm_running = true;
    assert_eq!(apps_gate(input), Some(AppsGate::NeedsStream));
}

#[test]
fn stream_profile_gates_stopped_inactive_login_failed_and_agent() {
    let mut input = ok_input();
    input.vm_running = false;
    assert_eq!(
        apps_gate(input),
        Some(AppsGate::VmStopped { suspended: false })
    );
    input.suspended = true;
    assert_eq!(
        apps_gate(input),
        Some(AppsGate::VmStopped { suspended: true })
    );

    let mut input = ok_input();
    input.session_active = false;
    assert_eq!(apps_gate(input), Some(AppsGate::SessionInactive));

    let mut input = ok_input();
    input.status = SessionStatus::WaitingForLogin;
    assert_eq!(apps_gate(input), Some(AppsGate::WaitingForLogin));

    let mut input = ok_input();
    input.status = SessionStatus::Failed;
    assert_eq!(apps_gate(input), Some(AppsGate::StreamFailed));

    let mut input = ok_input();
    input.list_failed = true;
    assert_eq!(apps_gate(input), Some(AppsGate::AgentNotReporting));

    let mut input = ok_input();
    input.windows_stale = true;
    assert_eq!(apps_gate(input), Some(AppsGate::AgentNotReporting));

    assert_eq!(apps_gate(ok_input()), None);
}

#[test]
fn gate_debug_covers_every_variant() {
    for gate in [
        AppsGate::NoCapability,
        AppsGate::StartInStream,
        AppsGate::NeedsStream,
        AppsGate::VmStopped { suspended: false },
        AppsGate::SessionInactive,
        AppsGate::WaitingForLogin,
        AppsGate::StreamFailed,
        AppsGate::AgentNotReporting,
    ] {
        assert!(!format!("{gate:?}").is_empty());
    }
}

#[test]
fn grid_columns_follow_the_breakpoints() {
    assert_eq!(grid_columns(320.0), 1);
    assert_eq!(grid_columns(639.9), 1);
    assert_eq!(grid_columns(640.0), 2);
    assert_eq!(grid_columns(801.9), 2);
    assert_eq!(grid_columns(802.0), 3);
    assert_eq!(grid_columns(993.9), 3);
    assert_eq!(grid_columns(994.0), 4);
    assert_eq!(grid_columns(1920.0), 4);
}

#[test]
fn status_labels_tones_and_spinners_cover_every_status() {
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let statuses = [
        (SessionStatus::Stopped, "Stopped", Tone::Info, false),
        (SessionStatus::Connecting, "Connecting…", Tone::Info, true),
        (SessionStatus::Connected, "Connected", Tone::Success, false),
        (SessionStatus::Paused, "Paused", Tone::Info, false),
        (SessionStatus::Waking, "Waking…", Tone::Info, true),
        (SessionStatus::Hibernating, "Hibernating…", Tone::Info, true),
        (
            SessionStatus::Hibernated,
            "Hibernated",
            Tone::Warning,
            false,
        ),
        (
            SessionStatus::Reconnecting,
            "Reconnecting…",
            Tone::Warning,
            true,
        ),
        (
            SessionStatus::StaleWindows,
            "Window list is stale",
            Tone::Warning,
            false,
        ),
        (
            SessionStatus::WaitingForLogin,
            "Waiting for macOS login",
            Tone::Warning,
            false,
        ),
        (
            SessionStatus::Failed,
            "Display stream failed",
            Tone::Error,
            false,
        ),
        (SessionStatus::Stopping, "Stopping…", Tone::Info, true),
    ];
    for (status, label, tone, spinner) in statuses {
        let key = status_key(status, SessionPhase::Stopped);
        assert_eq!(tr.format(key), label, "{status:?}");
        assert_eq!(status_tone(status), tone, "{status:?}");
        assert_eq!(status_spinner(status), spinner, "{status:?}");
    }
    let idle_key = status_key(
        SessionStatus::Paused,
        SessionPhase::Paused {
            reason: PauseReason::Idle,
        },
    );
    assert_eq!(tr.format(idle_key), "Paused (idle)");
    let user_key = status_key(
        SessionStatus::Paused,
        SessionPhase::Paused {
            reason: PauseReason::User,
        },
    );
    assert_eq!(tr.format(user_key), "Paused");
}

#[test]
fn phase_steps_cover_transitional_phases() {
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let cases = [
        (SessionPhase::Starting, Some("Starting the VM…")),
        (
            SessionPhase::Connecting { attempt: 1 },
            Some("Connecting to the display stream…"),
        ),
        (
            SessionPhase::Syncing {
                full_frame: false,
                fresh_windows: false,
            },
            Some("Waiting for the first frame…"),
        ),
        (
            SessionPhase::Hibernating { percent: Some(10) },
            Some("Saving VM memory to disk…"),
        ),
        (SessionPhase::Waking, Some("Restoring VM memory…")),
        (
            SessionPhase::Degraded {
                reason: DegradeReason::NoAquaSession,
            },
            Some("Waiting for macOS login…"),
        ),
        (SessionPhase::Live, None),
        (
            SessionPhase::Failed {
                reason: FailureReason::Timeout,
            },
            None,
        ),
    ];
    for (phase, expected) in cases {
        let text = phase_step_key(phase).map(|key| tr.format(key));
        assert_eq!(text.as_deref(), expected, "{phase:?}");
    }
}

#[test]
fn error_display_maps_known_keys_and_wraps_unknown_detail() {
    assert_eq!(
        error_display("stream-error-vnc-auth: bad password"),
        ErrorDisplay::Key("stream-error-vnc-auth")
    );
    assert_eq!(
        error_display("view-resume-profile-mismatch: other profile"),
        ErrorDisplay::Wrapped {
            detail: "view-resume-profile-mismatch: other profile"
        }
    );
    assert_eq!(
        error_display("stream-error-notice: the engine stopped"),
        ErrorDisplay::Wrapped {
            detail: "the engine stopped"
        }
    );
    assert_eq!(
        error_display("raw start failure"),
        ErrorDisplay::Wrapped {
            detail: "raw start failure"
        }
    );
}

#[test]
fn notice_key_only_accepts_known_stream_notices() {
    assert_eq!(
        notice_key("stream-notice-no-aqua-session"),
        Some("stream-notice-no-aqua-session")
    );
    assert_eq!(notice_key("stream-status-connected"), None);
    assert_eq!(notice_key("page-apps"), None);
}

#[test]
fn jobs_are_live_only_for_connected_or_paused_sessions() {
    let mut status = StreamStatus::stopped("vm", reims_core::prelude::StreamView::AppWindows);
    assert!(!live_for_jobs(&status, true));
    status.status = SessionStatus::Connected;
    assert!(live_for_jobs(&status, true));
    assert!(!live_for_jobs(&status, false));
    status.status = SessionStatus::Paused;
    assert!(live_for_jobs(&status, true));
    status.status = SessionStatus::WaitingForLogin;
    assert!(!live_for_jobs(&status, true));
}

#[test]
fn apps_view_renders_install_and_uninstall_modals_and_tile_states() {
    use crate::state::{
        AppFailure, AppJobView, AppTile, AppsUiState, InstallKind, InstallModal, InstallSelection,
        Load, RunningApp,
    };
    use reims_core::prelude::{DefaultViewMode, VmConfig};
    use std::time::Instant;

    let (_root, mut studio) = crate::test_support::test_studio();
    let theme = studio.theme.theme.clone();
    let name = studio.vm.name.clone();
    let mut config = VmConfig::new(name);
    config.default_view_mode = DefaultViewMode::AppWindows;
    studio.vm_config = Some(config);
    studio.apps = AppsUiState::default();
    studio.apps.list = Load::Ready(vec![AppTile {
        bundle: String::from("com.example.Managed"),
        name: String::from("Managed"),
        version: Some(String::from("1.0")),
        arch: vec![String::from("x86_64")],
        managed: true,
        installed_path: String::from("/Applications/Managed.app"),
        icon_key: None,
    }]);
    studio.apps.running.insert(
        String::from("com.example.Managed"),
        RunningApp {
            pid: 42,
            windows: 2,
            minimized: false,
            window_id: Some(7),
        },
    );
    let _ = super::view(&studio, &theme);

    // Failed tile + failed banner.
    studio.apps.failed = Some(AppFailure {
        bundle: String::from("com.example.Managed"),
        name: String::from("Managed"),
        code: String::from("UnsupportedArch"),
        message: String::from("needs x86_64"),
    });
    studio.apps.last_error_key = Some("apps-error-unsupported-arch");
    studio.apps.last_error_text = Some(String::from("needs x86_64"));
    let _ = super::view(&studio, &theme);
    studio.apps.failed = None;
    studio.apps.last_error_key = None;
    studio.apps.last_error_text = None;

    // Install modal with a .pkg selection while the helper is off.
    studio.apps.install_modal = Some(InstallModal {
        selection: Some(InstallSelection {
            path: std::path::PathBuf::from("/tmp/Foo.pkg"),
            name: String::from("Foo.pkg"),
            kind: InstallKind::Pkg,
        }),
        error_key: Some("apps-install-pkg-helper-off"),
    });
    let _ = super::view(&studio, &theme);
    let _ = crate::ui::view(&studio);
    if let Some(config) = studio.vm_config.as_mut() {
        config.pkg_helper = true;
    }
    let _ = super::view(&studio, &theme);
    // .dmg / .app selections render their notes.
    for kind in [InstallKind::Dmg, InstallKind::App] {
        studio.apps.install_modal = Some(InstallModal {
            selection: Some(InstallSelection {
                path: std::path::PathBuf::from("/tmp/Foo"),
                name: String::from("Foo.dmg"),
                kind,
            }),
            error_key: None,
        });
        let _ = super::view(&studio, &theme);
    }
    studio.apps.install_modal = None;

    // Uninstall confirmation modal.
    studio.apps.confirm_uninstall = Some(String::from("com.example.Managed"));
    let _ = super::view(&studio, &theme);
    let _ = crate::ui::view(&studio);
    studio.apps.confirm_uninstall = None;

    // Installing placeholder tile (pkg waits for the helper) and banner.
    studio.apps.list = Load::Ready(Vec::new());
    studio.apps.pending_install_name = Some(String::from("Foo.pkg"));
    studio.apps.active_job = Some(AppJobView {
        id: 1,
        op: String::from("install_pkg"),
        label: String::from("Installing Foo.pkg…"),
        bundle: None,
        started: Instant::now(),
    });
    let _ = super::view(&studio, &theme);
}

#[test]
fn apps_view_renders_in_english_and_arabic() {
    let (_root, mut studio) = crate::test_support::test_studio();
    let theme = studio.theme.theme.clone();
    let _ = super::view(&studio, &theme);
    studio
        .locale
        .pin(crate::i18n::Locale::from_tag("ar").expect("arabic"));
    let _ = super::view(&studio, &theme);
}

#[test]
fn apps_view_renders_library_states_and_gates() {
    use crate::state::{AppTile, Load};
    use reims_core::prelude::{DefaultViewMode, VmConfig};

    let (_root, mut studio) = crate::test_support::test_studio();
    let theme = studio.theme.theme.clone();
    let name = studio.vm.name.clone();
    let mut config = VmConfig::new(name);
    config.default_view_mode = DefaultViewMode::AppWindows;
    studio.vm_config = Some(config);
    let tile = AppTile {
        bundle: String::from("com.apple.Safari"),
        name: String::from("Safari"),
        version: Some(String::from("17.0")),
        arch: vec![String::from("arm64")],
        managed: true,
        installed_path: String::from("/Applications/Safari.app"),
        icon_key: None,
    };
    for list in [
        Load::Idle,
        Load::loading(),
        Load::Ready(Vec::new()),
        Load::Ready(vec![tile]),
        Load::Failed(String::from("unreachable")),
    ] {
        studio.apps.list = list;
        let _ = super::view(&studio, &theme);
    }
    // A running Stream-profile VM without an attached session shows the
    // session gate instead of the library.
    studio.vm.launched = true;
    let _ = super::view(&studio, &theme);
    studio.form.modal = Some(crate::Modal::ViewSwitchRestart {
        target: DefaultViewMode::AppWindows,
    });
    let _ = crate::ui::view(&studio);
}
