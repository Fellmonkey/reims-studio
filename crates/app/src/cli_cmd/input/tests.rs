use std::time::Duration;

use super::{
    HeldKey, HeldLedger, ReleaseDisposition, ReleaseSendResult, button_command, key_event_command,
    lock_held_ledger,
};
use reims_core::prelude::KeymapConfig;
use serde_json::json;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

fn root() -> PathBuf {
    PathBuf::from("/tmp/reims-held-test")
}

#[test]
fn sweep_before_ttl_is_a_no_op_and_after_ttl_releases() {
    let t0 = Instant::now();
    let mut ledger = HeldLedger::new();
    let generation = ledger.note_down(&root(), "vm1", HeldKey::Key(String::from("ctrl")), t0);
    assert_eq!(generation, 1);
    let sent: Rc<RefCell<Vec<HeldKey>>> = Rc::new(RefCell::new(Vec::new()));
    let send = {
        let sent = Rc::clone(&sent);
        move |entry: &super::HeldEntry| {
            sent.borrow_mut().push(entry.key.clone());
            ReleaseSendResult::Ok
        }
    };
    let mut send = send;
    // One second before the deadline: nothing expires.
    let early = ledger.sweep_expired(t0 + Duration::from_secs(119), &mut send);
    assert!(early.is_empty(), "sweep before TTL must be a no-op");
    assert!(sent.borrow().is_empty());
    assert!(
        ledger
            .record("vm1", &HeldKey::Key(String::from("ctrl")))
            .is_some()
    );

    // At the deadline the entry expires and is released.
    let swept = ledger.sweep_expired(t0 + Duration::from_secs(120), &mut send);
    assert_eq!(swept.len(), 1);
    assert_eq!(swept[0].1, ReleaseDisposition::Released);
    assert_eq!(
        sent.borrow().clone(),
        vec![HeldKey::Key(String::from("ctrl"))]
    );
    assert!(
        ledger
            .record("vm1", &HeldKey::Key(String::from("ctrl")))
            .is_none(),
        "released entry leaves the ledger"
    );
}

#[test]
fn press_after_snapshot_blocks_the_stale_release() {
    let t0 = Instant::now();
    let mut ledger = HeldLedger::new();
    ledger.note_down(&root(), "vm1", HeldKey::Key(String::from("c")), t0);
    let snapshot = ledger.snapshot_expired(t0 + Duration::from_secs(121));
    assert_eq!(snapshot.len(), 1);
    // The client presses again after the snapshot was taken: the
    // generation moves on and the deadline re-arms.
    let later = t0 + Duration::from_secs(121);
    let generation = ledger.note_down(&root(), "vm1", HeldKey::Key(String::from("c")), later);
    assert_eq!(generation, 2);
    let sent: Rc<RefCell<Vec<HeldKey>>> = Rc::new(RefCell::new(Vec::new()));
    let send = {
        let sent = Rc::clone(&sent);
        move |entry: &super::HeldEntry| {
            sent.borrow_mut().push(entry.key.clone());
            ReleaseSendResult::Ok
        }
    };
    let mut send = send;
    let disposition = ledger.release_entry(&snapshot[0], later, &mut send);
    assert_eq!(disposition, ReleaseDisposition::Stale);
    assert!(sent.borrow().is_empty(), "a stale snapshot never sends");
    let record = ledger
        .record("vm1", &HeldKey::Key(String::from("c")))
        .expect("the new press survives the stale snapshot");
    assert_eq!(record.generation, 2);
    assert_eq!(record.deadline, later + Duration::from_secs(120));
}

#[test]
fn refused_release_rearms_for_thirty_seconds() {
    let t0 = Instant::now();
    let mut ledger = HeldLedger::new();
    ledger.note_down(&root(), "vm1", HeldKey::Button(String::from("left")), t0);
    let expired_at = t0 + Duration::from_secs(120);
    let mut refused = |_entry: &super::HeldEntry| {
        ReleaseSendResult::Operational(String::from("QMP error: {\"error\":{}}"))
    };
    let swept = ledger.sweep_expired(expired_at, &mut refused);
    assert_eq!(swept.len(), 1);
    assert_eq!(swept[0].1, ReleaseDisposition::Rearmed);
    let record = ledger
        .record("vm1", &HeldKey::Button(String::from("left")))
        .expect("a refused release stays in the ledger");
    assert_eq!(record.generation, 1);
    assert_eq!(record.deadline, expired_at + Duration::from_secs(30));

    // Not before the re-armed deadline, and then it releases.
    let sent: Rc<RefCell<Vec<HeldKey>>> = Rc::new(RefCell::new(Vec::new()));
    let send = {
        let sent = Rc::clone(&sent);
        move |entry: &super::HeldEntry| {
            sent.borrow_mut().push(entry.key.clone());
            ReleaseSendResult::Ok
        }
    };
    let mut send = send;
    assert!(
        ledger
            .sweep_expired(expired_at + Duration::from_secs(29), &mut send)
            .is_empty()
    );
    let swept = ledger.sweep_expired(expired_at + Duration::from_secs(30), &mut send);
    assert_eq!(swept.len(), 1);
    assert_eq!(swept[0].1, ReleaseDisposition::Released);
}

