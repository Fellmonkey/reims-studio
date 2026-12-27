//! Scripted fake QMP server and assertion helpers for the multiplexer tests.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::qmp::{FakeQmpStream, bind_fake_qmp_socket, wake_fake_qmp_listener};
use crate::stream_engine::qmp_mux::{
    QmpMux, QmpMuxConfig, QmpMuxError, QmpMuxHandle, QmpMuxState, QmpPriority, QmpReply,
};

/// What the fake server does with one received command.
pub(crate) enum Action {
    /// `{"return":{}}`, plus `{"return":{"id":<arguments.id>}}` when the
    /// command carries an `arguments.id` marker.
    Auto,
    /// Reply with this value and keep the connection open.
    Reply(Value),
    /// Write these raw bytes verbatim (for split-line framing tests).
    Raw(Vec<u8>),
    /// Close the connection without replying.
    Close,
}

/// Listener abstraction over the platform Unix listener used by the fake.
trait TestListener {
    type Stream: FakeQmpStream + Send + 'static;
    fn test_accept(&self) -> std::io::Result<Self::Stream>;
}

#[cfg(unix)]
impl TestListener for std::os::unix::net::UnixListener {
    type Stream = std::os::unix::net::UnixStream;

    fn test_accept(&self) -> std::io::Result<Self::Stream> {
        self.accept().map(|(stream, _address)| stream)
    }
}

#[cfg(windows)]
impl TestListener for uds_windows::UnixListener {
    type Stream = uds_windows::UnixStream;

    fn test_accept(&self) -> std::io::Result<Self::Stream> {
        self.accept().map(|(stream, _address)| stream)
    }
}

/// Everything the fake server observed, shared with the test thread.
#[derive(Default)]
pub(crate) struct ServerLog {
    /// Connections accepted so far (1-based numbering in [`Self::entries`]).
    pub(crate) connections: usize,
    /// Every command received, including `qmp_capabilities`, with its
    /// 1-based connection number.
    entries: Vec<(usize, Value)>,
}

impl ServerLog {
    /// All entries including handshakes, as `(connection, command)`.
    pub(crate) fn entries(&self) -> &[(usize, Value)] {
        &self.entries
    }

    /// Non-handshake commands in arrival order.
    pub(crate) fn commands(&self) -> Vec<Value> {
        self.entries
            .iter()
            .filter(|(_, command)| execute_name(command) != Some("qmp_capabilities"))
            .map(|(_, command)| command.clone())
            .collect()
    }

    /// `arguments.id` markers of non-handshake commands, in arrival order.
    pub(crate) fn ids(&self) -> Vec<u64> {
        self.commands()
            .iter()
            .filter_map(|command| command.pointer("/arguments/id").and_then(Value::as_u64))
            .collect()
    }
}

/// In-process fake QMP endpoint bound to a Unix-domain socket.
pub(crate) struct TestServer {
    socket: PathBuf,
    _directory: Option<tempfile::TempDir>,
    stop: Arc<AtomicBool>,
    log: Arc<Mutex<ServerLog>>,
    thread: Option<JoinHandle<()>>,
}

impl TestServer {
    /// Binds a fresh temporary socket and starts serving.
    pub(crate) fn new<H>(handler: H) -> Self
    where
        H: FnMut(&Value, usize) -> Action + Send + 'static,
    {
        let directory = tempfile::tempdir().expect("tempdir for fake QMP");
        let socket = directory.path().join("qmp.sock");
        let mut server = Self::bind_at(socket, handler);
        server._directory = Some(directory);
        server
    }

    /// Binds the fake endpoint at an existing path (the directory must
    /// already exist).
    pub(crate) fn bind_at<H>(socket: PathBuf, handler: H) -> Self
    where
        H: FnMut(&Value, usize) -> Action + Send + 'static,
    {
        let listener = bind_fake_qmp_socket(&socket).expect("bind fake QMP socket");
        let stop = Arc::new(AtomicBool::new(false));
        let log = Arc::new(Mutex::new(ServerLog::default()));
        let thread_stop = Arc::clone(&stop);
        let thread_log = Arc::clone(&log);
        let thread = std::thread::Builder::new()
            .name(String::from("reims-test-fake-qmp"))
            .spawn(move || serve(listener, &thread_stop, &thread_log, handler))
            .expect("spawn fake QMP server thread");
        Self {
            socket,
            _directory: None,
            stop,
            log,
            thread: Some(thread),
        }
    }

