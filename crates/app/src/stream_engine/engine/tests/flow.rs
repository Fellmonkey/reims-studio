//! End-to-end flow tests: startup, presentation, view switch, reconnect and
//! shutdown.

use std::time::Duration;

use reims_platform::present::CursorCommand;
use reims_stream::session_sm::SessionStatus;
use reims_stream::types::{MAC_DESKTOP_SURFACE_ID, Rect, Size, StreamView};

use super::harness::{
    FakeRfbAuth, PASSWORD, RecordedCommand, Rig, Setup, default_snapshot, demo_surface,
    host_geometry, placement, placements_with_surface, wait_until,
};
use crate::stream_engine::engine::EngineEffect;

const T: Duration = Duration::from_secs(5);

#[test]
fn end_to_end_window_snapshot_and_frame_emits_present_plan() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    assert_eq!(rig.backend.host_geometry(), Some(host_geometry()));
    let icon = rig.icon_dir().join("com.example.App.ico");
    std::fs::write(&icon, b"ico").expect("write icon");
    assert!(
        rig.qmp.wait_for_command(T, "set_password", 1),
        "set_password must be sent"
    );
    let password_commands = rig.qmp.commands_named("set_password");
    assert_eq!(password_commands[0]["arguments"]["protocol"], "vnc");
    assert_eq!(password_commands[0]["arguments"]["password"], PASSWORD);
    assert_eq!(password_commands[0]["arguments"]["connected"], "keep");
    assert!(
        rig.wait_effect(T, |effect| matches!(
            effect,
            EngineEffect::VncPasswordInstalled
        ))
        .is_some(),
        "password effect"
    );
    assert!(
        rig.wait_effect(T, |effect| matches!(
            effect,
            EngineEffect::RfbReady {
                width: 64,
                height: 48
            }
        ))
        .is_some(),
        "RFB ready effect"
    );
    rig.windows.send_snapshot(default_snapshot(1));
    let live = rig
        .wait_snapshot(T, |snapshot| {
            snapshot.status == SessionStatus::Connected
                && snapshot.width == 64
                && snapshot.height == 48
        })
        .expect("live snapshot");
    assert_eq!(live.view, Some(StreamView::AppWindows));
    assert!(live.surfaces_visible);
    assert_eq!(live.windows.len(), 1);
    assert_eq!(live.windows[0].id, 42);
    assert_eq!(live.windows[0].title, "Hello");
    assert_eq!(live.front_pid, Some(501));
    assert!(
        rig.wait_effect(T, |effect| matches!(effect, EngineEffect::ResyncComplete))
            .is_some(),
        "resync complete effect"
    );
    let surface = demo_surface();
    let plan = rig
        .backend
        .wait_present(T, |plan| {
            plan.view == StreamView::AppWindows && placements_with_surface(plan, surface)
        })
        .expect("present plan");
    let placed = placement(&plan, surface).expect("demo placement");
    assert_eq!(placed.key.window_id, 42);
    assert_eq!(placed.visible_rect, Rect::new(100, 80, 400, 300));
    assert!(placed.fb_rect.w > 0 && placed.fb_rect.h > 0);
    let blits = plan
        .blits
        .iter()
        .find(|blits| blits.surface == surface)
        .expect("surface blits");
    assert!(blits.clears, "new surface is cleared");
    assert!(!blits.ops.is_empty(), "surface receives blit ops");
    match &plan.cursor {
        CursorCommand::Set(image) => {
            assert_eq!((image.width, image.height), (2, 2));
            assert_eq!((image.hotspot_x, image.hotspot_y), (1, 1));
        }
        CursorCommand::Reset => panic!("cursor image expected in plan"),
    }
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(
                command,
                RecordedCommand::SetDisplay(size) if *size == Size { w: 1440, h: 900 }
            ))
            .is_some(),
        "SetDisplay before present"
    );
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(
                command,
                RecordedCommand::SetTitle { surface: s, title } if *s == surface && title == "Hello"
            ))
            .is_some(),
        "SetTitle"
    );
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(
                command,
                RecordedCommand::SetIcon { surface: s, icon: Some(path) }
                    if *s == surface && path == &icon
            ))
            .is_some(),
        "SetIcon from app-icons"
    );
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(
                command,
                RecordedCommand::SetDropTarget { surface: s, enabled: true } if *s == surface
            ))
            .is_some(),
        "drop target enabled"
    );
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(
                command,
                RecordedCommand::ShowSurface(s) if *s == surface
            ))
            .is_some(),
        "ShowSurface"
    );
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(
                command,
                RecordedCommand::SetCursor(CursorCommand::Reset)
            ))
            .is_some(),
        "cursor reset on connect"
    );
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(
                command,
                RecordedCommand::SetCursor(CursorCommand::Set(image))
                    if image.width == 2 && image.height == 2 && image.hotspot_x == 1
            ))
            .is_some(),
        "guest cursor image"
    );

    rig.shutdown();
    assert!(rig.engine.is_finished());
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(command, RecordedCommand::Shutdown))
            .is_some(),
        "backend shutdown"
    );
    assert!(wait_until(T, || rig.backend.is_finished()));
    let final_snapshot = rig.snapshot().expect("final snapshot");
    assert_eq!(final_snapshot.status, SessionStatus::Stopped);
    assert!(!final_snapshot.surfaces_visible);
}