#[test]
fn unreachable_vm_forgets_the_record() {
    let t0 = Instant::now();
    let mut ledger = HeldLedger::new();
    ledger.note_down(&root(), "vm1", HeldKey::Key(String::from("esc")), t0);
    let mut unreachable = |_entry: &super::HeldEntry| {
        ReleaseSendResult::Unavailable(String::from("QMP read failed: connection refused"))
    };
    let swept = ledger.sweep_expired(t0 + Duration::from_secs(120), &mut unreachable);
    assert_eq!(swept.len(), 1);
    assert_eq!(swept[0].1, ReleaseDisposition::Forgotten);
    assert!(
        ledger
            .record("vm1", &HeldKey::Key(String::from("esc")))
            .is_none(),
        "an unreachable VM's entry is forgotten, not retried forever"
    );
}

#[test]
fn snapshot_selected_honours_the_filter_and_drops_missing_keys() {
    let t0 = Instant::now();
    let mut ledger = HeldLedger::new();
    ledger.note_down(&root(), "vm1", HeldKey::Key(String::from("ctrl")), t0);
    ledger.note_down(&root(), "vm1", HeldKey::Key(String::from("c")), t0);
    ledger.note_down(&root(), "vm1", HeldKey::Button(String::from("left")), t0);
    ledger.note_down(&root(), "vm2", HeldKey::Key(String::from("ctrl")), t0);

    let all_vm1 = ledger.snapshot_selected("vm1", None);
    assert_eq!(all_vm1.len(), 3, "vm2's press is not in vm1's release");

    let only_c = ledger.snapshot_selected(
        "vm1",
        Some(&[
            HeldKey::Key(String::from("c")),
            HeldKey::Key(String::from("x")),
        ]),
    );
    assert_eq!(
        only_c
            .iter()
            .map(|entry| entry.key.clone())
            .collect::<Vec<_>>(),
        vec![HeldKey::Key(String::from("c"))],
        "listed-but-not-held keys are absent, held ones keep caller order"
    );

    let nothing = ledger.snapshot_selected("vm1", Some(&[]));
    assert!(
        nothing.is_empty(),
        "an explicit empty selection selects nothing"
    );
}

#[test]
fn key_event_command_shape_round_trips_parse_key_chord() {
    for (chord, keymap) in [
        ("esc", KeymapConfig::raw()),
        ("ctrl+c", KeymapConfig::raw()),
        ("cmd+space", KeymapConfig::raw()),
        ("ctrl+alt+delete", KeymapConfig::macos()),
    ] {
        let qcodes = crate::qmp::parse_key_chord(chord, &keymap)
            .unwrap_or_else(|error| panic!("{chord} parses: {error}"));
        for qcode in &qcodes {
            for down in [true, false] {
                assert_eq!(
                    key_event_command(qcode, down),
                    json!({
                        "execute": "input-send-event",
                        "arguments": { "events": [
                            { "type": "key", "data": { "down": down, "key": { "type": "qcode", "data": qcode } } },
                        ] },
                    }),
                    "{chord} -> {qcode} down={down}"
                );
            }
        }
    }
    assert!(
        crate::qmp::parse_key_chord("ctrl++c", &KeymapConfig::raw()).is_err(),
        "an unusable chord is rejected before any key event is built"
    );
}

#[test]
fn button_command_covers_all_three_buttons_and_validates() {
    for button in ["left", "right", "middle"] {
        for down in [true, false] {
            assert_eq!(
                button_command(button, down).expect("a real button"),
                json!({
                    "execute": "input-send-event",
                    "arguments": { "events": [
                        { "type": "btn", "data": { "button": button, "down": down } },
                    ] },
                }),
                "{button} down={down}"
            );
        }
    }
    // Case and surrounding space normalize to the canonical name.
    assert_eq!(
        button_command(" Right ", true).expect("normalized"),
        json!({
            "execute": "input-send-event",
            "arguments": { "events": [
                { "type": "btn", "data": { "button": "right", "down": true } },
            ] },
        })
    );
    for bogus in ["", "fourth", "middle-button", "scroll", "left1"] {
        assert!(
            button_command(bogus, true).is_err(),
            "{bogus:?} must be rejected"
        );
    }
}

