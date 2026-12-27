//! Priority ordering, anti-starvation, preview replacement and queue
//! admission/eviction tests.

use std::sync::Mutex;

use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::harness::{
    Action, TestServer, assert_pending, button_up_events, ctl, event_tags, expect_err, expect_id,
    expect_ok, key_up_events, move_events, request_ids, spawn_mux, wait_for, wait_ready,
    wheel_events,
};
use crate::stream_engine::qmp_mux::{
    CONTROL_QUEUE_CAPACITY, INPUT_QUEUE_CAPACITY, QmpMuxError, QmpPriority, QmpReply,
};

type ReplyReceiver = oneshot::Receiver<Result<QmpReply, QmpMuxError>>;

#[test]
fn input_control_preview_order_and_preview_suppression() {
    let _session = crate::qmp::lock_for_test();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let server = TestServer::new(move |command, _connection| {
        if command.pointer("/arguments/id").and_then(Value::as_u64) == Some(0) {
            wait.lock()
                .expect("gate lock")
                .recv()
                .expect("gate release");
        }
        Action::Auto
    });
    let mux = spawn_mux(&server);
    wait_ready(&mux);

    // Hold a Control command in flight, then enqueue in the order that a
    // naive FIFO would get wrong: Preview first, then Control, then Inputs.
    let mut blocker = mux.request(QmpPriority::Control, ctl(0));
    wait_for(|| server.log().entries().len() >= 2, "blocker in flight");
    let mut preview = mux.request(QmpPriority::Preview, ctl(4));
    let mut control = mux.request(QmpPriority::Control, ctl(3));
    let mut input_a = mux.request(QmpPriority::Input, ctl(1));
    let mut input_b = mux.request(QmpPriority::Input, ctl(2));
    assert_pending(&mut blocker);
    assert_pending(&mut preview);
    assert_pending(&mut control);
    assert_pending(&mut input_a);
    assert_pending(&mut input_b);

    release.send(()).expect("release gate");
    expect_id(&mut blocker, 0);
    expect_id(&mut input_a, 1);
    expect_id(&mut input_b, 2);
    expect_id(&mut control, 3);
    expect_id(&mut preview, 4);
    assert_eq!(server.log().ids(), [0, 1, 2, 3, 4]);
    mux.shutdown();
    server.stop();
}

#[test]
fn sixteen_consecutive_inputs_yield_one_waiting_control() {
    let _session = crate::qmp::lock_for_test();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let server = TestServer::new(move |command, _connection| {
        if command.pointer("/arguments/id").and_then(Value::as_u64) == Some(1000) {
            wait.lock()
                .expect("gate lock")
                .recv()
                .expect("gate release");
        }
        Action::Auto
    });
    let mux = spawn_mux(&server);
    wait_ready(&mux);

    let mut blocker = mux.request(QmpPriority::Control, ctl(1000));
    wait_for(|| server.log().entries().len() >= 2, "blocker in flight");
    let mut inputs = request_ids(&mux, QmpPriority::Input, 0..20_u64);
    let mut controls = request_ids(&mux, QmpPriority::Control, 100..102_u64);

    release.send(()).expect("release gate");
    expect_id(&mut blocker, 1000);
    for (index, receiver) in inputs.iter_mut().enumerate() {
        expect_id(receiver, index as u64);
    }
    for (index, receiver) in controls.iter_mut().enumerate() {
        expect_id(receiver, 100 + index as u64);
    }

    let expected: Vec<u64> = std::iter::once(1000)
        .chain(0..16_u64)
        .chain(std::iter::once(100))
        .chain(16..20_u64)
        .chain(std::iter::once(101))
        .collect();
    assert_eq!(server.log().ids(), expected);
    mux.shutdown();
    server.stop();
}

#[test]
fn preview_latest_wins_replaces_pending_preview() {
    let _session = crate::qmp::lock_for_test();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let server = TestServer::new(move |command, _connection| {
        if command.pointer("/arguments/id").and_then(Value::as_u64) == Some(0) {
            wait.lock()
                .expect("gate lock")
                .recv()
                .expect("gate release");
        }
        Action::Auto
    });
    let mux = spawn_mux(&server);
    wait_ready(&mux);

    let mut blocker = mux.request(QmpPriority::Control, ctl(0));
    wait_for(|| server.log().entries().len() >= 2, "blocker in flight");
    let mut first = mux.request(QmpPriority::Preview, ctl(1));
    let mut second = mux.request(QmpPriority::Preview, ctl(2));
    let mut latest = mux.request(QmpPriority::Preview, ctl(3));
    assert_eq!(expect_err(&mut first), QmpMuxError::Evicted);
    assert_eq!(expect_err(&mut second), QmpMuxError::Evicted);
    assert_pending(&mut latest);

    release.send(()).expect("release gate");
    expect_id(&mut blocker, 0);
    expect_id(&mut latest, 3);
    assert_eq!(server.log().ids(), [0, 3]);
    mux.shutdown();
    server.stop();
}

