//! Presentation, geometry-settle and focus-activation tests.

use std::time::Duration;

use reims_platform::present::PresentEvent;
use reims_stream::input::{HostInputEvent, HostKey};
use reims_stream::types::{Rect, WindowInfo, app_surface_id};

use super::harness::{
    FakeRfbAuth, RecordedCommand, Rig, Setup, app_window, placement, placements_with_surface,
    snapshot_with, wait_until,
};
use crate::stream_engine::engine::EngineEffect;

const T: Duration = Duration::from_secs(5);

fn presentation_snapshot(
    seq: u64,
    windows: Vec<WindowInfo>,
    front_pid: Option<i32>,
) -> reims_stream::types::WindowSnapshot {
    let mut snapshot = snapshot_with(seq, windows);
    snapshot.front_pid = front_pid;
    snapshot
}

fn qmp_events(rig: &Rig) -> Vec<serde_json::Value> {
    rig.qmp
        .commands_named("input-send-event")
        .into_iter()
        .filter_map(|command| {
            command
                .pointer("/arguments/events")
                .and_then(|events| events.as_array())
                .cloned()
        })
        .flatten()
        .collect()
}

fn key_event(qcode: &str, down: bool) -> serde_json::Value {
    serde_json::json!({
        "type": "key",
        "data": { "down": down, "key": { "type": "qcode", "data": qcode } },
    })
}

fn button_event(button: &str, down: bool) -> serde_json::Value {
    serde_json::json!({
        "type": "btn",
        "data": { "down": down, "button": button },
    })
}

#[test]
fn title_only_snapshot_updates_title_without_redrawing_surfaces() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let surface = app_surface_id(42);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| placements_with_surface(plan, surface))
        .expect("initial plan");
    let mut renamed = app_window(42, 100, 80, 400, 300);
    renamed.title = Some(String::from("Renamed"));
    rig.windows
        .send_snapshot(presentation_snapshot(2, vec![renamed], Some(501)));
    assert!(
        rig.backend
            .wait_command(T, |command| matches!(
                command,
                RecordedCommand::SetTitle { surface: s, title } if *s == surface && title == "Renamed"
            ))
            .is_some(),
        "title command must still reach the host window"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        rig.backend.last_present().expect("initial plan").revision,
        initial.revision,
        "metadata-only snapshot changes must not emit a Present plan"
    );
    rig.shutdown();
}

#[test]
fn guest_move_waits_for_settle_then_resyncs_surfaces() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let moved = app_surface_id(42);
    let still = app_surface_id(43);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![
            app_window(42, 100, 80, 400, 300),
            app_window(43, 600, 200, 300, 200),
        ],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| {
            placements_with_surface(plan, moved) && placements_with_surface(plan, still)
        })
        .expect("initial plan");
    assert_eq!(
        placement(&initial, moved)
            .expect("moved placement")
            .visible_rect,
        Rect::new(100, 80, 400, 300)
    );

    // Guest moves the first window; the placement must stay on the old rect
    // while the new bounds settle.
    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![
            app_window(42, 180, 80, 400, 300),
            app_window(43, 600, 200, 300, 200),
        ],
        Some(501),
    ));
    std::thread::sleep(Duration::from_millis(30));
    let held = rig.backend.last_present().expect("plan");
    assert_eq!(
        placement(&held, moved)
            .expect("held placement")
            .visible_rect,
        Rect::new(100, 80, 400, 300),
        "pending guest move must not jump before it settles"
    );
    assert_eq!(held.revision, initial.revision);

    let settled = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && placement(plan, moved).is_some_and(|p| p.visible_rect.x == 180)
        })
        .expect("settled move plan");
    let moved_blits = settled
        .blits
        .iter()
        .find(|blits| blits.surface == moved)
        .expect("moved surface blits");
    assert!(moved_blits.clears, "moved surface is exposed");
    assert!(!moved_blits.ops.is_empty());
    for placement in &settled.placements {
        if placement.fb_rect.is_empty()
            || settled.blits.iter().any(|b| b.surface == placement.surface)
        {
            continue;
        }
        panic!(
            "full resync must repaint every visible surface: {:?}",
            placement.surface
        );
    }
    rig.shutdown();
}

