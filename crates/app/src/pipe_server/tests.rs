use crate::pipe_server::Request;
use crate::pipe_server::serve;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::pipe_proto::PipeAttempt;
use crate::pipe_proto::Response;
use crate::pipe_proto::try_request;
use std::path::Path;

/// Retries `attempt` until it yields a value or a 5 s deadline passes,
/// instead of sleeping a fixed slice and hoping the server thread has
/// bound by then: fast when the pipe is already up, patient when the
/// test runner is loaded, and a failure (not a hang) when it never is.
fn connect_with_retry<T>(mut attempt: impl FnMut() -> Option<T>) -> T {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = attempt() {
            return value;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "pipe never became connectable within 5s"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Sends `request` to the instance under `root`, retrying only while no
/// instance is reachable. A reached-but-failing instance fails the test:
/// the client must never retry it as if it were absent.
fn request_with_retry(root: &Path, request: &Request) -> Response {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match try_request(root, request) {
            PipeAttempt::Answered(response) => return response,
            PipeAttempt::Failed(reason) => {
                panic!("instance reached but did not answer: {reason}")
            }
            PipeAttempt::NoInstance => {}
        }
        assert!(
            std::time::Instant::now() < deadline,
            "pipe never became connectable within 5s"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// One endpoint for the platform under test: a unique named pipe on
/// Windows, a socket file inside the returned temp dir elsewhere.
fn test_endpoint(tag: &str) -> (tempfile::TempDir, String) {
    let directory = tempfile::tempdir().expect("temp dir");
    #[cfg(windows)]
    let endpoint = {
        let _ = &directory;
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        format!(
            r"\\.\pipe\reims-studio-test-{tag}-{}-{suffix}",
            std::process::id()
        )
    };
    #[cfg(not(windows))]
    let endpoint = directory
        .path()
        .join(format!("reims-pipe-{tag}.sock"))
        .to_string_lossy()
        .into_owned();
    (directory, endpoint)
}

#[test]
fn pipe_round_trip_answers_status_for_an_empty_root() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().to_path_buf();
    let focus = Arc::new(AtomicBool::new(false));
    assert!(
        serve(
            root.clone(),
            focus.clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(std::sync::atomic::AtomicU8::new(0)),
        ),
        "bind pipe"
    );

    let request = Request::new(&["vm", "status"], Vec::new(), true, false);
    let response = request_with_retry(&root, &request);
    assert!(response.ok, "error: {:?}", response.error);
    let data = response.data.expect("data");
    assert_eq!(data["launched"], false);

    let focus_request = Request::new(&["focus"], Vec::new(), false, false);
    let focus_response = request_with_retry(&root, &focus_request);
    assert!(focus_response.ok);
    assert!(focus.load(Ordering::Relaxed));
}

/// Two VM folders on a temp root, for the v2 `vm` target tests.
fn write_two_vm_fixture(root: &Path) {
    std::fs::write(
        root.join("settings.toml"),
        "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
    )
    .expect("settings");
    for name in [reims_engine_mgr::DEFAULT_VM, "other-vm"] {
        let vm_dir = root.join("vms").join(name);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let config = reims_core::prelude::VmConfig::new(name);
        std::fs::write(
            vm_dir.join("vm.toml"),
            toml::to_string(&config).expect("serialize"),
        )
        .expect("vm.toml");
        std::fs::write(vm_dir.join("disk.qcow2"), b"disk").expect("disk");
    }
}

/// Protocol v2: a request naming `other-vm` is executed against
/// that VM by `handle_line` itself (no pipe round-trip needed to
/// prove the target reaches the executor), and an unsafe name is
/// refused in the reply instead of being executed.
#[test]
fn handle_line_targets_the_v2_vm_and_refuses_unsafe_names() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    write_two_vm_fixture(root);
    let flags = || {
        (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(std::sync::atomic::AtomicU8::new(0)),
        )
    };

    let mut request = Request::new(&["vm", "status"], Vec::new(), true, false);
    request.vm = Some(String::from("other-vm"));
    let (focus, inflight, event) = flags();
    let reply = super::handle_line(
        root,
        &focus,
        &inflight,
        &event,
        &request.encode().expect("request encodes"),
    );
    let response = Response::decode(&reply).expect("reply decodes");
    assert!(response.ok, "error: {:?}", response.error);
    let data = response.data.expect("data");
    assert_eq!(data["name"], "other-vm");
    assert_eq!(data["launched"], false);

    // The same request without a vm still targets the default VM.
    let request = Request::new(&["vm", "status"], Vec::new(), true, false);
    let (focus, inflight, event) = flags();
    let reply = super::handle_line(
        root,
        &focus,
        &inflight,
        &event,
        &request.encode().expect("request encodes"),
    );
    let response = Response::decode(&reply).expect("reply decodes");
    assert!(response.ok, "error: {:?}", response.error);
    assert_eq!(
        response.data.expect("data")["name"],
        reims_engine_mgr::DEFAULT_VM
    );

    // An unsafe vm is a usage error in the reply, never executed:
    // hand-craft the line so no client-side validation can hide it.
    let (focus, inflight, event) = flags();
    let reply = super::handle_line(
        root,
        &focus,
        &inflight,
        &event,
        r#"{"v":2,"id":9,"cmd":["vm","status"],"args":[],"vm":"../escape"}"#,
    );
    let response = Response::decode(&reply).expect("reply decodes");
    assert!(!response.ok, "unsafe vm must be refused: {response:?}");
    assert!(
        response
            .error
            .as_ref()
            .expect("error")
            .contains("--vm requires a VM folder name"),
        "{response:?}"
    );
}

/// The per-command option group crosses the pipe inside `options`: the
/// serving side rebuilds the executor's flags from it, so an invalid
/// `--keymap`/`--channel` value or a conflict of two option groups is a
/// usage error in the reply instead of being ignored.
#[test]
fn handle_line_carries_per_command_options_to_the_executor() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let flags = || {
        (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(std::sync::atomic::AtomicU8::new(0)),
        )
    };
    for (line, expected) in [
        (
            r#"{"v":3,"id":1,"cmd":["key"],"args":["esc"],"options":{"kind":"keymap","keymap":null,"invalid":true}}"#,
            "--keymap requires a value",
        ),
        (
            r#"{"v":3,"id":1,"cmd":["update","check"],"args":[],"options":{"kind":"update-check","channel":null,"invalid":true}}"#,
            "--channel expects one of",
        ),
        (
            r#"{"v":3,"id":1,"cmd":["vm","start"],"args":[],"options":{"kind":"conflict","first":"--keymap","second":"--channel"}}"#,
            "cannot be combined",
        ),
    ] {
        let (focus, inflight, event) = flags();
        let reply = super::handle_line(root, &focus, &inflight, &event, line);
        let response = Response::decode(&reply).expect("reply decodes");
        assert!(!response.ok, "{line}");
        let error = response.error.expect("usage error reply");
        assert!(error.contains(expected), "{line}: {error}");
    }
}

/// A `ping` answers ok but must never raise the focus flag: a
/// `--background` second launch against this instance exits
/// silently in the newcomer and leaves this window alone.
#[test]
fn pipe_ping_answers_without_requesting_focus() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().to_path_buf();
    let focus = Arc::new(AtomicBool::new(false));
    assert!(
        serve(
            root.clone(),
            focus.clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(std::sync::atomic::AtomicU8::new(0)),
        ),
        "bind pipe"
    );

    let ping = Request::new(&["ping"], Vec::new(), false, false);
    let response = request_with_retry(&root, &ping);
    assert!(response.ok, "error: {:?}", response.error);
    let data = response.data.expect("data");
    assert_eq!(data["pong"], true);
    assert!(
        !focus.load(Ordering::Relaxed),
        "ping must not set the focus flag"
    );
}

