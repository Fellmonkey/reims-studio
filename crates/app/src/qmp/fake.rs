//! Fake QMP peer for tests: a scripted server behind the real client.
//!
//! Compiled only under test (the `mod fake` declaration in `qmp.rs` is
//! `cfg(test)`); moved verbatim out of `qmp.rs` so the production session
//! code stays readable. The `crate::qmp::...` paths tests already use are
//! preserved by re-exports in `qmp.rs`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(windows)]
use uds_windows::UnixStream;

use super::{invalidate_qmp_session, lock_unpoisoned};

/// Serializes tests that drive the one global QMP session (or a private
/// `connect_unix` dial, which invalidates it): run in parallel they would
/// drop each other's cached connection and kill each other's fake server.
#[cfg(test)]
pub(crate) static TEST_SESSION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Takes [`TEST_SESSION_LOCK`], recovering from poison so one panicking
/// session test does not cascade into every later one.
///
/// Also invalidates the cached QMP session: a previous test's cached
/// connection must never be reused by (or dropped under) this test, so
/// every session-driving test starts from an empty cache.
#[cfg(test)]
pub(crate) fn lock_for_test() -> std::sync::MutexGuard<'static, ()> {
    let guard = lock_unpoisoned(&TEST_SESSION_LOCK);
    invalidate_qmp_session();
    guard
}

/// What the fake QMP peer should do with one command request.
#[cfg(test)]
pub(crate) enum FakeAction {
    /// Defer to the harness's session-layer auto-reply for this command:
    /// `{"return":{}}` for `qmp_capabilities`, the paused shape for
    /// `query-status`, and `{"return":{}}` for anything else. Handlers
    /// return this for commands they do not script; returning any other
    /// action for `qmp_capabilities`/`query-status` overrides the
    /// auto-reply (handler-first semantics).
    AutoReply,
    /// Write this reply (newline-terminated JSON) and keep serving.
    Reply(serde_json::Value),
    /// Write this reply, then close the connection.
    ReplyThenClose(serde_json::Value),
    /// Close the connection without replying (a dropped connection the
    /// client cannot distinguish from QEMU vanishing mid-command).
    DropWithoutReply,
}

/// Read timeout given to every accepted fake-QMP stream (read only —
/// the serve loop never sets a write timeout), so a regression fails
/// the test instead of hanging the suite forever.
#[cfg(test)]
const FAKE_QMP_TIMEOUT: Duration = Duration::from_secs(10);

/// Streams a fake QMP peer may serve: TCP (legacy port tests) and the
/// `reims-ctl` Unix socket on either platform flavour. The timeout setter
/// is the only operation the serve loop needs beyond `Read`/`Write`.
#[cfg(test)]
pub(crate) trait FakeQmpStream: Read + Write {
    fn fake_set_read_timeout(&mut self, timeout: Duration) -> std::io::Result<()>;
}

#[cfg(test)]
impl FakeQmpStream for TcpStream {
    fn fake_set_read_timeout(&mut self, timeout: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(timeout))
    }
}

#[cfg(unix)]
#[cfg(test)]
impl FakeQmpStream for UnixStream {
    fn fake_set_read_timeout(&mut self, timeout: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(timeout))
    }
}

#[cfg(windows)]
#[cfg(test)]
impl FakeQmpStream for UnixStream {
    fn fake_set_read_timeout(&mut self, timeout: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(timeout))
    }
}

/// Binds the fake-QMP Unix listener at `path`, on whichever stream type
/// this platform's QMP client dials.
#[cfg(unix)]
#[cfg(test)]
pub(crate) fn bind_fake_qmp_socket(
    path: &Path,
) -> std::io::Result<std::os::unix::net::UnixListener> {
    std::os::unix::net::UnixListener::bind(path)
}

#[cfg(windows)]
#[cfg(test)]
pub(crate) fn bind_fake_qmp_socket(path: &Path) -> std::io::Result<uds_windows::UnixListener> {
    uds_windows::UnixListener::bind(path)
}

/// Listeners a fake-QMP accept loop may serve: the platform Unix listener
/// [`bind_fake_qmp_socket`] returns on either flavour.
#[cfg(test)]
pub(crate) trait FakeQmpListener {
    type Stream: FakeQmpStream;
    fn fake_accept(&self) -> std::io::Result<Self::Stream>;
}

#[cfg(unix)]
#[cfg(test)]
impl FakeQmpListener for std::os::unix::net::UnixListener {
    type Stream = UnixStream;

    fn fake_accept(&self) -> std::io::Result<Self::Stream> {
        self.accept().map(|(stream, _addr)| stream)
    }
}

#[cfg(windows)]
#[cfg(test)]
impl FakeQmpListener for uds_windows::UnixListener {
    type Stream = UnixStream;

    fn fake_accept(&self) -> std::io::Result<Self::Stream> {
        self.accept().map(|(stream, _addr)| stream)
    }
}