#[test]
fn rfb_damage_advances_plan_frame_seq_once_per_update_not_per_rect() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let surface = app_surface_id(42);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| placements_with_surface(plan, surface))
        .expect("initial plan");
    assert_eq!(initial.frame_seq, 1, "first RFB damage frame starts at 1");
    assert_eq!(initial.geometry_seq, Some(1));

    let fb = placement(&initial, surface)
        .expect("initial placement")
        .fb_rect;
    assert!(
        fb.w >= 6 && fb.h >= 6,
        "window sample frame too small: {fb:?}"
    );
    let x0 = u16::try_from(fb.x).expect("fb.x");
    let y0 = u16::try_from(fb.y).expect("fb.y");
    let third_w = u16::try_from(fb.w / 3).expect("third width").max(1);
    let third_h = u16::try_from(fb.h / 3).expect("third height").max(1);
    let rects = [
        (x0, y0, third_w, third_h, 0xCC),
        (x0 + third_w, y0 + third_h, third_w, third_h, 0xDD),
    ];
    rig.rfb.queue_update_rects(&rects);
    let first_damage = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision && plan.frame_seq == initial.frame_seq + 1
        })
        .expect("first damage plan");
    assert_eq!(
        first_damage.frame_seq,
        initial.frame_seq + 1,
        "two rects in one update advance frame_seq once"
    );
    assert_eq!(first_damage.geometry_seq, Some(1));
    assert!(
        first_damage
            .blits
            .iter()
            .any(|blits| blits.surface == surface && !blits.ops.is_empty()),
        "damage inside the window reaches the surface blits"
    );

    rig.rfb.queue_update(x0, y0, third_w, third_h, 0xEE);
    let second_damage = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > first_damage.revision && plan.frame_seq == first_damage.frame_seq + 1
        })
        .expect("second damage plan");
    assert_eq!(second_damage.frame_seq, first_damage.frame_seq + 1);
    assert_eq!(second_damage.geometry_seq, Some(1));

    rig.windows.send_snapshot(presentation_snapshot(
        7,
        vec![app_window(42, 260, 80, 400, 300)],
        Some(501),
    ));
    rig.rfb.queue_update(13, 5, 4, 4, 0xAA);
    let updated = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > second_damage.revision
                && plan.geometry_seq == Some(7)
                && placement(plan, surface).is_some_and(|p| p.visible_rect.x == 260)
        })
        .expect("plan with updated geometry seq");
    assert_eq!(updated.geometry_seq, Some(7));
    assert!(updated.frame_seq > second_damage.frame_seq);
    rig.shutdown();
}

#[test]
fn presentation_plan_geometry_seq_is_none_until_first_snapshot() {
    use std::sync::{Arc, Mutex, mpsc};

    use reims_platform::present::{GeometryPolicy, PresentBackend};
    use reims_stream::damage::DamageRegion;
    use reims_stream::types::{FrameBuffer, StreamView};

    use super::harness::{FakeQmp, fake_backend, host_geometry};
    use crate::stream_engine::engine::rfb_io::{RfbCommand, RfbNotice};
    use crate::stream_engine::engine::runtime::{Engine, EngineInput, EngineStartup};
    use crate::stream_engine::engine::{
        RfbEndpoint, RfbTarget, StreamEngineConfig, window_feed_channel,
    };
    use crate::stream_engine::qmp_mux::QmpMux;

    let root = tempfile::tempdir().expect("engine root tempdir");
    let qmp = FakeQmp::start();
    let mux = QmpMux::spawn(qmp.socket()).expect("spawn QMP mux");
    let (mut backend, backend_handle) = fake_backend();
    let drag: reims_platform::present::DragSink = Arc::new(|_| false);
    let present = backend
        .start(host_geometry(), drag)
        .expect("start fake backend");
    let frame = Arc::new(Mutex::new(FrameBuffer::new(64, 48)));
    let (sender, source) = window_feed_channel();
    let config = StreamEngineConfig::new(
        root.path(),
        "vm",
        StreamView::AppWindows,
        host_geometry(),
        RfbTarget::Direct {
            endpoint: RfbEndpoint::Unix(root.path().join("unused.sock")),
            password: None,
        },
    )
    .with_window_source(Box::new(source));
    let (rfb_tx, rfb_commands) = mpsc::channel::<RfbCommand>();
    let rfb_thread = std::thread::spawn(move || while rfb_commands.recv().is_ok() {});
    let (notice_tx, rfb_notices) = mpsc::channel();
    let (_wake_tx, inputs) = mpsc::channel::<EngineInput>();
    let (effects, _effects_rx) = mpsc::channel();
    let mut engine = Engine::new(EngineStartup {
        config,
        qmp: mux,
        present,
        policy: GeometryPolicy::Mirror,
        frame,
        rfb_tx,
        rfb_thread,
        rfb_notices,
        inputs,
        effects,
        snapshots: Arc::new(Mutex::new(None)),
        rfb_password: None,
        password_missing: false,
    });
    engine.surfaces_visible = true;
    engine.frame_dirty = true;
    engine.force_present = true;
    engine.maybe_present(0);
    let initial = backend_handle
        .wait_present(T, |_| true)
        .expect("initial plan without snapshot");
    assert_eq!(initial.geometry_seq, None);
    assert_eq!(initial.frame_seq, 0);

    sender.send_snapshot(presentation_snapshot(
        3,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
    ));
    engine.poll_window_source(1);
    engine.maybe_present(2);
    let with_snapshot = backend_handle
        .wait_present(T, |plan| plan.revision > initial.revision)
        .expect("plan after snapshot");
    assert_eq!(with_snapshot.geometry_seq, Some(3));
    assert_eq!(with_snapshot.frame_seq, 0);

    notice_tx
        .send(RfbNotice::Damage {
            region: DamageRegion::from_rect(Rect::new(0, 0, 64, 48)),
            full: true,
            frame_seq: 1,
        })
        .expect("send damage notice");
    engine.drain_rfb_notices(3);
    engine.maybe_present(4);
    let damaged = backend_handle
        .wait_present(T, |plan| plan.revision > with_snapshot.revision)
        .expect("plan after damage");
    assert_eq!(damaged.frame_seq, 1);
    assert_eq!(damaged.geometry_seq, Some(3));
}