/// A `vm delete` arriving over the pipe runs through the shared
/// executor and records the lifecycle event for the GUI tick
/// (1 = deleted full, 2 = deleted keep-files); the in-flight flag is
/// cleared again by the time the reply lands.
#[test]
fn pipe_delete_records_the_vm_event() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().to_path_buf();
    std::fs::write(
        root.join("settings.toml"),
        "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
    )
    .expect("settings");
    let op_inflight = Arc::new(AtomicBool::new(false));
    let vm_event = Arc::new(std::sync::atomic::AtomicU8::new(0));
    assert!(
        serve(
            root.clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::clone(&op_inflight),
            Arc::clone(&vm_event),
        ),
        "bind pipe"
    );

    let mut request = Request::new(&["vm", "delete"], Vec::new(), true, true);
    let response = request_with_retry(&root, &request);
    assert!(response.ok, "error: {:?}", response.error);
    let data = response.data.expect("data");
    assert_eq!(data["deleted"], true);
    assert_eq!(data["existed"], false);
    assert_eq!(vm_event.load(Ordering::Relaxed), 1);
    assert!(!op_inflight.load(Ordering::Relaxed));

    vm_event.store(0, Ordering::Relaxed);
    request.keep_files = true;
    let response = request_with_retry(&root, &request);
    assert!(response.ok, "error: {:?}", response.error);
    assert_eq!(vm_event.load(Ordering::Relaxed), 2);
    assert!(!op_inflight.load(Ordering::Relaxed));
}

