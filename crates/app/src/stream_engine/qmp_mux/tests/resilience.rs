//! State transitions, handshake, timeouts, reconnect, shutdown, error
//! replies and concurrent-request tests for the multiplexer.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::harness::{
    Action, TestServer, assert_pending, ctl, event_tags, expect_err, expect_id, expect_ok,
    lifecycle, move_events, spawn_mux, test_config, wait_for, wait_ready,
};
use crate::stream_engine::qmp_mux::{QmpMux, QmpMuxError, QmpMuxState, QmpPriority};

#[test]
fn state_reports_handshaking_then_ready_and_disconnected_after_shutdown() {
    let _session = crate::qmp::lock_for_test();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let server = TestServer::new(move |command, _connection| {
        if command.get("execute").and_then(Value::as_str) == Some("qmp_capabilities") {
            wait.lock()
                .expect("gate lock")
                .recv()
                .expect("gate release");
        }
        Action::Auto
    });
    let mux =
        QmpMux::spawn_with(server.socket().to_path_buf(), test_config()).expect("spawn QMP mux");
    wait_for(
        || mux.state() == QmpMuxState::Handshaking,
        "Handshaking state",
    );
    assert_eq!(mux.state(), QmpMuxState::Handshaking);

    release.send(()).expect("release handshake");
    wait_ready(&mux);
    let mut request = mux.request(QmpPriority::Control, ctl(1));
    expect_id(&mut request, 1);

    mux.shutdown();
    assert_eq!(mux.state(), QmpMuxState::Disconnected);
    server.stop();
}

#[test]
fn inflight_command_fails_with_disconnected_and_is_not_resent_on_reconnect() {
    let _session = crate::qmp::lock_for_test();
    let server = TestServer::new(|command, _connection| {
        if command.pointer("/arguments/id").and_then(Value::as_u64) == Some(1) {
            Action::Close
        } else {
            Action::Auto
        }
    });
    let mut config = test_config();
    config.reconnect_min = Duration::from_millis(200);
    config.reconnect_max = Duration::from_millis(400);
    let mux = QmpMux::spawn_with(server.socket().to_path_buf(), config).expect("spawn QMP mux");
    wait_ready(&mux);

    let mut dropped = mux.request(QmpPriority::Control, ctl(1));
    assert_eq!(expect_err(&mut dropped), QmpMuxError::Disconnected);
    assert_eq!(mux.state(), QmpMuxState::Disconnected);

    // Enqueued while disconnected/backoff: it waits for the reconnect and is
    // sent after a fresh qmp_capabilities handshake.
    let mut after = mux.request(QmpPriority::Control, ctl(2));
    wait_ready(&mux);
    expect_id(&mut after, 2);

    let log = server.log();
    assert_eq!(log.connections, 2);
    let entries = log.entries();
    let capabilities = json!({ "execute": "qmp_capabilities" });
    let on_connection = |connection: usize| -> Vec<Value> {
        entries
            .iter()
            .filter(|(number, _)| *number == connection)
            .map(|(_, command)| command.clone())
            .collect()
    };
    assert_eq!(on_connection(1), vec![capabilities.clone(), ctl(1)]);
    assert_eq!(on_connection(2), vec![capabilities, ctl(2)]);
    drop(log);

    mux.shutdown();
    server.stop();
}

#[test]
fn initial_connection_failures_retry_until_the_socket_appears() {
    let _session = crate::qmp::lock_for_test();
    let directory = tempfile::tempdir().expect("tempdir");
    let socket = directory.path().join("qmp.sock");
    let mut config = test_config();
    config.reconnect_min = Duration::from_millis(30);
    config.reconnect_max = Duration::from_millis(60);
    let mux = QmpMux::spawn_with(socket.clone(), config).expect("spawn QMP mux");
    wait_for(
        || mux.state() == QmpMuxState::Disconnected,
        "Disconnected before the socket exists",
    );
    // Let several failed attempts run their backoff; the actor stays alive.
    std::thread::sleep(Duration::from_millis(120));
    assert_ne!(mux.state(), QmpMuxState::Ready);

    let server = TestServer::bind_at(socket, |_, _| Action::Auto);
    wait_ready(&mux);
    let mut request = mux.request(QmpPriority::Control, ctl(7));
    expect_id(&mut request, 7);
    assert_eq!(server.log().connections, 1);
    assert_eq!(server.log().ids(), [7]);

    mux.shutdown();
    server.stop();
}

