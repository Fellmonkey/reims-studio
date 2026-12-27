use std::collections::BTreeSet;

use serde_json::json;

use super::*;

mod prop_tests;
mod tablet;

fn key(code: &str, down: bool) -> GuestInputEvent {
    GuestInputEvent::Key {
        qcode: code.to_owned(),
        down,
    }
}

fn button(button: PointerButton, down: bool) -> GuestInputEvent {
    GuestInputEvent::Button { button, down }
}

fn move_to(x: u16, y: u16) -> GuestInputEvent {
    GuestInputEvent::MoveAbs { x, y }
}

fn wheel_up() -> GuestInputEvent {
    GuestInputEvent::Wheel {
        up: true,
        right: false,
        down: false,
    }
}

fn batch(events: Vec<GuestInputEvent>) -> InputBatch {
    InputBatch { events }
}

#[test]
fn qmp_command_serialization() {
    let wheel_down = GuestInputEvent::Wheel {
        up: false,
        right: false,
        down: true,
    };
    let wheel_right = GuestInputEvent::Wheel {
        up: false,
        right: true,
        down: false,
    };
    let wheel_left = GuestInputEvent::Wheel {
        up: false,
        right: false,
        down: false,
    };
    let b = batch(vec![
        move_to(16_384, 8_192),
        key("meta_l", true),
        button(PointerButton::Right, false),
        wheel_up(),
        wheel_down,
        wheel_right,
        wheel_left,
    ]);
    let command = b.to_qmp_command().expect("qmp command");
    assert_eq!(
        command,
        json!({
            "execute": "input-send-event",
            "arguments": { "events": [
                { "type": "abs", "data": { "axis": "x", "value": 16_384 } },
                { "type": "abs", "data": { "axis": "y", "value": 8_192 } },
                { "type": "key", "data": { "down": true, "key": { "type": "qcode", "data": "meta_l" } } },
                { "type": "btn", "data": { "down": false, "button": "right" } },
                { "type": "btn", "data": { "down": true, "button": "wheel-up" } },
                { "type": "btn", "data": { "down": true, "button": "wheel-down" } },
                { "type": "btn", "data": { "down": true, "button": "wheel-right" } },
                { "type": "btn", "data": { "down": true, "button": "wheel-left" } },
            ] }
        })
    );
    assert_eq!(InputBatch::default().to_qmp_command(), None);
    assert_eq!(InputBatch::default().text(), None);
    let text_only = batch(vec![GuestInputEvent::Text {
        text: "hi".to_owned(),
    }]);
    assert_eq!(text_only.to_qmp_command(), None);
    assert_eq!(text_only.text(), Some("hi".to_owned()));
    let mixed = batch(vec![
        GuestInputEvent::Text {
            text: "a".to_owned(),
        },
        key("a", true),
        GuestInputEvent::Text {
            text: "b".to_owned(),
        },
    ]);
    assert_eq!(mixed.text(), Some("ab".to_owned()));
    let command = mixed.to_qmp_command().expect("qmp command");
    assert_eq!(
        command["arguments"]["events"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        batch(vec![button(PointerButton::Left, true)]).to_qmp_command(),
        Some(json!({
            "execute": "input-send-event",
            "arguments": { "events": [
                { "type": "btn", "data": { "down": true, "button": "left" } },
            ] }
        }))
    );
    assert_eq!(
        batch(vec![button(PointerButton::Middle, false)]).to_qmp_command(),
        Some(json!({
            "execute": "input-send-event",
            "arguments": { "events": [
                { "type": "btn", "data": { "down": false, "button": "middle" } },
            ] }
        }))
    );
}

#[test]
fn key_cadence_two_and_three_ms() {
    let mut b = InputBatcher::new(InputLimits::default());
    assert_eq!(b.next_due_ms(), None);
    assert!(b.push(key("a", true), 0));
    assert_eq!(b.next_due_ms(), Some(0));
    assert_eq!(b.drain_due(0), vec![batch(vec![key("a", true)])]);
    assert_eq!(b.drain_due(0), vec![]);
    assert_eq!(b.next_due_ms(), None);
    assert!(b.push(key("a", false), 1));
    assert_eq!(b.next_due_ms(), Some(2));
    assert_eq!(b.drain_due(1), vec![]);
    assert_eq!(b.drain_due(2), vec![batch(vec![key("a", false)])]);
    assert_eq!(b.next_due_ms(), None);
    assert!(b.is_empty());

    assert!(b.push(key("meta_l", true), 10));
    assert_eq!(b.drain_due(10), vec![batch(vec![key("meta_l", true)])]);
    assert_eq!(b.next_due_ms(), None);
    assert!(b.push(key("meta_l", false), 10));
    assert_eq!(b.next_due_ms(), Some(13));
    assert_eq!(b.drain_due(12), vec![]);
    assert_eq!(b.drain_due(13), vec![batch(vec![key("meta_l", false)])]);
    for extended in [
        "ctrl_r",
        "alt_r",
        "meta_r",
        "insert",
        "delete",
        "home",
        "end",
        "pgup",
        "pgdn",
        "left",
        "right",
        "up",
        "down",
        "kp_divide",
    ] {
        assert!(is_extended_qcode(extended), "{extended}");
    }
    assert!(!is_extended_qcode("shift"));
    assert!(!is_extended_qcode("a"));
}

#[test]
fn key_sequence_waits_between_transitions() {
    let mut b = InputBatcher::new(InputLimits::default());
    for event in [
        key("meta_l", true),
        key("c", true),
        key("c", false),
        key("meta_l", false),
    ] {
        assert!(b.push(event, 0));
    }
    assert_eq!(b.drain_due(0), vec![batch(vec![key("meta_l", true)])]);
    assert_eq!(b.next_due_ms(), Some(3));
    assert_eq!(b.drain_due(2), vec![]);
    assert_eq!(b.drain_due(3), vec![batch(vec![key("c", true)])]);
    assert_eq!(b.drain_due(4), vec![]);
    assert_eq!(b.drain_due(5), vec![batch(vec![key("c", false)])]);
    assert_eq!(b.drain_due(6), vec![]);
    assert_eq!(b.drain_due(7), vec![batch(vec![key("meta_l", false)])]);
    assert!(b.is_empty());
    assert!(b.held().keys.is_empty());
}

#[test]
fn button_cadence_keeps_press_and_release_apart() {
    let mut b = InputBatcher::new(InputLimits::default());
    assert!(b.push(button(PointerButton::Left, true), 0));
    assert!(b.push(button(PointerButton::Left, false), 0));
    assert_eq!(
        b.drain_due(0),
        vec![batch(vec![button(PointerButton::Left, true)])]
    );
    assert_eq!(b.next_due_ms(), Some(3));
    assert_eq!(b.drain_due(2), vec![]);
    assert_eq!(
        b.drain_due(3),
        vec![batch(vec![button(PointerButton::Left, false)])]
    );
    assert!(b.is_empty());
    assert_eq!(b.held().buttons, [false; 3]);
}

#[test]
fn keyboard_and_pointer_dues_are_independent() {
    let mut b = InputBatcher::new(InputLimits::default());
    assert!(b.push(key("a", true), 0));
    assert!(b.push(button(PointerButton::Left, true), 0));
    assert!(b.push(button(PointerButton::Left, false), 0));
    assert!(b.push(key("a", false), 0));
    assert_eq!(
        b.drain_due(0),
        vec![
            batch(vec![key("a", true)]),
            batch(vec![button(PointerButton::Left, true)]),
        ]
    );
    assert_eq!(b.next_due_ms(), Some(3));
    assert_eq!(b.drain_due(2), vec![]);
    assert_eq!(
        b.drain_due(3),
        vec![
            batch(vec![button(PointerButton::Left, false)]),
            batch(vec![key("a", false)]),
        ]
    );
    assert!(b.is_empty());
}

#[test]
fn wheel_is_one_notch_per_batch_and_attaches_preceding_move() {
    let mut b = InputBatcher::new(InputLimits::default());
    assert!(b.push(move_to(1, 2), 0));
    for _ in 0..3 {
        assert!(b.push(wheel_up(), 0));
    }
    assert_eq!(b.drain_due(0), vec![batch(vec![move_to(1, 2), wheel_up()])]);
    assert_eq!(b.next_due_ms(), Some(4));
    assert_eq!(b.drain_due(3), vec![]);
    assert_eq!(b.drain_due(4), vec![batch(vec![wheel_up()])]);
    assert_eq!(b.drain_due(7), vec![]);
    assert_eq!(b.drain_due(8), vec![batch(vec![wheel_up()])]);
    assert!(b.is_empty());
}

#[test]
fn wheel_and_keyboard_respect_each_others_due() {
    let mut b = InputBatcher::new(InputLimits::default());
    assert!(b.push(key("shift", true), 0));
    assert_eq!(b.drain_due(0), vec![batch(vec![key("shift", true)])]);
    assert!(b.push(wheel_up(), 0));
    assert_eq!(b.next_due_ms(), Some(2));
    assert_eq!(b.drain_due(1), vec![]);
    assert_eq!(b.drain_due(2), vec![batch(vec![wheel_up()])]);
    assert!(b.push(key("shift", false), 2));
    assert_eq!(b.next_due_ms(), Some(6));
    assert_eq!(b.drain_due(5), vec![]);
    assert_eq!(b.drain_due(6), vec![batch(vec![key("shift", false)])]);
    assert!(b.is_empty());
}

#[test]
fn moves_coalesce_and_split_batches() {
    let mut b = InputBatcher::new(InputLimits::default());
    assert!(b.push(move_to(1, 1), 0));
    assert!(b.push(move_to(2, 2), 0));
    assert!(b.push(move_to(3, 3), 0));
    assert_eq!(b.drain_due(0), vec![batch(vec![move_to(3, 3)])]);
    assert!(b.is_empty());

    assert!(b.push(move_to(4, 4), 0));
    assert!(b.push(key("a", true), 0));
    assert!(b.push(move_to(5, 5), 0));
    assert!(b.push(key("a", false), 0));
    assert_eq!(
        b.drain_due(10),
        vec![batch(vec![move_to(4, 4), key("a", true)])]
    );
    assert_eq!(b.next_due_ms(), Some(12));
    assert_eq!(b.drain_due(11), vec![]);
    assert_eq!(
        b.drain_due(12),
        vec![batch(vec![move_to(5, 5), key("a", false)])]
    );
    assert!(b.is_empty());
}

#[test]
fn held_state_and_idempotent_transitions() {
    let mut b = InputBatcher::new(InputLimits::default());
    assert!(b.push(key("meta_l", true), 0));
    assert!(!b.push(key("meta_l", true), 0));
    assert!(!b.push(key("shift", false), 0));
    assert!(b.push(key("a", true), 0));
    assert!(b.push(button(PointerButton::Right, true), 0));
    assert!(!b.push(button(PointerButton::Right, true), 0));
    assert!(!b.push(button(PointerButton::Left, false), 0));
    assert!(b.push(button(PointerButton::Left, true), 0));
    let held = b.held();
    assert_eq!(
        held.keys,
        BTreeSet::from(["a".to_owned(), "meta_l".to_owned()])
    );
    assert_eq!(held.buttons, [true, true, false]);
    assert!(b.push(key("a", false), 0));
    assert!(!b.push(key("a", false), 0));
    assert!(b.push(button(PointerButton::Left, false), 0));
    let held = b.held();
    assert_eq!(held.keys, BTreeSet::from(["meta_l".to_owned()]));
    assert_eq!(held.buttons, [false, true, false]);
    assert!(!b.is_empty());
}

#[test]
fn text_queue_is_separate_bounded_and_truncated() {
    let limits = InputLimits {
        max_text_chars: 5,
        ..InputLimits::default()
    };
    let mut b = InputBatcher::new(limits);
    assert!(b.push(
        GuestInputEvent::Text {
            text: "abc".to_owned()
        },
        0
    ));
    assert!(!b.push(
        GuestInputEvent::Text {
            text: "def".to_owned()
        },
        0
    ));
    assert!(!b.push(
        GuestInputEvent::Text {
            text: String::new()
        },
        0
    ));
    assert!(!b.push(
        GuestInputEvent::Text {
            text: "x".to_owned()
        },
        0
    ));
    assert!(b.push(key("a", true), 0));
    let batches = b.drain_due(0);
    assert_eq!(
        batches,
        vec![
            batch(vec![key("a", true)]),
            batch(vec![GuestInputEvent::Text {
                text: "abcde".to_owned()
            }]),
        ]
    );
    assert_eq!(batches[1].to_qmp_command(), None);
    assert_eq!(batches[1].text(), Some("abcde".to_owned()));
    assert_eq!(b.drain_due(0), vec![]);
    assert!(b.is_empty());
    assert!(b.push(
        GuestInputEvent::Text {
            text: "z".to_owned()
        },
        0
    ));
    assert_eq!(b.next_due_ms(), Some(0));
    assert_eq!(
        b.drain_due(0),
        vec![batch(vec![GuestInputEvent::Text {
            text: "z".to_owned()
        }])]
    );
    assert!(b.is_empty());
}

#[test]
fn overflow_drops_presses_and_keeps_releases() {
    let limits = InputLimits {
        queue_cap: 3,
        ..InputLimits::default()
    };
    let mut b = InputBatcher::new(limits);
    assert!(b.push(move_to(1, 1), 0));
    assert!(b.push(move_to(2, 2), 0));
    assert_eq!(b.queue.len(), 1);
    assert!(b.push(key("a", true), 0));
    assert!(b.push(key("b", true), 0));
    assert_eq!(b.queue.len(), 3);
    assert!(!b.push(key("c", true), 0));
    assert!(b.push(move_to(7, 7), 0));
    assert_eq!(b.queue.len(), 3);
    assert!(
        b.queue
            .iter()
            .any(|event| matches!(event, GuestInputEvent::MoveAbs { x: 7, y: 7 }))
    );
    assert!(!b.held().keys.contains("c"));
    assert!(b.push(key("a", false), 0));
    assert_eq!(b.queue.len(), 3);
    assert_eq!(b.held().keys, BTreeSet::from(["b".to_owned()]));
    assert!(
        b.queue
            .iter()
            .all(|event| !matches!(event, GuestInputEvent::MoveAbs { .. }))
    );

    let mut b = InputBatcher::new(limits);
    assert!(b.push(move_to(1, 1), 0));
    assert!(b.push(wheel_up(), 0));
    assert!(b.push(wheel_up(), 0));
    assert_eq!(b.queue.len(), 3);
    assert!(b.push(move_to(9, 9), 0));
    assert_eq!(b.queue.len(), 3);
    assert!(matches!(
        b.queue.back(),
        Some(GuestInputEvent::MoveAbs { x: 9, y: 9 })
    ));
    assert!(
        b.queue
            .iter()
            .filter(|event| matches!(event, GuestInputEvent::MoveAbs { .. }))
            .count()
            == 1
    );
    assert!(!b.push(wheel_up(), 0));

    let mut small = InputBatcher::new(InputLimits {
        queue_cap: 2,
        ..InputLimits::default()
    });
    assert!(small.push(button(PointerButton::Left, true), 0));
    assert!(small.push(button(PointerButton::Right, true), 0));
    assert!(!small.push(key("c", true), 0));
    assert!(small.push(button(PointerButton::Left, false), 0));
    assert_eq!(small.queue.len(), 2);
    assert_eq!(small.held().buttons, [false, true, false]);
    assert!(!small.push(key("a", true), 0));
    assert!(small.push(button(PointerButton::Right, false), 0));
    assert_eq!(small.queue.len(), 2);
    assert_eq!(small.held().buttons, [false; 3]);
    assert!(small.held().keys.is_empty());
}

#[test]
fn release_all_orders_buttons_first_then_sorted_keys() {
    let mut b = InputBatcher::new(InputLimits::default());
    for event in [
        key("a", true),
        key("b", true),
        button(PointerButton::Left, true),
        button(PointerButton::Right, true),
    ] {
        assert!(b.push(event, 0));
    }
    assert_eq!(b.drain_due(10), vec![batch(vec![key("a", true)])]);
    assert_eq!(
        b.drain_due(12),
        vec![
            batch(vec![key("b", true)]),
            batch(vec![button(PointerButton::Left, true)]),
        ]
    );
    assert_eq!(
        b.drain_due(15),
        vec![batch(vec![button(PointerButton::Right, true)])]
    );
    assert!(b.push(move_to(9, 9), 15));

    assert!(b.release_all(15).is_empty());
    assert!(b.held().keys.is_empty());
    assert_eq!(b.held().buttons, [false; 3]);
    assert_eq!(
        b.drain_due(18),
        vec![batch(vec![button(PointerButton::Left, false)])]
    );
    assert_eq!(
        b.drain_due(21),
        vec![
            batch(vec![button(PointerButton::Right, false)]),
            batch(vec![key("a", false)]),
        ]
    );
    assert_eq!(
        b.drain_due(23),
        vec![batch(vec![key("b", false)]), batch(vec![move_to(9, 9)])]
    );
    assert!(b.is_empty());
    assert!(b.release_all(30).is_empty());
}

#[test]
fn release_all_cancels_queued_press_and_never_drops_releases() {
    let mut b = InputBatcher::new(InputLimits::default());
    assert!(b.push(key("a", true), 0));
    assert_eq!(b.release_all(0), vec![batch(vec![key("a", false)])]);
    assert!(b.is_empty());

    let limits = InputLimits {
        queue_cap: 2,
        ..InputLimits::default()
    };
    let mut full = InputBatcher::new(limits);
    assert!(full.push(key("a", true), 0));
    assert_eq!(full.drain_due(0), vec![batch(vec![key("a", true)])]);
    assert!(full.push(move_to(1, 1), 0));
    assert!(full.push(wheel_up(), 0));
    assert_eq!(full.queue.len(), 2);
    let batches = full.release_all(10);
    assert_eq!(batches, vec![batch(vec![key("a", false)])]);
    assert!(full.held().keys.is_empty());
    assert_eq!(full.drain_due(10), vec![]);
    assert_eq!(full.drain_due(100), vec![batch(vec![wheel_up()])]);
    assert!(full.is_empty());
    assert!(full.push(key("b", true), 100));
    assert!(full.push(key("b", false), 100));
    assert_eq!(full.held().keys, BTreeSet::new());
}