#[test]
fn vm_pipe_op_classifies_only_lifecycle_commands() {
    use super::{VmPipeOp, vm_pipe_op};
    let cmd = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        vm_pipe_op(&cmd(&["vm", "delete"]), false),
        Some(VmPipeOp::Delete)
    );
    assert_eq!(
        vm_pipe_op(&cmd(&["vm", "start"]), false),
        Some(VmPipeOp::Start)
    );
    assert_eq!(
        vm_pipe_op(&cmd(&["vm", "restart"]), false),
        Some(VmPipeOp::Restart)
    );
    assert_eq!(
        vm_pipe_op(&cmd(&["vm", "resume"]), false),
        Some(VmPipeOp::Resume)
    );
    assert_eq!(
        vm_pipe_op(&cmd(&["vm", "force-stop"]), false),
        Some(VmPipeOp::ForceStop)
    );
    assert_eq!(
        vm_pipe_op(&cmd(&["vm", "stop"]), true),
        Some(VmPipeOp::ForceStop)
    );
    assert_eq!(
        vm_pipe_op(&cmd(&["vm", "create"]), false),
        Some(VmPipeOp::Create)
    );
    assert_eq!(
        vm_pipe_op(&cmd(&["vm", "import"]), false),
        Some(VmPipeOp::Import)
    );
    assert_eq!(vm_pipe_op(&cmd(&["vm", "set"]), false), Some(VmPipeOp::Set));
    assert_eq!(vm_pipe_op(&cmd(&["vm", "stop"]), false), None);
    assert_eq!(vm_pipe_op(&cmd(&["vm", "status"]), true), None);
    assert_eq!(vm_pipe_op(&cmd(&["focus"]), true), None);
}