#[test]
fn command_timeout_drops_the_connection_and_reconnects_without_resending() {
    let _session = crate::qmp::lock_for_test();
    let server = TestServer::new(|command, _connection| {
        if command.pointer("/arguments/id").and_then(Value::as_u64) == Some(1) {
            std::thread::sleep(Duration::from_millis(300));
        }
        Action::Auto
    });
    let mut config = test_config();
    config.command_timeout = Duration::from_millis(120);
    let mux = QmpMux::spawn_with(server.socket().to_path_buf(), config).expect("spawn QMP mux");
    wait_ready(&mux);

    let started = Instant::now();
    let mut slow = mux.request(QmpPriority::Control, ctl(1));
    assert_eq!(expect_err(&mut slow), QmpMuxError::Timeout);
    assert!(
        started.elapsed() >= Duration::from_millis(90),
        "timed out before the configured budget: {:?}",
        started.elapsed()
    );

    // The stale connection was dropped; the actor reconnects and re-runs the
    // handshake before sending the next command. The timed-out command is
    // never re-sent.
    wait_ready(&mux);
    let mut next = mux.request(QmpPriority::Control, ctl(3));
    expect_id(&mut next, 3);

    let log = server.log();
    assert_eq!(log.ids(), [1, 3]);
    let entries = log.entries();
    let capabilities = json!({ "execute": "qmp_capabilities" });
    let capabilities_per_connection = |connection: usize| {
        entries
            .iter()
            .filter(|(number, command)| *number == connection && *command == capabilities)
            .count()
    };
    assert_eq!(capabilities_per_connection(1), 1);
    assert_eq!(capabilities_per_connection(2), 1);
    drop(log);

    mux.shutdown();
    server.stop();
}

#[test]
fn lifecycle_control_uses_the_longer_timeout() {
    let _session = crate::qmp::lock_for_test();
    let server = TestServer::new(|command, _connection| {
        if command.get("execute").and_then(Value::as_str) == Some("cont") {
            std::thread::sleep(Duration::from_millis(220));
        }
        Action::Auto
    });
    let mut config = test_config();
    config.command_timeout = Duration::from_millis(120);
    config.lifecycle_timeout = Duration::from_millis(600);
    let mux = QmpMux::spawn_with(server.socket().to_path_buf(), config).expect("spawn QMP mux");
    wait_ready(&mux);

    // 220 ms exceeds command_timeout (120 ms) but fits lifecycle_timeout
    // (600 ms), so a successful `cont` proves the lifecycle budget applies.
    let started = Instant::now();
    let mut resume = mux.request(QmpPriority::Control, lifecycle("cont", 4));
    expect_id(&mut resume, 4);
    assert!(
        started.elapsed() >= Duration::from_millis(200),
        "cont returned before the scripted delay: {:?}",
        started.elapsed()
    );
    assert_eq!(server.log().connections, 1);
    assert_eq!(server.log().ids(), [4]);

    mux.shutdown();
    server.stop();
}

#[test]
fn qmp_error_reply_is_rejected_and_the_connection_stays_usable() {
    let _session = crate::qmp::lock_for_test();
    let server = TestServer::new(|command, _connection| {
        if command.pointer("/arguments/id").and_then(Value::as_u64) == Some(1) {
            Action::Reply(json!({
                "error": { "class": "GenericError", "desc": "scripted failure" }
            }))
        } else {
            Action::Auto
        }
    });
    let mux = spawn_mux(&server);
    wait_ready(&mux);

    let mut rejected = mux.request(QmpPriority::Control, ctl(1));
    assert_eq!(
        expect_err(&mut rejected),
        QmpMuxError::Rejected {
            class: String::from("GenericError"),
            desc: String::from("scripted failure"),
        }
    );
    let mut ok = mux.request(QmpPriority::Control, ctl(2));
    expect_id(&mut ok, 2);
    assert_eq!(mux.state(), QmpMuxState::Ready);
    assert_eq!(server.log().connections, 1);

    mux.shutdown();
    server.stop();
}

#[test]
fn unsolicited_events_and_split_event_lines_do_not_desync_replies() {
    let _session = crate::qmp::lock_for_test();
    let server = TestServer::new(|command, _connection| {
        match command.pointer("/arguments/id").and_then(Value::as_u64) {
            // Reply followed by the first half of an unsolicited event line.
            Some(1) => Action::Raw(Vec::from(
                &b"{\"return\":{\"id\":1}}\n{\"event\":\"RESUME\",\"da"[..],
            )),
            // The rest of that event line arrives with the next reply.
            Some(2) => Action::Raw(Vec::from(&b"ta\":{}}\n{\"return\":{\"id\":2}}\n"[..])),
            // A complete event line ahead of the reply in the same write.
            Some(3) => Action::Raw(Vec::from(
                &b"{\"event\":\"STOP\",\"data\":{}}\n{\"return\":{\"id\":3}}\n"[..],
            )),
            _ => Action::Auto,
        }
    });
    let mux = spawn_mux(&server);
    wait_ready(&mux);

    let mut first = mux.request(QmpPriority::Control, ctl(1));
    expect_id(&mut first, 1);
    let mut second = mux.request(QmpPriority::Control, ctl(2));
    expect_id(&mut second, 2);
    let mut third = mux.request(QmpPriority::Control, ctl(3));
    expect_id(&mut third, 3);
    assert_eq!(mux.state(), QmpMuxState::Ready);
    assert_eq!(server.log().connections, 1);
    assert_eq!(server.log().ids(), [1, 2, 3]);

    mux.shutdown();
    server.stop();
}