#[test]
fn view_switch_app_windows_and_mac_mode_without_reconnect() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    rig.windows.send_snapshot(default_snapshot(1));
    let surface = demo_surface();
    let first = rig
        .backend
        .wait_present(T, |plan| {
            plan.view == StreamView::AppWindows && placements_with_surface(plan, surface)
        })
        .expect("initial app plan");
    assert!(rig.rfb.connections() >= 1);
    let connections_before = rig.rfb.connections();

    assert!(rig.engine.set_view(StreamView::MacMode));
    let mac_plan = rig
        .backend
        .wait_present(T, |plan| {
            plan.view == StreamView::MacMode
                && plan.revision > first.revision
                && placements_with_surface(plan, MAC_DESKTOP_SURFACE_ID)
        })
        .expect("mac mode plan");
    assert_eq!(mac_plan.placements.len(), 1);
    assert_eq!(mac_plan.placements[0].surface, MAC_DESKTOP_SURFACE_ID);
    let mac_blits = mac_plan
        .blits
        .iter()
        .find(|blits| blits.surface == MAC_DESKTOP_SURFACE_ID)
        .expect("mac blits");
    assert!(mac_blits.clears);
    assert!(!mac_blits.ops.is_empty());
    assert!(
        rig.wait_snapshot(T, |snapshot| snapshot.view == Some(StreamView::MacMode))
            .is_some()
    );
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(
                command,
                RecordedCommand::HideSurface(s) if *s == surface
            ))
            .is_some(),
        "app surface hidden in Mac mode"
    );
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(
                command,
                RecordedCommand::SetDropTarget { surface: s, enabled: true }
                    if *s == MAC_DESKTOP_SURFACE_ID
            ))
            .is_some(),
        "Mac desktop drop target"
    );

    assert!(rig.engine.set_view(StreamView::AppWindows));
    let app_plan = rig
        .backend
        .wait_present(T, |plan| {
            plan.view == StreamView::AppWindows
                && plan.revision > mac_plan.revision
                && placements_with_surface(plan, surface)
                && !placements_with_surface(plan, MAC_DESKTOP_SURFACE_ID)
        })
        .expect("back to app windows");
    assert!(app_plan.placements.iter().any(|p| p.surface == surface));
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(
                command,
                RecordedCommand::HideSurface(s) if *s == MAC_DESKTOP_SURFACE_ID
            ))
            .is_some(),
        "Mac desktop hidden when leaving Mac mode"
    );
    assert_eq!(
        rig.rfb.connections(),
        connections_before,
        "view switch must not reconnect RFB"
    );
    rig.shutdown();
}

