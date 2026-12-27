//! Input, drag sink and present event tests.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use reims_guest_bridge::HostDragEvent as GuestDragEvent;
use reims_platform::present::{
    DragOutStatus, HostDragEvent as PlatformDragEvent, HostDragPhase as PlatformDragPhase,
    PresentEvent, PresentFault,
};
use reims_stream::input::{HostInputEvent, HostKey, PointerButton, SurfacePoints, TabletMapper};
use reims_stream::types::{Rect, Size};

use super::harness::{
    FakeRfbAuth, Rig, Setup, default_snapshot, demo_surface, placement, placements_with_surface,
    wait_until,
};
use crate::stream_engine::engine::{EngineEffect, convert_host_drag_event};

const T: Duration = Duration::from_secs(5);

fn qmp_input_events(rig: &Rig) -> Vec<serde_json::Value> {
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

fn wait_qmp_event(rig: &Rig, predicate: impl Fn(&serde_json::Value) -> bool) -> bool {
    wait_until(T, || qmp_input_events(rig).iter().any(&predicate))
}

fn key_event(qcode: &str, down: bool) -> serde_json::Value {
    serde_json::json!({
        "type": "key",
        "data": { "down": down, "key": { "type": "qcode", "data": qcode } },
    })
}

fn has_abs(events: &[serde_json::Value], x: u16, y: u16) -> bool {
    let has_x = events.iter().any(|event| {
        event.get("type").and_then(|value| value.as_str()) == Some("abs")
            && event.pointer("/data/axis").and_then(|value| value.as_str()) == Some("x")
            && event
                .pointer("/data/value")
                .and_then(|value| value.as_u64())
                == Some(u64::from(x))
    });
    let has_y = events.iter().any(|event| {
        event.get("type").and_then(|value| value.as_str()) == Some("abs")
            && event.pointer("/data/axis").and_then(|value| value.as_str()) == Some("y")
            && event
                .pointer("/data/value")
                .and_then(|value| value.as_u64())
                == Some(u64::from(y))
    });
    has_x && has_y
}

fn live_rig() -> (Rig, Rect) {
    let rig = Rig::start(FakeRfbAuth::VncNoCheck);
    rig.windows.send_snapshot(default_snapshot(1));
    let surface = demo_surface();
    let plan = rig
        .backend
        .wait_present(T, |plan| placements_with_surface(plan, surface))
        .expect("present plan");
    let placed = placement(&plan, surface).expect("placement");
    (rig, placed.visible_rect)
}

#[test]
fn input_key_pointer_wheel_and_focus_route_to_qmp_input_priority() {
    let (mut rig, visible_rect) = live_rig();
    let surface = demo_surface();
    let send = |event: HostInputEvent| {
        assert!(rig.backend.send_event(PresentEvent::Input(event)));
    };

    send(HostInputEvent::Key {
        surface,
        key: HostKey::A,
        down: true,
        repeat: false,
        text: Some('a'),
    });
    assert!(wait_qmp_event(&rig, |event| {
        event == &key_event("a", true)
    }));

    send(HostInputEvent::Key {
        surface,
        key: HostKey::ControlLeft,
        down: true,
        repeat: false,
        text: None,
    });
    assert!(
        wait_qmp_event(&rig, |event| event == &key_event("meta_l", true)),
        "smart modifiers map host Ctrl to guest Cmd"
    );
    send(HostInputEvent::Key {
        surface,
        key: HostKey::ControlLeft,
        down: false,
        repeat: false,
        text: None,
    });
    assert!(wait_qmp_event(&rig, |event| {
        event == &key_event("meta_l", false)
    }));

    let points = SurfacePoints {
        origin_x: visible_rect.x,
        origin_y: visible_rect.y,
        w: u32::try_from(visible_rect.w).expect("width"),
        h: u32::try_from(visible_rect.h).expect("height"),
    };
    let display = Size { w: 1440, h: 900 };
    let (expected_x, expected_y) = TabletMapper::map_local(points, 50.0, 40.0, 200, 100, display);
    assert!(expected_x > 0 && expected_y > 0);
    send(HostInputEvent::PointerMove {
        surface,
        x: 50.0,
        y: 40.0,
        surface_w: 200,
        surface_h: 100,
    });
    assert!(
        wait_until(T, || has_abs(
            &qmp_input_events(&rig),
            expected_x,
            expected_y
        )),
        "tablet coordinates {expected_x},{expected_y} must reach QMP"
    );

    send(HostInputEvent::PointerButton {
        surface,
        button: PointerButton::Left,
        down: true,
    });
    assert!(wait_qmp_event(&rig, |event| {
        event.get("type").and_then(|value| value.as_str()) == Some("btn")
            && event
                .pointer("/data/button")
                .and_then(|value| value.as_str())
                == Some("left")
            && event
                .pointer("/data/down")
                .and_then(|value| value.as_bool())
                == Some(true)
    }));

    send(HostInputEvent::Wheel {
        surface,
        dx: 0,
        dy: 2,
    });
    assert!(wait_until(T, || {
        qmp_input_events(&rig)
            .iter()
            .filter(|event| {
                event
                    .pointer("/data/button")
                    .and_then(|value| value.as_str())
                    == Some("wheel-up")
            })
            .count()
            >= 2
    }));

    let initial_revision = rig
        .backend
        .last_present()
        .expect("initial present")
        .revision;
    send(HostInputEvent::Focus { surface });
    rig.rfb.queue_update(0, 0, 4, 4, 0x44);
    let focused_plan = rig
        .backend
        .wait_present(T, |plan| {
            plan.revision > initial_revision && plan.focus_hint == Some(surface)
        })
        .expect("focus hint in next plan");
    assert_eq!(focused_plan.focus_hint, Some(surface));

    send(HostInputEvent::Key {
        surface,
        key: HostKey::B,
        down: true,
        repeat: false,
        text: Some('b'),
    });
    assert!(wait_qmp_event(&rig, |event| {
        event == &key_event("b", true)
    }));
    assert!(
        rig.backend
            .send_event(PresentEvent::SurfaceBlurred(surface))
    );
    assert!(wait_qmp_event(&rig, |event| {
        event == &key_event("a", false)
    }));
    assert!(wait_qmp_event(&rig, |event| {
        event == &key_event("b", false)
    }));
    rig.shutdown();
}

#[test]
fn closed_resize_moved_fault_and_drag_out_events_are_reported() {
    let (mut rig, _visible_rect) = live_rig();
    let surface = demo_surface();
    let initial_revision = rig
        .backend
        .last_present()
        .expect("initial present")
        .revision;

    assert!(rig.backend.send_event(PresentEvent::ClosedByUser(surface)));
    assert!(
        rig.wait_effect(T, |effect| matches!(
            effect,
            EngineEffect::ClosedByUser { surface: s } if *s == surface
        ))
        .is_some()
    );
    assert!(
        wait_until(T, || {
            rig.qmp
                .commands_named("input-send-event")
                .iter()
                .any(|command| {
                    let events = command
                        .pointer("/arguments/events")
                        .and_then(|value| value.as_array())
                        .cloned()
                        .unwrap_or_default();
                    events.contains(&key_event("meta_l", true))
                        && events.contains(&key_event("w", true))
                        && events.contains(&key_event("w", false))
                        && events.contains(&key_event("meta_l", false))
                })
        }),
        "best-effort Cmd+W close"
    );

    assert!(rig.backend.send_event(PresentEvent::ResizedByUser {
        surface,
        w: 500,
        h: 400,
        scale: 2.0,
    }));
    assert!(
        rig.wait_effect(T, |effect| matches!(
            effect,
            EngineEffect::GeometryChangedByUser { surface: s } if *s == surface
        ))
        .is_some()
    );
    let resized_plan = rig
        .backend
        .wait_present(T, |plan| plan.revision > initial_revision)
        .expect("present after resize");
    let placed = placement(&resized_plan, surface).expect("placement");
    assert_eq!(
        placed.visible_rect,
        Rect::new(100, 80, 400, 300),
        "guest bounds are reapplied without resize emulation"
    );
    assert!(
        resized_plan
            .blits
            .iter()
            .any(|blits| blits.surface == surface && !blits.ops.is_empty())
    );

    assert!(rig.backend.send_event(PresentEvent::MovedByUser {
        surface,
        x: 900,
        y: 900,
    }));
    assert!(
        rig.wait_effect(T, |effect| matches!(
            effect,
            EngineEffect::GeometryChangedByUser { surface: s } if *s == surface
        ))
        .is_some()
    );
    let moved_plan = rig
        .backend
        .wait_present(T, |plan| plan.revision > resized_plan.revision)
        .expect("present after move");
    assert_eq!(
        placement(&moved_plan, surface)
            .expect("placement")
            .visible_rect,
        Rect::new(100, 80, 400, 300)
    );

    assert!(
        rig.backend
            .send_event(PresentEvent::Fault(PresentFault::CursorFailed))
    );
    assert!(
        rig.wait_effect(T, |effect| matches!(
            effect,
            EngineEffect::Fault(PresentFault::CursorFailed)
        ))
        .is_some()
    );
    assert!(rig.backend.send_event(PresentEvent::DragOutFinished {
        request_id: 17,
        outcome: DragOutStatus::Dropped,
    }));
    assert!(
        rig.wait_effect(T, |effect| matches!(
            effect,
            EngineEffect::DragOutFinished {
                request_id: 17,
                outcome: DragOutStatus::Dropped
            }
        ))
        .is_some()
    );
    assert!(
        rig.wait_snapshot(T, |snapshot| snapshot.status
            == reims_stream::session_sm::SessionStatus::Connected)
            .is_some()
    );
    rig.shutdown();
}

fn enter_event() -> PlatformDragEvent {
    PlatformDragEvent {
        session: 7,
        phase: PlatformDragPhase::Enter,
        display_index: 0,
        norm_x: 0.25,
        norm_y: 0.75,
        in_image: true,
        paths: vec![String::from("C:\\file.txt")],
    }
}

#[test]
fn drag_sink_converts_platform_event_to_guest_event() {
    let captured: Arc<Mutex<Vec<GuestDragEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_capture = Arc::clone(&captured);
    let setup = Setup {
        drag_handler: Some(Box::new(move |event| {
            sink_capture
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(event);
            true
        })),
        ..Setup::default()
    };
    let mut rig = Rig::start_with(setup, FakeRfbAuth::VncNoCheck);
    let sink = rig
        .backend
        .drag_sink()
        .expect("backend received a DragSink");
    let valid = enter_event();
    assert!(sink(valid.clone()));
    {
        let events = captured
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(events.len(), 1);
        let event = &events[0];
        assert_eq!(event.session, 7);
        assert_eq!(event.phase, reims_guest_bridge::HostDragPhase::Enter);
        assert_eq!(event.display_index, 0);
        assert!((event.norm_x - 0.25).abs() < f64::EPSILON);
        assert!((event.norm_y - 0.75).abs() < f64::EPSILON);
        assert!(event.in_image);
        assert_eq!(event.paths, vec![String::from("C:\\file.txt")]);
        assert!(event.is_valid());
    }
    let converted = convert_host_drag_event(&valid);
    assert!(converted.is_valid());
    let mut invalid = valid.clone();
    invalid.session = 0;
    assert!(!sink(invalid), "invalid events are declined");
    assert_eq!(
        captured
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len(),
        1
    );
    let over = PlatformDragEvent {
        phase: PlatformDragPhase::Over,
        paths: Vec::new(),
        ..valid.clone()
    };
    let leave = PlatformDragEvent {
        phase: PlatformDragPhase::Leave,
        norm_x: 0.0,
        norm_y: 0.0,
        in_image: false,
        paths: Vec::new(),
        ..valid.clone()
    };
    let drop = PlatformDragEvent {
        phase: PlatformDragPhase::Drop,
        paths: Vec::new(),
        ..valid
    };
    assert_eq!(
        convert_host_drag_event(&over).phase,
        reims_guest_bridge::HostDragPhase::Over
    );
    assert_eq!(
        convert_host_drag_event(&leave).phase,
        reims_guest_bridge::HostDragPhase::Leave
    );
    assert_eq!(
        convert_host_drag_event(&drop).phase,
        reims_guest_bridge::HostDragPhase::Drop
    );
    rig.shutdown();

    let mut default_rig = Rig::start(FakeRfbAuth::VncNoCheck);
    let default_sink = default_rig
        .backend
        .drag_sink()
        .expect("default backend sink");
    assert!(!default_sink(enter_event()), "no handler declines drops");
    default_rig.shutdown();
}
