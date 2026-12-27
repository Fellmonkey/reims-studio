//! Presentation, geometry-settle and focus-activation tests.

use std::time::Duration;

use reims_platform::present::PresentEvent;
use reims_stream::blit::BlitSource;
use reims_stream::input::{HostInputEvent, HostKey, SurfacePoints, TabletMapper};
use reims_stream::types::{Rect, Size, WindowInfo, app_surface_id};

use super::harness::{
    FakeRfbAuth, RecordedCommand, Rig, app_window, placement, placements_with_surface,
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
fn later_damage_in_another_window_never_uses_cache_ops_or_rewrites_the_first() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let first = app_surface_id(42);
    let second = app_surface_id(43);
    let snapshot = presentation_snapshot(
        1,
        vec![
            app_window(42, 100, 80, 400, 300),
            app_window(43, 600, 200, 300, 200),
        ],
        Some(501),
    );
    rig.windows.send_snapshot(snapshot);
    let initial = rig
        .backend
        .wait_present(T, |plan| {
            placements_with_surface(plan, first) && placements_with_surface(plan, second)
        })
        .expect("initial plan");

    // Damage inside the first window.
    rig.rfb.queue_update(6, 6, 6, 6, 0xAA);
    let first_plan = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial.revision
                && plan
                    .blits
                    .iter()
                    .any(|blits| blits.surface == first && !blits.ops.is_empty())
        })
        .expect("plan with first-window damage");
    for blits in &first_plan.blits {
        assert!(
            blits.ops.iter().all(|op| op.source == BlitSource::Master),
            "no window cache ops may be planned"
        );
    }

    // A later damage in the second window must not produce any op (cache or
    // otherwise) for the first window.
    rig.rfb.queue_update(29, 13, 4, 4, 0xBB);
    let second_plan = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > first_plan.revision
                && plan
                    .blits
                    .iter()
                    .any(|blits| blits.surface == second && !blits.ops.is_empty())
        })
        .expect("plan with second-window damage");
    for blits in &second_plan.blits {
        assert!(
            blits.ops.iter().all(|op| op.source == BlitSource::Master),
            "no window cache ops may be planned"
        );
    }
    if let Some(first_blits) = second_plan
        .blits
        .iter()
        .find(|blits| blits.surface == first)
    {
        assert!(
            first_blits.ops.is_empty(),
            "damage in another window must not rewrite the first window"
        );
        assert!(!first_blits.clears);
    }
    rig.shutdown();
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
fn guest_move_is_held_until_settled_then_exposes_only_the_moved_surface() {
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
    assert!(
        settled
            .blits
            .iter()
            .all(|blits| blits.surface == moved || !blits.clears),
        "unchanged surfaces must not be cleared"
    );
    assert!(
        settled
            .blits
            .iter()
            .all(|blits| blits.surface == moved || blits.ops.is_empty()),
        "unchanged surfaces must not receive blits"
    );
    rig.shutdown();
}

#[test]
fn fresh_damage_for_pending_geometry_applies_the_new_placement() {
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
fn focus_activation_click_is_queued_before_later_keys() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let surface = app_surface_id(42);
    let mut window = app_window(42, 100, 80, 400, 300);
    window.bundle = String::from("com.apple.TextEdit");
    window.app = String::from("TextEdit");
    rig.windows
        .send_snapshot(presentation_snapshot(1, vec![window], Some(501)));
    let initial = rig
        .backend
        .wait_present(T, |plan| placements_with_surface(plan, surface))
        .expect("initial plan");
    let placed = placement(&initial, surface).expect("placement");
    let visible = placed.visible_rect;

    let click_guest_x = visible.x + (visible.w / 2).max(90);
    let click_guest_y = visible.y + 10;
    let points = SurfacePoints {
        origin_x: visible.x,
        origin_y: visible.y,
        w: u32::try_from(visible.w).expect("width"),
        h: u32::try_from(visible.h).expect("height"),
    };
    let (expected_x, expected_y) = TabletMapper::map_local(
        points,
        f64::from(click_guest_x - visible.x),
        f64::from(click_guest_y - visible.y),
        points.w,
        points.h,
        Size { w: 1440, h: 900 },
    );

    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Focus { surface }));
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
    let events = qmp_events(&rig);
    let key_index = events
        .iter()
        .position(|event| *event == key_event("a", true))
        .expect("key event");
    let click_down = events[..key_index]
        .iter()
        .position(|event| *event == button_event("left", true));
    assert!(
        click_down.is_some(),
        "synthetic titlebar click must be queued before the key"
    );
    let click_down = click_down.expect("click index");
    assert!(
        events[..click_down].iter().any(|event| {
            event.get("type").and_then(|v| v.as_str()) == Some("abs")
                && event.pointer("/data/axis").and_then(|v| v.as_str()) == Some("x")
                && event.pointer("/data/value").and_then(|v| v.as_u64())
                    == Some(u64::from(expected_x))
        }),
        "click must point at the guest title band point"
    );
    assert!(events[..key_index].iter().any(|event| {
        event.get("type").and_then(|v| v.as_str()) == Some("abs")
            && event.pointer("/data/axis").and_then(|v| v.as_str()) == Some("y")
            && event.pointer("/data/value").and_then(|v| v.as_u64()) == Some(u64::from(expected_y))
    }));
    rig.shutdown();
}

#[test]
fn forwarded_click_cancels_standalone_focus_activation_click() {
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
    assert_eq!(left_down, 1, "only the forwarded click is sent");
    assert!(
        !events
            .iter()
            .any(|event| { event.get("type").and_then(|v| v.as_str()) == Some("abs") }),
        "cancelled activation must not emit a synthetic titlebar pointer move"
    );
    rig.shutdown();
}

#[test]
fn focus_on_hidden_or_tiny_surface_skips_activation_click() {
    let mut rig = Rig::start(FakeRfbAuth::VncNoCheck);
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
    let _ = hidden;
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        qmp_events(&rig)
            .iter()
            .all(|event| event.get("type").and_then(|v| v.as_str()) != Some("btn")),
        "hidden surface must not trigger an activation click"
    );
    rig.backend
        .send_event(PresentEvent::Input(HostInputEvent::Focus { surface: tiny }));
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        qmp_events(&rig)
            .iter()
            .all(|event| event.get("type").and_then(|v| v.as_str()) != Some("btn")),
        "tiny surface must not trigger an activation click"
    );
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
