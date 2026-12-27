use std::collections::BTreeSet;

use proptest::prelude::*;

use super::*;

const QCODES: [&str; 7] = ["a", "b", "c", "meta_l", "shift", "ret", "kp_divide"];

#[derive(Debug, Clone)]
enum Op {
    Key { idx: u8, down: bool },
    Button { idx: u8, down: bool },
    Move { x: u16, y: u16 },
    Wheel { up: bool, right: bool, down: bool },
    Text { ch: char },
    Advance { delta: u64 },
    ReleaseAll,
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0_u8..7, any::<bool>()).prop_map(|(idx, down)| Op::Key { idx, down }),
        (0_u8..3, any::<bool>()).prop_map(|(idx, down)| Op::Button { idx, down }),
        (0_u16..=32_767, 0_u16..=32_767).prop_map(|(x, y)| Op::Move { x, y }),
        (any::<bool>(), any::<bool>(), any::<bool>()).prop_map(|(up, right, down)| Op::Wheel {
            up,
            right,
            down
        }),
        prop::char::range('a', 'z').prop_map(|ch| Op::Text { ch }),
        (0_u64..=6000).prop_map(|delta| Op::Advance { delta }),
        Just(Op::ReleaseAll),
    ]
}

struct GuestModel {
    now: u64,
    key_due: u64,
    pointer_due: u64,
    wheel_due: u64,
    keys: BTreeSet<String>,
    buttons: [bool; 3],
}

