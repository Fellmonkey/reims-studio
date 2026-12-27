//! Legacy `with_qmp_session` routing tests: an active multiplexer receives
//! the commands, preserves QMP replies/errors, respects priority and busy
//! semantics, and unregistering restores the direct socket path.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::harness::{
    Action, TestServer, ctl, expect_id, expect_ok, spawn_mux, test_config, wait_for, wait_ready,
};
use crate::qmp::{
    QmpBusy, SessionKey, execute_command, expect_success, lock_for_test, read_reply, send,
    send_key_command, with_qmp_session, with_qmp_session_io,
};
use crate::stream_engine::qmp_mux::{
    CONTROL_QUEUE_CAPACITY, QmpMux, QmpMuxConfig, QmpMuxHandle, QmpPriority, active_mux,
    register_active_mux, unregister_active_mux,
};

fn execute_name(command: &Value) -> &str {
    command
        .get("execute")
        .and_then(Value::as_str)
        .unwrap_or("?")
}

fn label(command: &Value) -> String {
    let name = execute_name(command);
    match command.pointer("/arguments/id").and_then(Value::as_u64) {
        Some(id) => format!("{name}:{id}"),
        None => name.to_owned(),
    }
}

/// A multiplexer whose fake peer blocks the `gate` command until released,
/// with command timeouts long enough that the gate itself never times out.
struct GatedMux {
    server: TestServer,
    mux: QmpMuxHandle,
    release: std::sync::mpsc::Sender<()>,
}

impl GatedMux {
    fn start() -> Self {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let server = TestServer::new(move |command, _connection| {
            if execute_name(command) == "gate" {
                wait.lock()
                    .expect("gate lock")
                    .recv()
                    .expect("gate release");
            }
            Action::Auto
        });
        let mux = QmpMux::spawn_with(
            server.socket().to_path_buf(),
            QmpMuxConfig {
                command_timeout: Duration::from_secs(5),
                lifecycle_timeout: Duration::from_secs(5),
                ..test_config()
            },
        )
        .expect("spawn slow QMP mux");
        wait_ready(&mux);
        register_active_mux(server.socket(), mux.clone());
        Self {
            server,
            mux,
            release,
        }
    }

    fn socket(&self) -> PathBuf {
        self.server.socket().to_path_buf()
    }

    fn stop(self) {
        unregister_active_mux(self.server.socket());
        self.mux.shutdown();
        drop(self.release);
        self.server.stop();
    }
}

fn wait_gate_in_flight(server: &TestServer) {
    wait_for(
        || {
            server
                .log()
                .commands()
                .iter()
                .any(|command| execute_name(command) == "gate")
        },
        "gate command in flight",
    );
}

#[test]
fn legacy_commands_route_through_the_active_mux() {
    let _lock = lock_for_test();
    let server = TestServer::new(|_command, _connection| Action::Auto);
    let mux = spawn_mux(&server);
    wait_ready(&mux);
    let socket = server.socket().to_path_buf();
    register_active_mux(&socket, mux.clone());
    let key = SessionKey::new(Some(socket.clone()), 0);

    with_qmp_session(&key, |reader| {
        send(reader, &send_key_command(&["a"]))?;
        expect_success(read_reply(reader)?)
    })
    .expect("send-key routed through the mux");

    let payload = with_qmp_session(&key, |reader| execute_command(reader, "query-status", None))
        .expect("query-status routed through the mux");
    assert_eq!(
        payload,
        json!({}),
        "the multiplexed reply keeps the return payload verbatim"
    );

    let log = server.log();
    let commands = log.commands();
    let names: Vec<&str> = commands.iter().map(execute_name).collect();
    assert_eq!(names, ["send-key", "query-status"]);
    assert_eq!(log.connections, 1, "only the multiplexer dials the socket");
    drop(log);

    unregister_active_mux(&socket);
    mux.shutdown();
    server.stop();
}