/// Proves handlers are not serialized: a request whose line contains
/// "block" parks its handler on a gate, and a fast request on a second
/// connection must complete while the first is still held.
#[test]
fn pipe_serves_concurrent_requests_without_serializing_them() {
    use super::platform::serve as platform_serve;
    use std::io::{BufRead, BufReader, Write};
    use std::sync::{Condvar, Mutex};

    struct Gate {
        entered: bool,
        released: bool,
    }
    let gate = Arc::new((
        Mutex::new(Gate {
            entered: false,
            released: false,
        }),
        Condvar::new(),
    ));
    let handler_gate = Arc::clone(&gate);
    let _directory = tempfile::tempdir().expect("temp dir");
    #[cfg(windows)]
    let endpoint = {
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        format!(
            r"\\.\pipe\reims-studio-test-{}-{suffix}",
            std::process::id()
        )
    };
    #[cfg(not(windows))]
    let endpoint = _directory
        .path()
        .join("reims-pipe-test.sock")
        .to_string_lossy()
        .into_owned();
    assert!(
        platform_serve(&endpoint, move |line: &str| {
            if line.contains("block") {
                let (lock, cvar) = &*handler_gate;
                let mut state = lock.lock().expect("gate lock");
                state.entered = true;
                cvar.notify_all();
                // Timeout guard: a failed run must not hang forever.
                while !state.released {
                    let (next, timeout) = cvar
                        .wait_timeout(state, Duration::from_secs(5))
                        .expect("gate wait");
                    state = next;
                    if timeout.timed_out() {
                        break;
                    }
                }
            }
            format!("reply:{line}")
        }),
        "bind pipe"
    );

    let round_trip = |endpoint: &str, line: &str| -> String {
        let mut stream = connect_with_retry(|| crate::pipe_proto::connect(endpoint));
        stream
            .write_all(format!("{line}\n").as_bytes())
            .expect("write request");
        stream.flush().expect("flush request");
        let reader_stream = stream.try_clone().expect("clone pipe stream");
        let mut reader = BufReader::new(reader_stream);
        let mut reply = String::new();
        reader.read_line(&mut reply).expect("read reply");
        reply.trim().to_owned()
    };

    let block_done = Arc::new(AtomicBool::new(false));
    let block_thread = {
        let endpoint = endpoint.clone();
        let block_done = Arc::clone(&block_done);
        std::thread::spawn(move || {
            let reply = round_trip(&endpoint, "block please");
            assert_eq!(reply, "reply:block please");
            block_done.store(true, Ordering::SeqCst);
        })
    };
    // Wait until the blocking handler is actually parked on the gate.
    {
        let (lock, cvar) = &*gate;
        let mut state = lock.lock().expect("gate lock");
        while !state.entered {
            let (next, timeout) = cvar
                .wait_timeout(state, Duration::from_secs(5))
                .expect("entered wait");
            state = next;
            assert!(!timeout.timed_out(), "blocking handler never entered");
        }
    }

    let fast = round_trip(&endpoint, "fast");
    assert_eq!(fast, "reply:fast");
    assert!(
        !block_done.load(Ordering::SeqCst),
        "fast request completed only after the blocking one finished (serialized)"
    );

    {
        let (lock, cvar) = &*gate;
        let mut state = lock.lock().expect("gate lock");
        state.released = true;
        cvar.notify_all();
    }
    block_thread.join().expect("blocking request thread");
    assert!(block_done.load(Ordering::SeqCst));
}

/// A client that connects and sends nothing must not hold its handler
/// slot forever: past the (test-shortened) read deadline the server
/// aborts the connection and the next well-behaved client is still
/// served normally. If the deadline did not interrupt the blocked read,
/// the late `hello` below would be answered instead - failing the EOF
/// assertion rather than hanging, because the write is what would wake
/// the stuck handler.
#[test]
fn pipe_idle_client_is_disconnected_after_the_read_timeout() {
    use super::platform::serve as platform_serve;
    use std::io::{BufRead, BufReader, Write};

    let (_directory, endpoint) = test_endpoint("idle");
    assert!(
        platform_serve(&endpoint, |line: &str| format!("reply:{line}")),
        "bind pipe"
    );

    let mut idle = connect_with_retry(|| crate::pipe_proto::connect(&endpoint));
    // Send nothing, and wait past the 2 s test read timeout (plus
    // margin for the handler thread to start under load).
    std::thread::sleep(Duration::from_secs(4));

    let _ = idle.write_all(b"hello\n");
    let _ = idle.flush();
    let mut reply = String::new();
    let read = BufReader::new(&idle).read_line(&mut reply);
    assert!(
        matches!(read, Ok(0)) || read.is_err(),
        "idle connection should be closed by the server after the read \
         timeout, got reply {reply:?} (read: {read:?})"
    );
    assert!(
        reply.trim().is_empty(),
        "unexpected reply on the timed-out connection: {reply:?}"
    );
    drop(idle);

    // The slot freed and the server is healthy: a normal client
    // still gets its reply.
    let mut stream = connect_with_retry(|| crate::pipe_proto::connect(&endpoint));
    stream.write_all(b"hello\n").expect("write request");
    stream.flush().expect("flush request");
    let mut reply = String::new();
    BufReader::new(&stream)
        .read_line(&mut reply)
        .expect("read reply");
    assert_eq!(reply.trim(), "reply:hello");
}