#[test]
fn pending_geometry_waits_for_settle_then_full_resync() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let surface = app_surface_id(42);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| placements_with_surface(plan, surface))
        .expect("initial plan");

    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![app_window(42, 260, 80, 400, 300)],
        Some(501),
    ));
    // Damage inside the new framebuffer rectangle of the window (computed
    // like the solver: display 1440x900 -> framebuffer 64x48).
    rig.rfb.queue_update(13, 5, 4, 4, 0xCC);
    let plan = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && placement(plan, surface).is_some_and(|p| p.visible_rect.x == 260)
        })
        .expect("geometry applied on fresh damage");
    assert!(
        plan.blits
            .iter()
            .any(|blits| blits.surface == surface && blits.clears && !blits.ops.is_empty())
    );
    rig.shutdown();
}

#[test]
fn focus_uses_the_focused_surface_for_modifier_context() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let terminal = app_surface_id(10);
    let textedit = app_surface_id(20);
    let mut terminal_window = app_window(10, 50, 50, 400, 300);
    terminal_window.pid = 501;
    terminal_window.bundle = String::from("com.apple.Terminal");
    terminal_window.app = String::from("Terminal");
    let mut textedit_window = app_window(20, 500, 100, 400, 300);
    textedit_window.pid = 502;
    textedit_window.bundle = String::from("com.apple.TextEdit");
    textedit_window.app = String::from("TextEdit");
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![terminal_window, textedit_window],
        Some(501),
    ));
    rig.backend
        .wait_present(T, |plan| {
            placements_with_surface(plan, terminal) && placements_with_surface(plan, textedit)
        })
        .expect("initial plan");

    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Focus {
            surface: textedit,
        }));
    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Key {
            surface: textedit,
            key: HostKey::ControlLeft,
            down: true,
            repeat: false,
            text: None,
        }));
    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Key {
            surface: textedit,
            key: HostKey::C,
            down: true,
            repeat: false,
            text: Some('c'),
        }));
    assert!(
        wait_until(T, || {
            let events = qmp_events(&rig);
            events.contains(&key_event("meta_l", true)) && events.contains(&key_event("c", true))
        }),
        "Ctrl+C on TextEdit must map to Cmd+C despite the Terminal front snapshot"
    );
    let before_terminal = qmp_events(&rig).len();

    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Blur {
            surface: textedit,
        }));
    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Focus {
            surface: terminal,
        }));
    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Key {
            surface: terminal,
            key: HostKey::ControlLeft,
            down: true,
            repeat: false,
            text: None,
        }));
    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Key {
            surface: terminal,
            key: HostKey::C,
            down: true,
            repeat: false,
            text: Some('c'),
        }));
    assert!(
        wait_until(T, || {
            let events = qmp_events(&rig);
            events[before_terminal..].contains(&key_event("ctrl", true))
                && events[before_terminal..].contains(&key_event("c", true))
        }),
        "Ctrl+C on Terminal must stay raw Ctrl+C"
    );
    let new_events = qmp_events(&rig)[before_terminal..].to_vec();
    assert!(
        !new_events.contains(&key_event("meta_l", true)),
        "terminal focus must not map Ctrl to Cmd"
    );
    rig.shutdown();
}