#[test]
fn app_windows_login_presents_the_mac_desktop_until_signed_in() {
    use crate::stream_engine::engine::session::presentation_view_for;
    use reims_stream::session_sm::{DegradeReason, SessionPhase};

    let login = SessionPhase::Degraded {
        reason: DegradeReason::NoAquaSession,
    };
    assert_eq!(
        presentation_view_for(StreamView::AppWindows, &login),
        StreamView::MacMode,
        "App windows shows the full desktop login surface instead of an empty view"
    );
    assert_eq!(
        presentation_view_for(StreamView::MacMode, &login),
        StreamView::MacMode
    );
    assert_eq!(
        presentation_view_for(StreamView::AppWindows, &SessionPhase::Live),
        StreamView::AppWindows,
        "once signed in the selected App windows view is presented again"
    );
    assert_eq!(
        presentation_view_for(StreamView::AppWindows, &SessionPhase::Stopped),
        StreamView::AppWindows
    );
    assert_eq!(
        presentation_view_for(StreamView::MacMode, &SessionPhase::Live),
        StreamView::MacMode
    );
}

#[test]
fn disconnect_reports_effect_and_reconnects_with_backoff() {
    use reims_stream::session_sm::{DegradeReason, SessionPhase};

    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    rig.windows.send_snapshot(default_snapshot(1));
    assert!(
        rig.wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Connected)
            .is_some()
    );
    assert!(
        rig.backend
            .wait_present(T, |plan| placements_with_surface(plan, demo_surface()))
            .is_some()
    );
    assert!(
        rig.wait_effect(T, |effect| matches!(effect, EngineEffect::ResyncComplete))
            .is_some(),
        "initial resync complete"
    );
    assert!(wait_until(T, || rig.rfb.connections() >= 1));
    rig.rfb.drop_connection();
    assert!(
        rig.wait_effect(T, |effect| matches!(
            effect,
            EngineEffect::RfbDisconnected { .. }
        ))
        .is_some(),
        "disconnect effect"
    );
    assert!(
        rig.wait_effect(T, |effect| matches!(
            effect,
            EngineEffect::PhaseChanged {
                phase: SessionPhase::Degraded {
                    reason: DegradeReason::RfbDisconnected
                },
                ..
            }
        ))
        .is_some(),
        "reconnecting phase"
    );
    assert!(
        wait_until(T, || rig.rfb.connections() >= 2),
        "reconnect after backoff"
    );
    assert!(
        rig.wait_effect(T, |effect| matches!(effect, EngineEffect::ResyncComplete))
            .is_some(),
        "reconnect resync complete"
    );
    assert!(
        rig.wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Connected)
            .is_some(),
        "reconnected live snapshot"
    );
    assert!(rig.rfb.full_requests() >= 2);
    rig.shutdown();
}

#[test]
fn auth_failure_reports_terminal_effect_and_failed_status() {
    let mut rig = Rig::start(FakeRfbAuth::RejectVnc);
    assert!(
        rig.wait_effect(T, |effect| matches!(
            effect,
            EngineEffect::RfbAuthFailed { .. }
        ))
        .is_some(),
        "auth failure effect"
    );
    let failed = rig
        .wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Failed)
        .expect("failed snapshot");
    assert_eq!(failed.failure.as_deref(), Some("stream-error-rfb-auth"));
    assert_eq!(rig.rfb.connections(), 1);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        rig.rfb.connections(),
        1,
        "terminal auth failure must not retry"
    );
    rig.shutdown();
}

#[test]
fn malformed_rfb_banner_reports_protocol_failure_without_panic() {
    let mut rig = Rig::start(FakeRfbAuth::MalformedBanner);
    assert!(
        rig.wait_effect(T, |effect| matches!(
            effect,
            EngineEffect::RfbProtocolFailed { .. }
        ))
        .is_some(),
        "protocol failure effect"
    );
    let failed = rig
        .wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Failed)
        .expect("failed snapshot");
    assert_eq!(failed.failure.as_deref(), Some("stream-error-rfb-protocol"));
    assert_eq!(rig.rfb.connections(), 1);
    rig.shutdown();
}