#[test]
fn in_flight_preview_yields_to_waiting_input_and_control_and_latest_wins() {
    let _session = crate::qmp::lock_for_test();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let server = TestServer::new(move |command, _connection| {
        if command.pointer("/arguments/id").and_then(Value::as_u64) == Some(10) {
            wait.lock()
                .expect("gate lock")
                .recv()
                .expect("gate release");
        }
        Action::Auto
    });
    let mux = spawn_mux(&server);
    wait_ready(&mux);

    // A Preview goes in flight and its reply is held by the fake server.
    let mut preview_one = mux.request(QmpPriority::Preview, ctl(10));
    wait_for(|| server.log().entries().len() >= 2, "preview in flight");

    // While that preview is in flight: a new preview replaces the pending
    // one, and Input + Control wait behind the in-flight preview.
    let mut preview_two = mux.request(QmpPriority::Preview, ctl(12));
    let mut preview_three = mux.request(QmpPriority::Preview, ctl(14));
    let mut input = mux.request(QmpPriority::Input, ctl(11));
    let mut control = mux.request(QmpPriority::Control, ctl(13));
    assert_eq!(expect_err(&mut preview_two), QmpMuxError::Evicted);
    assert_pending(&mut preview_three);
    assert_pending(&mut input);
    assert_pending(&mut control);

    release.send(()).expect("release gate");
    expect_id(&mut preview_one, 10);
    expect_id(&mut input, 11);
    expect_id(&mut control, 13);
    expect_id(&mut preview_three, 14);
    assert_eq!(server.log().ids(), [10, 11, 13, 14]);
    mux.shutdown();
    server.stop();
}

#[test]
fn input_overflow_evicts_oldest_movable_batch_and_keeps_protected_ones() {
    let _session = crate::qmp::lock_for_test();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let server = TestServer::new(move |command, _connection| {
        if command.pointer("/arguments/id").and_then(Value::as_u64) == Some(1000) {
            wait.lock()
                .expect("gate lock")
                .recv()
                .expect("gate release");
        }
        Action::Auto
    });
    let mux = spawn_mux(&server);
    wait_ready(&mux);

    let mut blocker = mux.request(QmpPriority::Control, ctl(1000));
    wait_for(|| server.log().entries().len() >= 2, "blocker in flight");

    // Queue layout (capacity 64):
    //   0: protected key-up, 1: movable move, 2: protected button-up,
    //   3: movable wheel, 4..=63: movable moves.
    let mut queued: Vec<ReplyReceiver> = vec![
        mux.input_events(key_up_events("f0")),
        mux.input_events(move_events(1)),
        mux.input_events(button_up_events("left")),
        mux.input_events(wheel_events("wheel-up")),
    ];
    queued.extend((4..=63_u16).map(|x| mux.input_events(move_events(x))));
    assert_eq!(queued.len(), INPUT_QUEUE_CAPACITY);

    // Four more batches arrive at the full queue. Each evicts the oldest
    // movable batch still queued (indices 1, 3, 4, 5); protected batches 0
    // and 2 stay.
    let mut added: Vec<ReplyReceiver> = vec![
        mux.input_events(move_events(100)),
        mux.input_events(key_up_events("f200")),
        mux.input_events(wheel_events("wheel-down")),
        mux.input_events(move_events(101)),
    ];
    for index in [1_usize, 3, 4, 5] {
        assert_eq!(
            expect_err(&mut queued[index]),
            QmpMuxError::Evicted,
            "queued batch {index}"
        );
    }
    for receiver in &mut added {
        assert_pending(receiver);
    }

    release.send(()).expect("release gate");
    expect_id(&mut blocker, 1000);
    for (index, receiver) in queued.iter_mut().enumerate() {
        if [1, 3, 4, 5].contains(&index) {
            continue;
        }
        expect_ok(receiver);
    }
    for receiver in &mut added {
        expect_ok(receiver);
    }

    let mut expected: Vec<String> =
        vec![String::from("key:f0:false"), String::from("btn:left:false")];
    expected.extend((6..=63_u16).map(|x| format!("move:{x}")));
    expected.push(String::from("move:100"));
    expected.push(String::from("key:f200:false"));
    expected.push(String::from("btn:wheel-down:true"));
    expected.push(String::from("move:101"));
    assert_eq!(event_tags(&server.log()), expected);

    mux.shutdown();
    server.stop();
}