/// Serves successive connections on `listener` until `stop` is set, then
/// returns every captured request plus the number of served connections.
///
/// Real QEMU accepts a fresh QMP connection after the previous one drops,
/// and the production session cache can drop and redial mid-test (a
/// parallel test invalidating the shared session, an idle-ping redial):
/// accepting only the first connection turned such a redial into a refused
/// unix connect (and, through the TCP fallback on port 0, `os error
/// 10049`). The caller ends the loop by setting `stop` and waking the
/// blocking accept with [`wake_fake_qmp_listener`]; that wake connection
/// is accepted and discarded, never served or counted.
#[cfg(test)]
pub(crate) fn serve_fake_qmp_listener<L, F>(
    listener: L,
    stop: &std::sync::atomic::AtomicBool,
    mut handler: F,
) -> (Vec<serde_json::Value>, usize)
where
    L: FakeQmpListener,
    F: FnMut(&serde_json::Value, &mut Vec<serde_json::Value>) -> FakeAction,
{
    let mut captured_all = Vec::new();
    let mut connections = 0;
    loop {
        let stream = listener.fake_accept().expect("fake qmp accept");
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        connections += 1;
        captured_all.extend(serve_fake_qmp(stream, &mut handler));
    }
    (captured_all, connections)
}

/// Wakes a [`serve_fake_qmp_listener`] loop blocked in `accept` (after the
/// caller sets its stop flag) with a throwaway connection.
#[cfg(test)]
pub(crate) fn wake_fake_qmp_listener(path: &Path) -> std::io::Result<()> {
    UnixStream::connect(path).map(|_stream| ())
}

/// Serves one accepted fake-QMP connection: greeting first, then every
/// request is offered to `handler` (handler-first). When the handler
/// returns [`FakeAction::AutoReply`] for `qmp_capabilities` or
/// `query-status`, the harness answers with its session-layer
/// auto-reply — `{"return":{}}` for capabilities and the paused shape
/// (`{"status":"paused","running":false}`) for query-status — which is
/// what the cached-session layer's validation pings need; any other
/// action the handler returns for those commands overrides the
/// auto-reply, so a test can script a deliberate `query-status` answer
/// (e.g. suspend's still-running refusal) instead of only ever seeing
/// "paused". Every request — auto-replied ones included — is appended
/// to the captured list *before* the handler runs (so handlers can
/// assert on the sequence so far) and the full list is returned when
/// the connection ends; handlers asserting on command identity must
/// therefore filter auto-replied session commands out of `captured`
/// themselves.
#[cfg(test)]
pub(crate) fn serve_fake_qmp<S, F>(mut stream: S, mut handler: F) -> Vec<serde_json::Value>
where
    S: FakeQmpStream,
    F: FnMut(&serde_json::Value, &mut Vec<serde_json::Value>) -> FakeAction,
{
    stream
        .fake_set_read_timeout(FAKE_QMP_TIMEOUT)
        .expect("fake qmp read timeout");
    let mut reader = BufReader::new(stream);
    reader
        .get_mut()
        .write_all(b"{\"QMP\":{\"version\":{\"qemu\":{\"major\":11}}}}\n")
        .expect("fake qmp greeting");
    reader.get_mut().flush().expect("fake qmp greeting flush");
    let mut captured: Vec<serde_json::Value> = Vec::new();
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            // The read timeout is only a hang-guard: a peer idle past it
            // (a starved client thread that has not hung up yet) ends the
            // connection like EOF, and the caller's assertions on the
            // captured commands decide whether the run actually failed.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                break;
            }
            Err(error) => panic!("fake qmp read command: {error}"),
        }
        let request: serde_json::Value =
            serde_json::from_str(line.trim()).expect("fake qmp command is JSON");
        captured.push(request.clone());
        // Handler-first: the handler sees every command (including the
        // session-layer ones) and decides; `AutoReply` defers to the
        // harness defaults below.
        let action = handler(&request, &mut captured);
        let action = match action {
            FakeAction::AutoReply => FakeAction::Reply(if request["execute"] == "query-status" {
                serde_json::json!({"return": {"status": "paused", "running": false}})
            } else {
                serde_json::json!({"return": {}})
            }),
            other => other,
        };
        match action {
            FakeAction::Reply(reply) => {
                reader
                    .get_mut()
                    .write_all(format!("{reply}\n").as_bytes())
                    .expect("fake qmp reply");
                reader.get_mut().flush().expect("fake qmp reply flush");
            }
            FakeAction::ReplyThenClose(reply) => {
                reader
                    .get_mut()
                    .write_all(format!("{reply}\n").as_bytes())
                    .expect("fake qmp reply");
                reader.get_mut().flush().expect("fake qmp reply flush");
                break;
            }
            FakeAction::DropWithoutReply => break,
            // Unreachable: `AutoReply` is rewritten to `Reply` above.
            FakeAction::AutoReply => unreachable!("AutoReply rewritten above"),
        }
    }
    captured
}