#[test]
fn qmp_error_replies_and_success_payloads_survive_the_mux() {
    let _lock = lock_for_test();
    let server = TestServer::new(|command, _connection| match execute_name(command) {
        "query-status" => Action::Reply(json!({
            "return": { "status": "running", "running": true }
        })),
        "send-key" => Action::Reply(json!({
            "error": { "class": "GenericError", "desc": "key rejected" }
        })),
        _ => Action::Auto,
    });
    let mux = spawn_mux(&server);
    wait_ready(&mux);
    let socket = server.socket().to_path_buf();
    register_active_mux(&socket, mux.clone());
    let key = SessionKey::new(Some(socket.clone()), 0);

    let reply = with_qmp_session(&key, |reader| {
        send(reader, &json!({ "execute": "query-status" }))?;
        read_reply(reader)
    })
    .expect("query reply line");
    assert_eq!(reply["return"]["status"], "running");
    assert_eq!(reply["return"]["running"], true);

    let payload = with_qmp_session(&key, |reader| execute_command(reader, "query-status", None))
        .expect("execute_command payload");
    assert_eq!(payload, json!({ "status": "running", "running": true }));

    let typing_error = with_qmp_session(&key, |reader| {
        send(reader, &send_key_command(&["a"]))?;
        expect_success(read_reply(reader)?)
    })
    .expect_err("a QMP error reply fails expect_success");
    assert!(
        typing_error.contains("QMP rejected the command"),
        "{typing_error}"
    );
    assert!(typing_error.contains("GenericError"), "{typing_error}");
    assert!(typing_error.contains("key rejected"), "{typing_error}");

    let drag_error = with_qmp_session(&key, |reader| {
        send(reader, &send_key_command(&["a"]))?;
        let reply = read_reply(reader)?;
        if let Some(error) = reply.get("error") {
            return Err(format!("QMP error: {error}"));
        }
        Ok(())
    })
    .expect_err("a drag-style error check sees the QMP error object");
    assert!(drag_error.contains("key rejected"), "{drag_error}");

    unregister_active_mux(&socket);
    mux.shutdown();
    server.stop();
}

#[test]
fn drag_style_command_sequence_round_trips_through_the_mux() {
    let _lock = lock_for_test();
    let server = TestServer::new(|_command, _connection| Action::Auto);
    let mux = spawn_mux(&server);
    wait_ready(&mux);
    let socket = server.socket().to_path_buf();
    register_active_mux(&socket, mux.clone());
    let key = SessionKey::new(Some(socket.clone()), 0);
    let commands = crate::cli_cmd::pointer_commands(16_384, 8_192, true);

    with_qmp_session(&key, |reader| {
        for (index, command) in commands.iter().enumerate() {
            if index > 0 {
                std::thread::sleep(Duration::from_millis(5));
            }
            send(reader, command)?;
            let reply = read_reply(reader)?;
            if let Some(error) = reply.get("error") {
                return Err(format!("QMP error: {error}"));
            }
        }
        Ok(())
    })
    .expect("drag-style pointer sequence routed through the mux");

    let log = server.log();
    assert_eq!(
        log.commands(),
        commands,
        "the multiplexer delivered every pointer command in order"
    );
    assert_eq!(log.connections, 1);
    drop(log);

    unregister_active_mux(&socket);
    mux.shutdown();
    server.stop();
}

#[test]
fn legacy_screendump_is_queued_at_preview_priority() {
    let _lock = lock_for_test();
    let gate = GatedMux::start();
    let key = SessionKey::new(Some(gate.socket()), 0);
    let mut held = gate
        .mux
        .request(QmpPriority::Control, json!({ "execute": "gate" }));
    wait_gate_in_flight(&gate.server);

    let (submitted_tx, submitted_rx) = std::sync::mpsc::channel::<()>();
    let dump = std::thread::spawn(move || {
        with_qmp_session(&key, |reader| {
            send(
                reader,
                &json!({
                    "execute": "screendump",
                    "arguments": { "filename": "preview.ppm" },
                }),
            )?;
            submitted_tx.send(()).expect("screendump submitted");
            expect_success(read_reply(reader)?)
        })
    });
    submitted_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("screendump was queued behind the gate");

    let mut after = gate.mux.request(QmpPriority::Control, ctl(7));
    gate.release.send(()).expect("release gate");
    expect_ok(&mut held);
    expect_id(&mut after, 7);
    dump.join()
        .expect("screendump thread")
        .expect("screendump reply");

    let log = gate.server.log();
    let commands = log.commands();
    let labels: Vec<String> = commands.iter().map(label).collect();
    assert_eq!(
        labels,
        ["gate", "test:7", "screendump"],
        "the queued Control command runs before the Preview screendump"
    );
    drop(log);
    gate.stop();
}