impl GuestModel {
    fn apply(
        &mut self,
        batches: Vec<InputBatch>,
        limits: &InputLimits,
    ) -> Result<(), TestCaseError> {
        for batch in batches {
            prop_assert!(!batch.events.is_empty());
            prop_assert!(batch.events.len() <= limits.max_events_per_batch);
            if batch
                .events
                .iter()
                .any(|event| matches!(event, GuestInputEvent::Text { .. }))
            {
                let all_text = batch
                    .events
                    .iter()
                    .all(|event| matches!(event, GuestInputEvent::Text { .. }));
                prop_assert!(all_text);
                prop_assert!(batch.to_qmp_command().is_none());
                let text = batch.text().unwrap_or_default();
                prop_assert!(!text.is_empty());
                prop_assert!(text.chars().count() <= limits.max_text_chars);
                continue;
            }
            prop_assert!(batch.to_qmp_command().is_some());
            let moves = batch
                .events
                .iter()
                .filter(|event| matches!(event, GuestInputEvent::MoveAbs { .. }))
                .count();
            prop_assert!(moves <= 1);
            if moves == 1 {
                let move_is_first = matches!(batch.events[0], GuestInputEvent::MoveAbs { .. });
                prop_assert!(move_is_first);
            }
            let non_moves: Vec<&GuestInputEvent> = batch
                .events
                .iter()
                .filter(|event| !matches!(event, GuestInputEvent::MoveAbs { .. }))
                .collect();
            prop_assert!(non_moves.len() <= 1);
            let Some(event) = non_moves.first() else {
                continue;
            };
            match event {
                GuestInputEvent::Key { qcode, down } => {
                    let required = self.key_due.max(self.wheel_due);
                    prop_assert!(self.now >= required);
                    let gap = if is_extended_qcode(qcode) { 3 } else { 2 };
                    self.key_due = self.now + gap;
                    if *down {
                        self.keys.insert(qcode.clone());
                    } else {
                        self.keys.remove(qcode);
                    }
                }
                GuestInputEvent::Button { button, down } => {
                    prop_assert!(self.now >= self.pointer_due);
                    self.pointer_due = self.now + 3;
                    self.buttons[button.index()] = *down;
                }
                GuestInputEvent::Wheel { .. } => {
                    let required = self.pointer_due.max(self.key_due);
                    prop_assert!(self.now >= required);
                    self.pointer_due = self.now + 4;
                    self.wheel_due = self.now + 4;
                }
                GuestInputEvent::MoveAbs { .. } | GuestInputEvent::Text { .. } => {
                    prop_assert!(false, "unexpected event in a QMP batch");
                }
            }
        }
        Ok(())
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn batcher_preserves_cadence_order_and_no_stuck_inputs(
        ops in prop::collection::vec(op_strategy(), 0..140)
    ) {
        let limits = InputLimits {
            queue_cap: 16,
            max_text_chars: 8,
            max_events_per_batch: 4,
        };
        let mut batcher = InputBatcher::new(limits);
        let mut model = GuestModel {
            now: 0,
            key_due: 0,
            pointer_due: 0,
            wheel_due: 0,
            keys: BTreeSet::new(),
            buttons: [false; 3],
        };
        for op in ops {
            match op {
                Op::Key { idx, down } => {
                    let qcode = QCODES[usize::from(idx % 7)];
                    let was_held = batcher.held().keys.contains(qcode);
                    let accepted = batcher.push(key(qcode, down), model.now);
                    if down {
                        if was_held {
                            prop_assert!(!accepted, "duplicate press must be ignored");
                        }
                    } else if was_held {
                        prop_assert!(accepted, "release of a held key must never be dropped");
                    } else {
                        prop_assert!(!accepted, "release without press must be ignored");
                    }
                    prop_assert!(batcher.queue.len() <= limits.queue_cap);
                }
                Op::Button { idx, down } => {
                    let button_kind = match idx % 3 {
                        0 => PointerButton::Left,
                        1 => PointerButton::Right,
                        _ => PointerButton::Middle,
                    };
                    let was_held = batcher.held().buttons[button_kind.index()];
                    let accepted = batcher.push(button(button_kind, down), model.now);
                    if down {
                        if was_held {
                            prop_assert!(!accepted);
                        }
                    } else if was_held {
                        prop_assert!(accepted, "release of a held button must never be dropped");
                    } else {
                        prop_assert!(!accepted);
                    }
                    prop_assert!(batcher.queue.len() <= limits.queue_cap);
                }
                Op::Move { x, y } => {
                    let _ = batcher.push(move_to(x, y), model.now);
                    prop_assert!(batcher.queue.len() <= limits.queue_cap);
                }
                Op::Wheel { up, right, down } => {
                    let _ = batcher.push(
                        GuestInputEvent::Wheel { up, right, down },
                        model.now,
                    );
                    prop_assert!(batcher.queue.len() <= limits.queue_cap);
                }
                Op::Text { ch } => {
                    let before = batcher.text.chars().count();
                    let accepted = batcher.push(
                        GuestInputEvent::Text { text: ch.to_string() },
                        model.now,
                    );
                    let after = batcher.text.chars().count();
                    prop_assert!(after <= limits.max_text_chars);
                    if accepted {
                        prop_assert_eq!(after, before + 1);
                    } else {
                        prop_assert_eq!(after, before.min(limits.max_text_chars));
                    }
                }
                Op::Advance { delta } => {
                    model.now = model.now.saturating_add(delta);
                    let batches = batcher.drain_due(model.now);
                    model.apply(batches, &limits)?;
                    prop_assert!(batcher.next_due_ms().is_none_or(|due| due > model.now));
                }
                Op::ReleaseAll => {
                    let batches = batcher.release_all(model.now);
                    model.apply(batches, &limits)?;
                    prop_assert!(batcher.held().keys.is_empty());
                    prop_assert_eq!(batcher.held().buttons, [false; 3]);
                    prop_assert!(batcher.next_due_ms().is_none_or(|due| due > model.now));
                }
            }
        }
        let batches = batcher.release_all(model.now);
        model.apply(batches, &limits)?;
        for _ in 0..256 {
            model.now = model.now.saturating_add(10);
            let batches = batcher.drain_due(model.now);
            model.apply(batches, &limits)?;
            if batcher.is_empty() {
                break;
            }
        }
        prop_assert!(batcher.is_empty());
        prop_assert!(model.keys.is_empty());
        prop_assert_eq!(model.buttons, [false; 3]);
        prop_assert!(batcher.held().keys.is_empty());
        prop_assert_eq!(batcher.held().buttons, [false; 3]);
    }
}