    pub(crate) fn socket(&self) -> &Path {
        &self.socket
    }

    pub(crate) fn log(&self) -> MutexGuard<'_, ServerLog> {
        lock(&self.log)
    }

    /// Stops the accept loop and joins the server thread.
    pub(crate) fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.stop.store(true, Ordering::SeqCst);
            // Wake a server blocked in accept.
            let _ = wake_fake_qmp_listener(&self.socket);
            let joined = thread.join();
            assert!(joined.is_ok(), "fake QMP server thread panicked");
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if self.thread.is_none() {
            return;
        }
        self.stop.store(true, Ordering::SeqCst);
        let _ = wake_fake_qmp_listener(&self.socket);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve<L, H>(listener: L, stop: &AtomicBool, log: &Mutex<ServerLog>, mut handler: H)
where
    L: TestListener,
    H: FnMut(&Value, usize) -> Action,
{
    let mut connection = 0_usize;
    while !stop.load(Ordering::SeqCst) {
        let Ok(stream) = listener.test_accept() else {
            break;
        };
        if stop.load(Ordering::SeqCst) {
            break;
        }
        connection += 1;
        lock(log).connections = connection;
        // Per-connection errors (client hangup, guard timeout) end only
        // this connection; the accept loop continues.
        let _ = serve_connection(stream, connection, stop, log, &mut handler);
    }
}

fn serve_connection<S, H>(
    stream: S,
    connection: usize,
    stop: &AtomicBool,
    log: &Mutex<ServerLog>,
    handler: &mut H,
) -> std::io::Result<()>
where
    S: FakeQmpStream,
    H: FnMut(&Value, usize) -> Action,
{
    let mut reader = BufReader::new(stream);
    reader
        .get_mut()
        .write_all(b"{\"QMP\":{\"version\":{\"qemu\":{\"major\":11}},\"capabilities\":[]}}\n")?;
    reader.get_mut().flush()?;
    reader
        .get_mut()
        .fake_set_read_timeout(Duration::from_millis(50))?;
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error),
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(request) = serde_json::from_str::<Value>(trimmed) else {
            return Ok(());
        };
        lock(log).entries.push((connection, request.clone()));
        let action = match handler(&request, connection) {
            Action::Auto => Action::Reply(default_reply(&request)),
            other => other,
        };
        match action {
            Action::Reply(reply) => write_reply(reader.get_mut(), &reply)?,
            Action::Raw(bytes) => {
                reader.get_mut().write_all(&bytes)?;
                reader.get_mut().flush()?;
            }
            Action::Close => return Ok(()),
            Action::Auto => return Ok(()),
        }
    }
}

fn default_reply(request: &Value) -> Value {
    if execute_name(request) == Some("qmp_capabilities") {
        return json!({ "return": {} });
    }
    match request.pointer("/arguments/id") {
        Some(id) => json!({ "return": { "id": id } }),
        None => json!({ "return": {} }),
    }
}

fn write_reply<S: Write>(writer: &mut S, reply: &Value) -> std::io::Result<()> {
    let mut line = serde_json::to_string(reply).map_err(std::io::Error::other)?;
    line.push('\n');
    writer.write_all(line.as_bytes())?;
    writer.flush()
}