#[test]
fn legacy_input_commands_queue_at_control_priority() {
    let _lock = lock_for_test();
    let gate = GatedMux::start();
    let key = SessionKey::new(Some(gate.socket()), 0);
    let mut held = gate
        .mux
        .request(QmpPriority::Control, json!({ "execute": "gate" }));
    wait_gate_in_flight(&gate.server);

    let (submitted_tx, submitted_rx) = std::sync::mpsc::channel::<()>();
    let input = json!({
        "execute": "input-send-event",
        "arguments": { "events": [{ "type": "abs", "data": { "axis": "x", "value": 1 } }] },
    });
    let thread_input = input.clone();
    let thread = std::thread::spawn(move || {
        with_qmp_session(&key, |reader| {
            send(reader, &thread_input)?;
            submitted_tx.send(()).expect("input submitted");
            expect_success(read_reply(reader)?)
        })
    });
    submitted_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("legacy input was queued behind the gate");

    let mut engine_input = gate.mux.request(QmpPriority::Input, ctl(1));
    let mut after = gate.mux.request(QmpPriority::Control, ctl(2));
    gate.release.send(()).expect("release gate");
    expect_ok(&mut held);
    expect_id(&mut engine_input, 1);
    expect_id(&mut after, 2);
    thread
        .join()
        .expect("legacy input thread")
        .expect("input reply");

    let log = gate.server.log();
    let commands = log.commands();
    let labels: Vec<String> = commands.iter().map(label).collect();
    assert_eq!(
        labels,
        ["gate", "test:1", "input-send-event", "test:2"],
        "engine Input runs first, then the legacy input at Control priority, then later Control"
    );
    drop(log);
    gate.stop();
}

#[test]
fn legacy_op_timeout_bounds_the_mux_reply_wait() {
    let _lock = lock_for_test();
    let gate = GatedMux::start();
    let key = SessionKey::new(Some(gate.socket()), 0);
    let mut held = gate
        .mux
        .request(QmpPriority::Control, json!({ "execute": "gate" }));
    wait_gate_in_flight(&gate.server);

    let started = Instant::now();
    let error = with_qmp_session_io(&key, Duration::from_millis(60), |reader| {
        send(reader, &json!({ "execute": "query-status" }))?;
        expect_success(read_reply(reader)?)
    })
    .expect_err("a queued command times out behind the gate");
    assert!(error.contains("timed out"), "{error}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "bounded by the legacy op timeout"
    );

    gate.release.send(()).expect("release gate");
    expect_ok(&mut held);
    gate.stop();
}

#[test]
fn full_control_queue_surfaces_as_qmp_busy_message() {
    let _lock = lock_for_test();
    let gate = GatedMux::start();
    let key = SessionKey::new(Some(gate.socket()), 0);
    let held = gate
        .mux
        .request(QmpPriority::Control, json!({ "execute": "gate" }));
    wait_gate_in_flight(&gate.server);
    let queued: Vec<_> = (0..CONTROL_QUEUE_CAPACITY)
        .map(|index| {
            gate.mux.request(
                QmpPriority::Control,
                ctl(100 + u64::try_from(index).expect("queue index fits u64")),
            )
        })
        .collect();

    let error = with_qmp_session(&key, |reader| {
        send(
            reader,
            &json!({ "execute": "input-send-event", "arguments": { "events": [] } }),
        )?;
        expect_success(read_reply(reader)?)
    })
    .expect_err("full Control queue refuses the legacy command");
    assert_eq!(error, QmpBusy::MESSAGE);

    gate.release.send(()).expect("release gate");
    drop(queued);
    drop(held);
    gate.stop();
}