#[test]
fn password_failure_reports_effect_and_does_not_connect_rfb() {
    let mut rig = Rig::start_with(
        Setup {
            reject_set_password: true,
            ..Setup::default()
        },
        FakeRfbAuth::VncNoCheck,
    );
    assert!(
        rig.wait_effect(T, |effect| matches!(
            effect,
            EngineEffect::VncPasswordFailed { .. }
        ))
        .is_some(),
        "password failure effect"
    );
    assert!(
        rig.wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Failed)
            .is_some(),
        "failed snapshot"
    );
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(rig.rfb.connections(), 0);
    rig.shutdown();
}

#[test]
fn password_none_uses_unauthenticated_rfb_without_set_password() {
    let mut rig = Rig::start_with(
        Setup {
            password: None,
            ..Setup::default()
        },
        FakeRfbAuth::NoneOnly,
    );
    rig.windows.send_snapshot(default_snapshot(1));
    assert!(
        rig.wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Connected)
            .is_some()
    );
    assert!(rig.qmp.commands_named("set_password").is_empty());
    assert!(rig.rfb.full_requests() >= 1);
    rig.shutdown();
}

#[test]
fn bridge_window_source_polls_snapshot_and_event_changes() {
    use reims_guest_bridge::WindowsApply;
    use reims_stream::types::WindowEvent;

    use crate::bridge::windows::BridgeWindowsFeed;
    use crate::stream_engine::engine::{BridgeWindowSource, WindowSource};

    const FIXTURE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../stream/tests/fixtures/wingeom.ndjson"
    ));
    let lines: Vec<&str> = FIXTURE
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let feed = BridgeWindowsFeed::new();
    let mut source = BridgeWindowSource::from_feed(feed.clone());
    assert!(source.poll().is_none());
    assert_eq!(
        feed.handle().apply_json(lines[1].as_bytes(), 10_000),
        WindowsApply::Accepted
    );
    let update = source.poll().expect("snapshot update");
    assert!(update.snapshot_changed);
    assert_eq!(
        update.snapshot.as_ref().map(|snapshot| snapshot.seq),
        Some(1)
    );
    assert!(source.poll().is_none());
    assert_eq!(
        feed.handle().apply_json(lines[3].as_bytes(), 10_050),
        WindowsApply::Accepted
    );
    let heartbeat = source.poll().expect("heartbeat freshness update");
    assert!(!heartbeat.snapshot_changed);
    assert!(heartbeat.snapshot.is_none());
    assert!(heartbeat.event.is_none());
    assert!(heartbeat.revision > update.revision);
    assert!(source.poll().is_none());
    assert_eq!(
        feed.handle().apply_json(lines[4].as_bytes(), 10_100),
        WindowsApply::Accepted
    );
    let event_update = source.poll().expect("event update");
    assert!(!event_update.snapshot_changed);
    assert!(matches!(
        event_update.event,
        Some(WindowEvent::Activate { .. })
    ));
    assert!(source.poll().is_none());
}

#[test]
fn shutdown_joins_threads_even_with_dead_qmp_and_silent_rfb() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    rig.windows.send_snapshot(default_snapshot(1));
    assert!(
        rig.wait_snapshot(T, |snapshot| snapshot.status == SessionStatus::Connected)
            .is_some()
    );
    assert!(
        rig.backend
            .wait_present(T, |plan| placements_with_surface(plan, demo_surface()))
            .is_some()
    );
    rig.qmp.shutdown();
    let started = std::time::Instant::now();
    rig.engine.shutdown();
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "shutdown took {:?}",
        started.elapsed()
    );
    assert!(rig.engine.is_finished());
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(command, RecordedCommand::Shutdown))
            .is_some()
    );
    assert!(wait_until(T, || rig.backend.is_finished()));
    let final_snapshot = rig.snapshot().expect("final snapshot");
    assert_eq!(final_snapshot.status, SessionStatus::Stopped);
    assert!(!final_snapshot.surfaces_visible);
    rig.engine.shutdown();
}