#[test]
fn focus_emits_raise_request_without_pointer_motion_or_delayed_click() {
    let raised = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(i32, u32)>::new()));
    let captured = std::sync::Arc::clone(&raised);
    let mut rig = Rig::start_with(
        Setup {
            raise_handler: Some(std::sync::Arc::new(move |pid, window_id| {
                captured
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push((pid, window_id));
            })),
            ..Setup::default()
        },
        FakeRfbAuth::VncNoCheck,
    );
    let surface = app_surface_id(42);
    let mut window = app_window(42, 100, 80, 400, 300);
    window.pid = 502;
    window.bundle = String::from("com.apple.TextEdit");
    window.app = String::from("TextEdit");
    rig.windows
        .send_snapshot(presentation_snapshot(1, vec![window], Some(501)));
    rig.backend
        .wait_present(T, |plan| placements_with_surface(plan, surface))
        .expect("initial plan");

    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Focus { surface }));
    assert!(
        rig.wait_effect(T, |effect| matches!(
            effect,
            EngineEffect::RaiseWindow {
                surface: s,
                pid: 502,
                window_id: 42
            } if *s == surface
        ))
        .is_some(),
        "focus must emit the non-pointer raise effect"
    );
    assert!(
        wait_until(T, || {
            raised
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .contains(&(502, 42))
        }),
        "focus must request the guest raise_window job"
    );
    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Key {
            surface,
            key: HostKey::A,
            down: true,
            repeat: false,
            text: Some('a'),
        }));
    assert!(
        wait_until(T, || qmp_events(&rig).contains(&key_event("a", true))),
        "key event reaches QMP"
    );
    std::thread::sleep(Duration::from_millis(120));
    let events = qmp_events(&rig);
    assert!(
        !events
            .iter()
            .any(|event| event.get("type").and_then(|v| v.as_str()) == Some("abs")),
        "focus must never move the guest pointer"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.get("type").and_then(|v| v.as_str()) == Some("btn")),
        "focus must never synthesize a pointer click"
    );
    rig.shutdown();
}

#[test]
fn focus_cycles_sibling_guest_windows_until_the_target_is_frontmost() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let front = app_surface_id(42);
    let back = app_surface_id(43);
    let mut front_window = app_window(42, 100, 80, 400, 300);
    front_window.pid = 600;
    front_window.bundle = String::from("com.apple.TextEdit");
    front_window.app = String::from("TextEdit");
    let mut back_window = app_window(43, 600, 100, 300, 200);
    back_window.pid = 600;
    back_window.bundle = String::from("com.apple.TextEdit");
    back_window.app = String::from("TextEdit");
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![front_window.clone(), back_window.clone()],
        Some(600),
    ));
    rig.backend
        .wait_present(T, |plan| {
            placements_with_surface(plan, front) && placements_with_surface(plan, back)
        })
        .expect("initial plan");
    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Focus { surface: back }));
    let cycle_down = |rig: &Rig| {
        qmp_events(rig)
            .iter()
            .filter(|event| *event == &key_event("grave_accent", true))
            .count()
    };
    assert!(
        wait_until(T, || cycle_down(&rig) >= 1),
        "focusing a non-front sibling window must cycle the app's windows"
    );
    rig.windows.send_snapshot(presentation_snapshot(
        2,
        vec![back_window, front_window],
        Some(600),
    ));
    std::thread::sleep(Duration::from_millis(300));
    let settled = cycle_down(&rig);
    std::thread::sleep(Duration::from_millis(420));
    assert_eq!(
        cycle_down(&rig),
        settled,
        "cycling must stop once the target window is frontmost"
    );
    rig.shutdown();
}