/// End to end over a fake QMP peer: `key_down_outcome` records the
/// press in the process-global held ledger and sends the down
/// event, `release_outcome` sends the matching up event and drops
/// the record, and a second `release` is a no-op (nothing held,
/// nothing sent). The VM name is unique to this test so the
/// global ledger cannot collide with parallel tests; the QMP
/// session lock serializes against the other fake-QMP tests.
#[test]
fn held_key_down_and_release_reach_the_fake_qmp_socket() {
    use super::{key_down_outcome, release_outcome};
    use crate::cli_cmd::Flags;

    let _session_lock = crate::qmp::lock_for_test();

    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    std::fs::write(
        root.join("settings.toml"),
        "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
    )
    .expect("settings");
    let vm = "held-fake-vm";
    let socket = crate::actions::ctl::qmp_socket_path(root, vm);
    if let Some(parent) = socket.parent() {
        std::fs::create_dir_all(parent).expect("socket dir");
    }
    let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("fake qmp listener");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server_stop = stop.clone();
    let server = std::thread::spawn(move || {
        crate::qmp::serve_fake_qmp_listener(listener, &server_stop, |request, _captured| {
            if request["execute"] == "input-send-event" {
                crate::qmp::FakeAction::Reply(serde_json::json!({ "return": {} }))
            } else {
                crate::qmp::FakeAction::AutoReply
            }
        })
    });

    // Press and hold `c`: down event on the wire, record in the ledger.
    let outcome = key_down_outcome(root, vm, &[String::from("c")], &Flags::default());
    assert_eq!(outcome.code, 0, "{}", outcome.human);
    assert_eq!(outcome.data["keys_down"], json!(["c"]));
    assert_eq!(
        lock_held_ledger()
            .record(vm, &HeldKey::Key(String::from("c")))
            .map(|record| record.generation),
        Some(1),
        "the press is recorded before/with its down event"
    );

    // Release everything held for the VM: the up event goes out
    // and the record leaves the ledger.
    let outcome = release_outcome(root, vm, &[], &Flags::default());
    assert_eq!(outcome.code, 0, "{}", outcome.human);
    assert_eq!(outcome.data["released"], 1, "{}", outcome.data);
    assert_eq!(outcome.data["keys"], json!(["c"]));
    assert!(
        lock_held_ledger()
            .record(vm, &HeldKey::Key(String::from("c")))
            .is_none(),
        "released entry leaves the ledger"
    );

    // A second release finds nothing held and sends nothing.
    let outcome = release_outcome(root, vm, &[], &Flags::default());
    assert_eq!(outcome.code, 0, "{}", outcome.human);
    assert_eq!(outcome.data["released"], 0, "{}", outcome.data);

    crate::qmp::invalidate_qmp_session();
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    crate::qmp::wake_fake_qmp_listener(&socket).expect("wake fake qmp listener");
    let (all_requests, _connections) = server.join().expect("fake qmp server");
    let _ = std::fs::remove_file(&socket);

    let events: Vec<serde_json::Value> = all_requests
        .into_iter()
        .filter(|request| request["execute"] == "input-send-event")
        .collect();
    assert_eq!(
        events.len(),
        2,
        "exactly the down and the up event reached the socket (the repeat release sent nothing): {events:?}"
    );
    for (request, down) in events.iter().zip([true, false]) {
        assert_eq!(
            request["arguments"]["events"],
            json!([
                { "type": "key", "data": { "down": down, "key": { "type": "qcode", "data": "c" } } },
            ]),
            "down={down} frame for c"
        );
    }
}

use super::{PastePoll, parse_paste_poll_body, wait_queued_paste};
use std::collections::VecDeque;

/// Scripted `paste-pending` answers.
type PendingScript = VecDeque<Result<PastePoll, String>>;

/// Scripted `paste-pending` answers plus call logs for the claim
/// and press effects. `presses` records `(seq, token)` pairs the
/// wait loop asked to press under.
struct FakeBridge {
    script: Rc<RefCell<PendingScript>>,
    fetches: Rc<RefCell<usize>>,
    claims: Rc<RefCell<Vec<(u64, String)>>>,
    presses: Rc<RefCell<Vec<(u64, String)>>>,
}