#[test]
fn input_overflow_rejects_new_batches_when_every_queued_batch_is_protected() {
    let _session = crate::qmp::lock_for_test();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let server = TestServer::new(move |command, _connection| {
        if command.pointer("/arguments/id").and_then(Value::as_u64) == Some(1000) {
            wait.lock()
                .expect("gate lock")
                .recv()
                .expect("gate release");
        }
        Action::Auto
    });
    let mux = spawn_mux(&server);
    wait_ready(&mux);

    let mut blocker = mux.request(QmpPriority::Control, ctl(1000));
    wait_for(|| server.log().entries().len() >= 2, "blocker in flight");

    let mut queued: Vec<ReplyReceiver> = (0..INPUT_QUEUE_CAPACITY)
        .map(|index| mux.input_events(key_up_events(&format!("k{index}"))))
        .collect();
    // Nothing movable exists to evict, so both a protected and a movable new
    // batch are rejected instead of dropping a key-up.
    let mut extra_key = mux.input_events(key_up_events("extra"));
    let mut extra_move = mux.input_events(move_events(999));
    assert_eq!(expect_err(&mut extra_key), QmpMuxError::Busy);
    assert_eq!(expect_err(&mut extra_move), QmpMuxError::Busy);

    release.send(()).expect("release gate");
    expect_id(&mut blocker, 1000);
    for receiver in &mut queued {
        expect_ok(receiver);
    }
    let expected: Vec<String> = (0..INPUT_QUEUE_CAPACITY)
        .map(|index| format!("key:k{index}:false"))
        .collect();
    assert_eq!(event_tags(&server.log()), expected);

    mux.shutdown();
    server.stop();
}

#[test]
fn control_queue_rejects_overflow_with_busy_and_lifecycle_bypasses() {
    let _session = crate::qmp::lock_for_test();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let server = TestServer::new(move |command, _connection| {
        if command.pointer("/arguments/id").and_then(Value::as_u64) == Some(0) {
            wait.lock()
                .expect("gate lock")
                .recv()
                .expect("gate release");
        }
        Action::Auto
    });
    let mux = spawn_mux(&server);
    wait_ready(&mux);

    let mut blocker = mux.request(QmpPriority::Control, ctl(0));
    wait_for(|| server.log().entries().len() >= 2, "blocker in flight");
    let mut normal = request_ids(&mux, QmpPriority::Control, 1..=32_u64);
    assert_eq!(normal.len(), CONTROL_QUEUE_CAPACITY);

    // A 33rd regular Control command is rejected drop-new with Busy.
    let mut overflow = mux.request(QmpPriority::Control, ctl(33));
    assert_eq!(expect_err(&mut overflow), QmpMuxError::Busy);

    // A critical lifecycle command is admitted anyway and displaces the
    // oldest regular Control command, which reports Busy.
    let mut stop = mux.request(QmpPriority::Control, json!({ "execute": "stop" }));
    assert_eq!(expect_err(&mut normal[0]), QmpMuxError::Busy);

    release.send(()).expect("release gate");
    expect_id(&mut blocker, 0);
    for (offset, receiver) in normal.iter_mut().enumerate().skip(1) {
        expect_id(receiver, offset as u64 + 1);
    }
    let reply = expect_ok(&mut stop);
    assert_eq!(reply.value(), &json!({}));

    let commands = server.log().commands();
    let last = commands.last().expect("last command");
    assert_eq!(
        last.get("execute").and_then(Value::as_str),
        Some("stop"),
        "lifecycle command goes to the back of the Control FIFO"
    );
    let mut expected_ids = vec![0_u64];
    expected_ids.extend(2..=32_u64);
    assert_eq!(server.log().ids(), expected_ids);

    mux.shutdown();
    server.stop();
}