#[test]
fn forwarded_click_reaches_guest_without_focus_pointer_motion() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let surface = app_surface_id(42);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
    ));
    rig.backend
        .wait_present(T, |plan| placements_with_surface(plan, surface))
        .expect("initial plan");
    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Focus { surface }));
    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::PointerButton {
            surface,
            button: reims_stream::input::PointerButton::Left,
            down: true,
        }));
    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::PointerButton {
            surface,
            button: reims_stream::input::PointerButton::Left,
            down: false,
        }));
    std::thread::sleep(Duration::from_millis(120));
    let events = qmp_events(&rig);
    let left_down = events
        .iter()
        .filter(|event| **event == button_event("left", true))
        .count();
    assert_eq!(left_down, 1, "the forwarded click is sent once");
    assert!(
        !events
            .iter()
            .any(|event| event.get("type").and_then(|v| v.as_str()) == Some("abs")),
        "focus and forwarded clicks must not emit synthetic pointer motion"
    );
    rig.shutdown();
}

#[test]
fn hidden_surface_skips_raise_while_visible_tiny_surface_raises() {
    let raised = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(i32, u32)>::new()));
    let captured = std::sync::Arc::clone(&raised);
    let mut rig = Rig::start_with(
        Setup {
            raise_handler: Some(std::sync::Arc::new(move |pid, window_id| {
                captured
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push((pid, window_id));
            })),
            ..Setup::default()
        },
        FakeRfbAuth::VncNoCheck,
    );
    let hidden = app_surface_id(43);
    let mut hidden_window = app_window(43, 600, 200, 300, 200);
    hidden_window.minimized = true;
    let tiny = app_surface_id(44);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![
            app_window(42, 100, 80, 400, 300),
            hidden_window,
            app_window(44, 700, 100, 60, 20),
        ],
        Some(501),
    ));
    rig.backend
        .wait_present(T, |plan| {
            placements_with_surface(plan, app_surface_id(42)) && placements_with_surface(plan, tiny)
        })
        .expect("initial plan");
    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Focus {
            surface: hidden,
        }));
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        raised
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty(),
        "hidden surface must not trigger activation"
    );
    assert!(
        qmp_events(&rig)
            .iter()
            .all(|event| event.get("type").and_then(|v| v.as_str()) != Some("abs")),
        "hidden surface must not move the guest pointer"
    );
    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Focus { surface: tiny }));
    assert!(
        wait_until(T, || {
            raised
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .contains(&(501, 44))
        }),
        "visible tiny window still raises without pointer activation"
    );
    rig.shutdown();
}

#[test]
fn geometry_settled_forces_a_reconciliation_present() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let surface = app_surface_id(42);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| placements_with_surface(plan, surface))
        .expect("initial plan");
    rig.backend
        .send_event(PresentEvent::GeometrySettled { surface });
    let reconciled = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && placements_with_surface(plan, surface)
                && plan
                    .blits
                    .iter()
                    .all(|blits| blits.ops.is_empty() && !blits.clears)
        })
        .expect("post-resize reconciliation present");
    assert!(reconciled.revision > initial.revision);
    rig.shutdown();
}

#[test]
fn resized_and_moved_by_user_only_emit_the_geometry_effect() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let surface = app_surface_id(42);
    rig.windows.send_snapshot(presentation_snapshot(
        1,
        vec![app_window(42, 100, 80, 400, 300)],
        Some(501),
    ));
    let initial = rig
        .backend
        .wait_present(T, |plan| placements_with_surface(plan, surface))
        .expect("initial plan");
    let mut revisions = Vec::new();
    for event in [
        PresentEvent::ResizedByUser {
            surface,
            w: 500,
            h: 400,
            scale: 1.0,
        },
        PresentEvent::MovedByUser {
            surface,
            x: 300,
            y: 200,
        },
    ] {
        assert!(rig.backend.send_event(event));
        assert!(
            rig.wait_effect(T, |effect| matches!(
                effect,
                EngineEffect::GeometryChangedByUser { surface: s } if *s == surface
            ))
            .is_some(),
            "geometry effect must be emitted"
        );
        std::thread::sleep(Duration::from_millis(60));
        revisions.push(rig.backend.last_present().expect("present").revision);
    }
    assert!(
        revisions
            .iter()
            .all(|revision| *revision == initial.revision),
        "user geometry events must not trigger Present or redraw"
    );
    rig.shutdown();
}