impl FakeBridge {
    fn new(script: Vec<Result<PastePoll, String>>) -> Self {
        Self {
            script: Rc::new(RefCell::new(script.into())),
            fetches: Rc::new(RefCell::new(0)),
            claims: Rc::new(RefCell::new(Vec::new())),
            presses: Rc::new(RefCell::new(Vec::new())),
        }
    }

    fn fetch_count(&self) -> usize {
        *self.fetches.borrow()
    }

    fn presses(&self) -> Vec<(u64, String)> {
        self.presses.borrow().clone()
    }
}

/// Runs the wait loop against `bridge` with a 1 ms poll interval and
/// a generous deadline (success paths exit on script logic, long
/// before it). The claim answer is fixed per test.
fn run_wait(
    bridge: &FakeBridge,
    claim_answer: Result<bool, String>,
    press_outcome: Result<(), String>,
) -> Result<(), String> {
    let script = Rc::clone(&bridge.script);
    let fetches = Rc::clone(&bridge.fetches);
    let mut fetch_pending = move || -> Result<PastePoll, String> {
        *fetches.borrow_mut() += 1;
        script
            .borrow_mut()
            .pop_front()
            .expect("fetch script exhausted: wait loop polled past the script")
    };
    let claims = Rc::clone(&bridge.claims);
    let claim_answer = claim_answer.clone();
    let mut try_claim = move |seq: u64, claim_token: &str| {
        claims.borrow_mut().push((seq, claim_token.to_owned()));
        claim_answer.clone()
    };
    let presses = Rc::clone(&bridge.presses);
    let mut press_and_confirm = move |seq: u64, claim_token: &str| {
        presses.borrow_mut().push((seq, claim_token.to_owned()));
        press_outcome.clone()
    };
    wait_queued_paste(
        Instant::now() + Duration::from_secs(30),
        Duration::from_millis(1),
        &mut fetch_pending,
        &mut try_claim,
        &mut press_and_confirm,
    )
}

#[test]
fn other_presser_done_is_success() {
    // Pending appears, our claim is refused (409: the GUI tick holds
    // it), then the pending clears: the GUI pressed and confirmed.
    // The extra scripted seq after the two empty polls proves the
    // loop exited on the second empty poll instead of polling on.
    let bridge = FakeBridge::new(vec![
        Ok(PastePoll::Pending(7)),
        Ok(PastePoll::Pending(7)),
        Ok(PastePoll::Empty),
        Ok(PastePoll::Empty),
        Ok(PastePoll::Pending(9)),
    ]);
    let outcome = run_wait(&bridge, Ok(false), Ok(()));
    assert_eq!(outcome, Ok(()));
    assert_eq!(bridge.fetch_count(), 4);
    assert!(bridge.presses().is_empty(), "we never pressed");
}

#[test]
fn single_empty_poll_does_not_finish() {
    // One empty poll between sightings (agent re-staging) must not
    // be mistaken for the other presser's done.
    let bridge = FakeBridge::new(vec![
        Ok(PastePoll::Pending(7)),
        Ok(PastePoll::Empty),
        Ok(PastePoll::Pending(7)),
        Ok(PastePoll::Empty),
        Ok(PastePoll::Empty),
    ]);
    let outcome = run_wait(&bridge, Ok(false), Ok(()));
    assert_eq!(outcome, Ok(()));
    assert_eq!(bridge.fetch_count(), 5);
    assert!(bridge.presses().is_empty(), "we never pressed");
}

#[test]
fn transport_error_does_not_count_as_empty() {
    // Failed reads between empty polls neither finish the wait nor
    // reset the streak: only genuine empty answers count.
    let bridge = FakeBridge::new(vec![
        Ok(PastePoll::Pending(7)),
        Err(String::from("connection reset")),
        Ok(PastePoll::Empty),
        Err(String::from("connection reset")),
        Ok(PastePoll::Empty),
    ]);
    let outcome = run_wait(&bridge, Ok(false), Ok(()));
    assert_eq!(outcome, Ok(()));
    assert_eq!(bridge.fetch_count(), 5);
    assert!(bridge.presses().is_empty(), "we never pressed");
}