#[test]
fn unregister_restores_the_direct_legacy_path() {
    let _lock = lock_for_test();
    let server = TestServer::new(|_command, _connection| Action::Auto);
    let mux = spawn_mux(&server);
    wait_ready(&mux);
    let socket = server.socket().to_path_buf();
    register_active_mux(&socket, mux.clone());
    let key = SessionKey::new(Some(socket.clone()), 0);

    with_qmp_session(&key, |reader| execute_command(reader, "query-status", None))
        .expect("routed through the mux");
    assert_eq!(server.log().connections, 1, "mux holds the only connection");
    assert!(
        !crate::qmp::socket_owned_for(&socket),
        "an active mux must not gate the dashboard preview through the owner check"
    );

    unregister_active_mux(&socket);
    assert!(active_mux(&socket).is_none());
    mux.shutdown();
    assert!(
        !crate::qmp::socket_owned_for(&socket),
        "the mux releases the socket owner on shutdown"
    );
    with_qmp_session(&key, |reader| execute_command(reader, "query-status", None))
        .expect("direct legacy path works again after unregister");
    {
        let log = server.log();
        assert_eq!(
            log.connections, 2,
            "legacy session dialled the socket itself"
        );
        let queries = log
            .commands()
            .iter()
            .filter(|command| execute_name(command) == "query-status")
            .count();
        assert_eq!(queries, 2);
    }
    unregister_active_mux(&socket);
    assert!(active_mux(&socket).is_none(), "unregister is idempotent");
    crate::qmp::invalidate_qmp_session();
    server.stop();
}

#[test]
fn registered_mux_does_not_capture_other_sockets() {
    let _lock = lock_for_test();
    let stream_server = TestServer::new(|_command, _connection| Action::Auto);
    let stream_mux = spawn_mux(&stream_server);
    wait_ready(&stream_mux);
    let stream_socket = stream_server.socket().to_path_buf();
    register_active_mux(&stream_socket, stream_mux.clone());

    let direct_server = TestServer::new(|_command, _connection| Action::Auto);
    let direct_socket = direct_server.socket().to_path_buf();
    let key = SessionKey::new(Some(direct_socket.clone()), 0);
    with_qmp_session(&key, |reader| execute_command(reader, "query-status", None))
        .expect("other VM uses the direct legacy path");

    assert_eq!(
        direct_server.log().connections,
        1,
        "the legacy session dialled its own socket"
    );
    assert!(
        !stream_server
            .log()
            .commands()
            .iter()
            .any(|command| execute_name(command) == "query-status"),
        "the Stream multiplexer never saw the other VM's command"
    );

    unregister_active_mux(&stream_socket);
    stream_mux.shutdown();
    direct_server.stop();
    stream_server.stop();
}

#[test]
fn registry_normalizes_paths_and_safe_overwrite_routes_to_the_new_mux() {
    let _lock = lock_for_test();
    let first = TestServer::new(|_command, _connection| Action::Auto);
    let second = TestServer::new(|_command, _connection| Action::Auto);
    let first_mux = spawn_mux(&first);
    let second_mux = spawn_mux(&second);
    wait_ready(&first_mux);
    wait_ready(&second_mux);
    let first_socket = first.socket().to_path_buf();
    let detour = first_socket
        .parent()
        .expect("socket parent")
        .join(".")
        .join("sub")
        .join("..")
        .join("qmp.sock");

    register_active_mux(&first_socket, first_mux.clone());
    assert!(
        active_mux(&detour).is_some(),
        "dotted paths normalize alike"
    );
    register_active_mux(&first_socket, second_mux.clone());

    let key = SessionKey::new(Some(detour.clone()), 0);
    with_qmp_session(&key, |reader| execute_command(reader, "query-status", None))
        .expect("routed to the overwritten multiplexer");
    assert!(
        first.log().commands().is_empty(),
        "the replaced multiplexer receives nothing"
    );
    assert!(
        second
            .log()
            .commands()
            .iter()
            .any(|command| execute_name(command) == "query-status"),
        "the newest registration receives the command"
    );

    unregister_active_mux(&first_socket);
    assert!(active_mux(&first_socket).is_none());
    unregister_active_mux(&detour);
    assert!(
        active_mux(&first_socket).is_none(),
        "unregister is idempotent"
    );
    first_mux.shutdown();
    second_mux.shutdown();
    first.stop();
    second.stop();
}