/// Slow-drip guard for the absolute deadline on both platforms: one    /// byte every 600 ms keeps arriving inside any per-read slice, but the
/// line must still die at the 2 s test deadline - the newline sent
/// after it is never processed and the connection is closed.
#[test]
fn pipe_slow_drip_client_is_disconnected_at_the_absolute_deadline() {
    use super::platform::serve as platform_serve;
    use std::io::{BufRead, BufReader, Write};

    let (_directory, endpoint) = test_endpoint("drip");
    assert!(
        platform_serve(&endpoint, |line: &str| format!("reply:{line}")),
        "bind pipe"
    );

    let mut drip = connect_with_retry(|| crate::pipe_proto::connect(&endpoint));
    for byte in [b"a", b"b", b"c"] {
        std::thread::sleep(Duration::from_millis(600));
        let _ = drip.write_all(byte);
        let _ = drip.flush();
    }
    // Cross the 2 s absolute deadline, then finish the line.
    std::thread::sleep(Duration::from_millis(600));
    let _ = drip.write_all(b"\n");
    let _ = drip.flush();
    let mut reply = String::new();
    let read = BufReader::new(&drip).read_line(&mut reply);
    assert!(
        matches!(read, Ok(0)) || read.is_err(),
        "slow-drip connection should be closed at the absolute \
         deadline, got reply {reply:?} (read: {read:?})"
    );
    assert!(
        reply.trim().is_empty(),
        "the drip line must never be processed, got: {reply:?}"
    );
    drop(drip);

    let mut stream = connect_with_retry(|| crate::pipe_proto::connect(&endpoint));
    stream.write_all(b"hello\n").expect("write request");
    stream.flush().expect("flush request");
    let mut reply = String::new();
    BufReader::new(&stream)
        .read_line(&mut reply)
        .expect("read reply");
    assert_eq!(reply.trim(), "reply:hello");
}

/// Windows client parity regression: a server that accepts and
/// answers far too late must surface as a timed-out `Failed`
/// attempt from the client's own `IdleReadGuard` watchdog — not
/// block the exchange until the late reply arrives (the old
/// timeout-free behaviour), and never as `NoInstance`.
#[cfg(windows)]
#[test]
fn windows_client_times_out_waiting_for_a_silent_server() {
    use super::platform::serve as platform_serve;
    use crate::pipe_proto::try_request_endpoint;
    use std::time::Instant;

    let (_directory, endpoint) = test_endpoint("silentclient");
    assert!(
        platform_serve(&endpoint, |line: &str| {
            // Answer far too late for the client's 400 ms budget.
            std::thread::sleep(Duration::from_secs(3));
            format!("reply:{line}")
        }),
        "bind pipe"
    );

    let request = Request::new(&["vm", "status"], Vec::new(), false, false);
    let started = Instant::now();
    let attempt = try_request_endpoint(&endpoint, &request, Duration::from_millis(400));
    assert!(
        matches!(
            &attempt,
            PipeAttempt::Failed(reason)
                if reason.contains("timed out") && reason.contains("waiting for the instance reply")
        ),
        "silent server must time out as Failed, got {attempt:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "client waited for the late reply instead of timing out"
    );
}

/// The handler's acceptance rule: a read only counts when the
/// watchdog race was won, bytes arrived, and the line completed before
/// the absolute deadline.
#[test]
fn a_line_completed_past_the_deadline_is_rejected() {
    use super::line_accepted;
    use std::time::{Duration, Instant};

    let deadline = Instant::now();
    let before = deadline - Duration::from_millis(1);
    let after = deadline + Duration::from_millis(1);
    assert!(line_accepted(true, 5, before, deadline));
    assert!(
        !line_accepted(true, 5, after, deadline),
        "a slow-drip line that only completed past the deadline is dropped"
    );
    assert!(
        !line_accepted(false, 5, before, deadline),
        "the watchdog claimed the read first"
    );
    assert!(
        !line_accepted(true, 0, before, deadline),
        "EOF carries no line"
    );
}
