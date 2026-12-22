use crate::Message;
use crate::pipe_bridge::PipeRequest;
use crate::pipe_proto::PipeAttempt;
use crate::pipe_proto::Request;
use crate::pipe_proto::Response;
use crate::pipe_proto::try_request;
use crate::pipe_server::serve;
use crate::update;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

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

/// One test instance of the update loop: consumes requests arriving on a
/// really served endpoint and answers them the way the app does.
struct TestLoop {
    studio: crate::Studio,
    inbox: tokio::sync::mpsc::Receiver<PipeRequest>,
}

impl TestLoop {
    /// Binds `root`'s endpoint and boots the reducer state next to it.
    fn start(root: &Path) -> Self {
        let (requests, inbox) = tokio::sync::mpsc::channel(crate::pipe_server::MAX_QUEUED_REQUESTS);
        assert!(serve(root.to_path_buf(), requests), "bind pipe");
        Self {
            studio: crate::test_support::boot_with_root(root),
            inbox,
        }
    }

    /// Handles the next request: the request message through the reducer,
    /// then - when the reducer spawned a worker - the real blocking half the
    /// iced executor would run and its completion message through the
    /// reducer again. Returns the request-handling task's units.
    fn answer_next(&mut self) -> usize {
        let pipe_request = self.inbox.blocking_recv().expect("pipe request");
        let request = pipe_request.request.clone();
        let reply = pipe_request.reply.clone();
        let task = update(&mut self.studio, Message::PipeCommand(pipe_request));
        let units = task.units();
        drop(task);
        // Focus and ping are answered inline; everything else ran on the
        // worker the reducer just spawned.
        if units > 0
            && !matches!(request.cmd.as_slice(), [only] if only == "focus" || only == "ping")
        {
            // The app's executor is async; this sync harness drives exactly
            // the same worker future on a small runtime instead of
            // re-implementing its body.
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime");
            let completion = runtime.block_on(crate::actions::run_pipe_command(
                self.studio.portable_root.clone(),
                request,
                reply,
            ));
            let _ = update(&mut self.studio, completion);
        }
        units
    }
}

/// The whole chain: a client on the pipe, the serving thread, the request
/// queue, the reducer and the reply channel back to the client. A status
/// request executes through the reducer's worker; a focus request is a UI
/// action applied inline (the window state flips without a tick).
#[test]
fn a_request_round_trips_through_the_update_loop() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().to_path_buf();
    let mut running = TestLoop::start(&root);

    let request = Request::new(&["vm", "status"], Vec::new(), true, false);
    let client = {
        let root = root.clone();
        let request = request.clone();
        std::thread::spawn(move || request_with_retry(&root, &request))
    };
    let units = running.answer_next();
    assert!(units > 0, "a status request goes through the worker");
    let response = client.join().expect("client thread");
    assert!(response.ok, "error: {:?}", response.error);
    assert_eq!(response.data.expect("data")["launched"], false);

    running.studio.tray.hidden = true;
    let focus = Request::new(&["focus"], Vec::new(), false, false);
    let client = {
        let root = root.clone();
        std::thread::spawn(move || request_with_retry(&root, &focus))
    };
    let units = running.answer_next();
    assert!(units > 0, "focus schedules the window task");
    let response = client.join().expect("client thread");
    assert!(response.ok, "error: {:?}", response.error);
    assert_eq!(response.data.expect("data")["focused"], true);
    assert!(
        !running.studio.tray.hidden,
        "focus restored the window state in the reducer"
    );
}

/// A served command's reply carries the same human rendering the local
/// executor prints, so a text-mode `--cli` client has something to show;
/// the structured `data` is unchanged.
#[test]
fn a_served_reply_carries_the_human_rendering() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().to_path_buf();
    let mut running = TestLoop::start(&root);

    let request = Request::new(&["vm", "status"], Vec::new(), false, false);
    let local = crate::cli_cmd::execute(
        &root,
        &request.cmd,
        &request.args,
        &crate::cli_cmd::flags_from_request(&request),
    );
    assert!(!local.human.is_empty(), "status renders human text");
    let client = {
        let root = root.clone();
        let request = request.clone();
        std::thread::spawn(move || request_with_retry(&root, &request))
    };
    assert!(running.answer_next() > 0);
    let response = client.join().expect("client thread");
    assert!(response.ok, "error: {:?}", response.error);
    assert_eq!(response.human.as_deref(), Some(local.human.as_str()));
    assert_eq!(response.data.expect("data"), local.data);
}

/// The `--cli` client keeps that rendering in its outcome (text mode
/// prints it, `--json` ignores it in the renderer), while the
/// MCP-facing `dispatch` stays data-only so tool text is unchanged.
#[test]
fn the_cli_client_surfaces_the_served_human_rendering() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().to_path_buf();
    let mut running = TestLoop::start(&root);
    let path = vec![String::from("vm"), String::from("status")];

    let cli_client = {
        let root = root.clone();
        let path = path.clone();
        std::thread::spawn(move || {
            crate::cli_cmd::dispatch_for_cli(&root, &path, &[], &crate::cli_cmd::Flags::default())
        })
    };
    assert!(running.answer_next() > 0);
    let outcome = cli_client.join().expect("client thread");
    assert_eq!(outcome.code, 0);
    assert!(
        !outcome.human.is_empty(),
        "the --cli client keeps the served rendering: {outcome:?}"
    );

    let programmatic = {
        let root = root.clone();
        std::thread::spawn(move || {
            crate::cli_cmd::dispatch(&root, &path, &[], &crate::cli_cmd::Flags::default())
        })
    };
    assert!(running.answer_next() > 0);
    let outcome = programmatic.join().expect("client thread");
    assert_eq!(outcome.code, 0);
    assert_eq!(
        outcome.human, "",
        "programmatic callers (MCP) keep the data-only outcome"
    );
}

/// A request at protocol v2 naming another VM reaches the executor with that
/// target, and the reply carries the requested VM's status (not the
/// default's) - the reducer, not the connection thread, owns the choice.
#[test]
fn the_reducer_targets_the_v2_vm() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().to_path_buf();
    write_two_vm_fixture(&root);
    let mut running = TestLoop::start(&root);

    let mut request = Request::new(&["vm", "status"], Vec::new(), true, false);
    request.vm = Some(String::from("other-vm"));
    let client = {
        let root = root.clone();
        let request = request.clone();
        std::thread::spawn(move || request_with_retry(&root, &request))
    };
    assert!(running.answer_next() > 0);
    let response = client.join().expect("client thread");
    assert!(response.ok, "error: {:?}", response.error);
    let data = response.data.expect("data");
    assert_eq!(data["name"], "other-vm");
    assert_eq!(data["launched"], false);
}

/// Two VM folders on a temp root, for the v2 `vm` target test.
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

/// Slow-drip guard for the absolute deadline on both platforms: one byte
/// every 600 ms keeps arriving inside any per-read slice, but the line
/// must still die at the 2 s test deadline - the newline sent after it is
/// never processed and the connection is closed.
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
/// attempt from the client's own `IdleReadGuard` watchdog - not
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