fn execute_name(command: &Value) -> Option<&str> {
    command.get("execute").and_then(Value::as_str)
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Timing knobs for tests: sub-second timeouts and a fast reconnect cycle.
pub(crate) fn test_config() -> QmpMuxConfig {
    QmpMuxConfig {
        handshake_timeout: Duration::from_millis(800),
        command_timeout: Duration::from_millis(400),
        lifecycle_timeout: Duration::from_millis(900),
        reconnect_min: Duration::from_millis(20),
        reconnect_max: Duration::from_millis(80),
        join_timeout: Duration::from_millis(800),
    }
}

pub(crate) fn spawn_mux(server: &TestServer) -> QmpMuxHandle {
    QmpMux::spawn_with(server.socket().to_path_buf(), test_config()).expect("spawn QMP mux")
}

pub(crate) fn wait_for<F>(mut condition: F, what: &str)
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub(crate) fn wait_ready(mux: &QmpMuxHandle) {
    wait_for(|| mux.state() == QmpMuxState::Ready, "QMP mux Ready");
}

/// Generic command carrying an `arguments.id` echo marker.
pub(crate) fn ctl(id: u64) -> Value {
    json!({ "execute": "test", "arguments": { "id": id } })
}

pub(crate) fn lifecycle(command: &str, id: u64) -> Value {
    json!({ "execute": command, "arguments": { "id": id } })
}

pub(crate) fn move_events(x: u16) -> Vec<Value> {
    vec![
        json!({ "type": "abs", "data": { "axis": "x", "value": x } }),
        json!({ "type": "abs", "data": { "axis": "y", "value": 100 } }),
    ]
}

pub(crate) fn wheel_events(button: &str) -> Vec<Value> {
    vec![json!({ "type": "btn", "data": { "button": button, "down": true } })]
}

pub(crate) fn key_up_events(qcode: &str) -> Vec<Value> {
    vec![json!({
        "type": "key",
        "data": { "down": false, "key": { "type": "qcode", "data": qcode } },
    })]
}

pub(crate) fn button_up_events(button: &str) -> Vec<Value> {
    vec![json!({ "type": "btn", "data": { "button": button, "down": false } })]
}

/// Short label for an `input-send-event` command so tests can assert on the
/// sequence actually sent: `move:<x>`, `key:<qcode>:<down>`,
/// `btn:<button>:<down>`.
pub(crate) fn event_tag(command: &Value) -> String {
    let Some(events) = command
        .pointer("/arguments/events")
        .and_then(Value::as_array)
    else {
        return String::from("?");
    };
    let mut parts = Vec::new();
    for event in events {
        match event.get("type").and_then(Value::as_str) {
            Some("abs") => {
                if event.pointer("/data/axis").and_then(Value::as_str) == Some("x") {
                    let value = event
                        .pointer("/data/value")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    parts.push(format!("move:{value}"));
                }
            }
            Some("key") => {
                let qcode = event
                    .pointer("/data/key/data")
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                let down = event
                    .pointer("/data/down")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                parts.push(format!("key:{qcode}:{down}"));
            }
            Some("btn") => {
                let button = event
                    .pointer("/data/button")
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                let down = event
                    .pointer("/data/down")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                parts.push(format!("btn:{button}:{down}"));
            }
            _ => parts.push(String::from("other")),
        }
    }
    parts.join(",")
}

pub(crate) fn event_tags(log: &ServerLog) -> Vec<String> {
    log.commands()
        .iter()
        .filter(|command| execute_name(command) == Some("input-send-event"))
        .map(event_tag)
        .collect()
}

pub(crate) fn receive(
    receiver: &mut oneshot::Receiver<Result<QmpReply, QmpMuxError>>,
) -> Result<QmpReply, QmpMuxError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match receiver.try_recv() {
            Ok(result) => return result,
            Err(oneshot::error::TryRecvError::Closed) => {
                panic!("mux dropped the reply channel without a result");
            }
            Err(oneshot::error::TryRecvError::Empty) => {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for a mux reply"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

pub(crate) fn assert_pending(receiver: &mut oneshot::Receiver<Result<QmpReply, QmpMuxError>>) {
    match receiver.try_recv() {
        Err(oneshot::error::TryRecvError::Empty) => {}
        Err(oneshot::error::TryRecvError::Closed) => {
            panic!("mux dropped the reply channel without a result");
        }
        Ok(result) => panic!("expected a pending command, got {result:?}"),
    }
}

pub(crate) fn expect_ok(
    receiver: &mut oneshot::Receiver<Result<QmpReply, QmpMuxError>>,
) -> QmpReply {
    match receive(receiver) {
        Ok(reply) => reply,
        Err(error) => panic!("expected Ok reply, got {error:?}"),
    }
}

pub(crate) fn expect_err(
    receiver: &mut oneshot::Receiver<Result<QmpReply, QmpMuxError>>,
) -> QmpMuxError {
    match receive(receiver) {
        Err(error) => error,
        Ok(reply) => panic!("expected Err, got {reply:?}"),
    }
}

pub(crate) fn expect_id(receiver: &mut oneshot::Receiver<Result<QmpReply, QmpMuxError>>, id: u64) {
    assert_eq!(expect_ok(receiver).value(), &json!({ "id": id }));
}

pub(crate) fn request_ids(
    mux: &QmpMuxHandle,
    priority: QmpPriority,
    ids: impl IntoIterator<Item = u64>,
) -> Vec<oneshot::Receiver<Result<QmpReply, QmpMuxError>>> {
    ids.into_iter()
        .map(|id| mux.request(priority, ctl(id)))
        .collect()
}