#[test]
fn pending_never_appears_times_out() {
    // The agent never stages: the deadline error stands, and we
    // never claim or press anything.
    let bridge = FakeBridge::new(Vec::new());
    let fetches = Rc::clone(&bridge.fetches);
    let mut fetch_pending = move || -> Result<PastePoll, String> {
        *fetches.borrow_mut() += 1;
        Ok(PastePoll::Empty)
    };
    let claims = Rc::clone(&bridge.claims);
    let mut try_claim = |seq: u64, claim_token: &str| {
        claims.borrow_mut().push((seq, claim_token.to_owned()));
        Ok(true)
    };
    let presses = Rc::clone(&bridge.presses);
    let mut press_and_confirm = |seq: u64, claim_token: &str| {
        presses.borrow_mut().push((seq, claim_token.to_owned()));
        Ok(())
    };
    let outcome = wait_queued_paste(
        Instant::now() + Duration::from_millis(250),
        Duration::from_millis(20),
        &mut fetch_pending,
        &mut try_claim,
        &mut press_and_confirm,
    );
    let error = outcome.expect_err("a paste that never stages must time out");
    assert!(error.contains("timed out"), "unexpected error: {error}");
    assert!(bridge.claims.borrow().is_empty(), "never claimed");
    assert!(bridge.presses().is_empty(), "never pressed");
}

#[test]
fn our_claim_presses_once_under_our_token() {
    let bridge = FakeBridge::new(vec![Ok(PastePoll::Pending(3))]);
    let outcome = run_wait(&bridge, Ok(true), Ok(()));
    assert_eq!(outcome, Ok(()));
    let presses = bridge.presses();
    assert_eq!(presses.len(), 1, "pressed exactly once");
    let (seq, token) = &presses[0];
    assert_eq!(*seq, 3);
    assert!(!token.is_empty(), "press carries the claim token");
    assert_eq!(
        bridge.claims.borrow().clone(),
        presses,
        "claim and press share the token"
    );
}

#[test]
fn press_failure_propagates() {
    let bridge = FakeBridge::new(vec![Ok(PastePoll::Pending(5))]);
    let outcome = run_wait(&bridge, Ok(true), Err(String::from("QMP error: boom")));
    assert_eq!(outcome, Err(String::from("QMP error: boom")));
    assert_eq!(bridge.presses().len(), 1);
}

#[test]
fn done_marker_without_saw_pending_is_success() {
    // The regression this seam exists for: the GUI tick claimed,
    // pressed and confirmed the whole paste between two of this
    // waiter's polls, so pending was never seen (`saw_pending`
    // stays false). The bridge's `done:<seq>` marker is the only
    // evidence, and it must succeed at once — claim answer is
    // agreeable (`Ok(true)`) on purpose: the loop must not even
    // claim, let alone press.
    let bridge = FakeBridge::new(vec![Ok(PastePoll::Done(7)), Ok(PastePoll::Pending(9))]);
    let outcome = run_wait(&bridge, Ok(true), Ok(()));
    assert_eq!(outcome, Ok(()));
    assert_eq!(bridge.fetch_count(), 1, "exited on the first poll");
    assert!(bridge.claims.borrow().is_empty(), "never claimed");
    assert!(bridge.presses().is_empty(), "we never pressed");
}

#[test]
fn pending_then_done_marker_is_success() {
    // Pending seen, our claim refused (409), then the completion
    // marker instead of two empty polls: success on the marker
    // itself, without waiting out the empty streak.
    let bridge = FakeBridge::new(vec![
        Ok(PastePoll::Pending(7)),
        Ok(PastePoll::Done(7)),
        Ok(PastePoll::Pending(9)),
    ]);
    let outcome = run_wait(&bridge, Ok(false), Ok(()));
    assert_eq!(outcome, Ok(()));
    assert_eq!(bridge.fetch_count(), 2);
    assert!(bridge.presses().is_empty(), "we never pressed");
}

#[test]
fn pending_body_parses_all_three_shapes() {
    assert_eq!(parse_paste_poll_body(""), Ok(PastePoll::Empty));
    assert_eq!(parse_paste_poll_body("  \n"), Ok(PastePoll::Empty));
    assert_eq!(parse_paste_poll_body("7"), Ok(PastePoll::Pending(7)));
    assert_eq!(parse_paste_poll_body("done:7"), Ok(PastePoll::Done(7)));
    assert_eq!(parse_paste_poll_body(" done:42 "), Ok(PastePoll::Done(42)));
    // Malformed bodies are failed reads, never a cleared paste.
    for body in ["done:", "done:x", "done:0", "garbage", "7x"] {
        assert!(
            parse_paste_poll_body(body).is_err(),
            "{body:?} must not parse as a poll answer"
        );
    }
}