#[test]
fn shutdown_fails_inflight_and_queued_commands_and_rejects_new_ones() {
    let _session = crate::qmp::lock_for_test();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let server = TestServer::new(move |command, _connection| {
        if command.pointer("/arguments/id").and_then(Value::as_u64) == Some(1) {
            wait.lock()
                .expect("gate lock")
                .recv()
                .expect("gate release");
        }
        Action::Auto
    });
    let mux = spawn_mux(&server);
    wait_ready(&mux);

    let mut inflight = mux.request(QmpPriority::Control, ctl(1));
    wait_for(|| server.log().entries().len() >= 2, "blocker in flight");
    let mut queued_input = mux.request(QmpPriority::Input, ctl(2));
    let mut queued_control = mux.request(QmpPriority::Control, ctl(3));
    let mut queued_preview = mux.request(QmpPriority::Preview, ctl(4));
    assert_pending(&mut inflight);
    assert_pending(&mut queued_input);
    assert_pending(&mut queued_control);
    assert_pending(&mut queued_preview);

    let clone = mux.clone();
    let started = Instant::now();
    mux.shutdown();
    assert!(
        started.elapsed() < Duration::from_millis(600),
        "shutdown waited too long: {:?}",
        started.elapsed()
    );

    assert_eq!(expect_err(&mut inflight), QmpMuxError::Shutdown);
    assert_eq!(expect_err(&mut queued_input), QmpMuxError::Shutdown);
    assert_eq!(expect_err(&mut queued_control), QmpMuxError::Shutdown);
    assert_eq!(expect_err(&mut queued_preview), QmpMuxError::Shutdown);
    assert_eq!(clone.state(), QmpMuxState::Disconnected);

    let mut after_shutdown = clone.request(QmpPriority::Control, ctl(5));
    assert_eq!(expect_err(&mut after_shutdown), QmpMuxError::Shutdown);
    let again = Instant::now();
    clone.shutdown();
    assert!(
        again.elapsed() < Duration::from_millis(200),
        "second shutdown blocked: {:?}",
        again.elapsed()
    );

    release.send(()).expect("release gate");
    server.stop();
}

#[test]
fn concurrent_requests_all_resolve_with_matching_replies() {
    let _session = crate::qmp::lock_for_test();
    let server = TestServer::new(|_, _connection| Action::Auto);
    let mut config = test_config();
    config.command_timeout = Duration::from_millis(1500);
    config.lifecycle_timeout = Duration::from_millis(1500);
    let mux = QmpMux::spawn_with(server.socket().to_path_buf(), config).expect("spawn QMP mux");
    wait_ready(&mux);

    const WORKERS: u64 = 8;
    const PER_WORKER: u64 = 3;
    let mut threads = Vec::new();
    for worker in 0..WORKERS {
        let handle = mux.clone();
        threads.push(std::thread::spawn(move || {
            let mut controls = Vec::new();
            let mut inputs = Vec::new();
            for index in 0..PER_WORKER {
                let id = worker * 10 + index;
                controls.push((id, handle.request(QmpPriority::Control, ctl(id))));
                let x = u16::try_from(worker * 10 + index + 1).expect("test coordinate fits u16");
                inputs.push(handle.input_events(move_events(x)));
            }
            for (id, mut receiver) in controls {
                expect_id(&mut receiver, id);
            }
            for mut receiver in inputs {
                expect_ok(&mut receiver);
            }
        }));
    }
    for thread in threads {
        thread.join().expect("worker thread");
    }

    let expected_ids: BTreeSet<u64> = (0..WORKERS)
        .flat_map(|worker| (0..PER_WORKER).map(move |index| worker * 10 + index))
        .collect();
    let log = server.log();
    let actual_ids: BTreeSet<u64> = log.ids().into_iter().collect();
    assert_eq!(actual_ids, expected_ids);
    assert_eq!(
        log.ids().len(),
        expected_ids.len(),
        "each command sent once"
    );
    let expected_tags: BTreeSet<String> = (0..WORKERS)
        .flat_map(|worker| {
            (0..PER_WORKER).map(move |index| format!("move:{}", worker * 10 + index + 1))
        })
        .collect();
    let actual_tags: BTreeSet<String> = event_tags(&log).into_iter().collect();
    assert_eq!(actual_tags, expected_tags);
    let expected_commands =
        usize::try_from(WORKERS * PER_WORKER * 2).expect("test command count fits usize");
    assert_eq!(log.commands().len(), expected_commands);
    assert_eq!(log.connections, 1);
    drop(log);

    mux.shutdown();
    server.stop();
}
