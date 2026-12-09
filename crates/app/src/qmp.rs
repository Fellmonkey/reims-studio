//! Minimal QMP client shared by the screen preview and suspend/resume.
//!
//! `reims-ctl` gives QEMU a Unix-domain QMP socket even on Windows, so the
//! socket is tried first; the TCP port from `settings.toml` is only a
//! fallback for engines that still publish QMP over TCP. This module owns
//! the connection, greeting and reply framing; callers own the commands
//! they send (`screendump`, migration, `quit`, …) over one connection.
//!
//! It also owns the one spelling table for key chords: both the CLI `key`
//! command and the guest-bootstrap typer spell chords through
//! [`parse_key_chord`], so `cmd+c` means Cmd+C everywhere.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(windows)]
use uds_windows::UnixStream;

const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);

/// The endpoint a dial actually reached: the `reims-ctl` Unix socket, or
/// the legacy TCP fallback port. Cached alongside the session and
/// consulted on reuse (see `endpoint_reusable`): a socket session may
/// be reused for any incoming port, while a TCP-fallback session may
/// only be reused when the incoming key's port is the port it actually
/// dialed. It never participates in session identity itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedEndpoint {
    Socket,
    Tcp(u16),
}

/// Locks `mutex`, recovering the inner value from a poisoned lock: the
/// session mutex guards a connection, not an invariant a panicking
/// holder could corrupt beyond dropping the cached reader.
pub(crate) fn lock_unpoisoned<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// One QMP connection: the Unix socket used by `reims-ctl`, or legacy TCP.
pub(crate) enum QmpStream {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl QmpStream {
    /// Opens the `reims-ctl` socket first; only then tries the configured
    /// port. The timeouts apply from the first byte: callers negotiating
    /// over a busy QEMU main loop (the long-lived session) must not race a
    /// short dial-per-op default while waiting for the greeting.
    fn open_with_timeout(
        socket: Option<&Path>,
        port: u16,
        timeout: Duration,
    ) -> Result<(Self, ResolvedEndpoint), String> {
        if let Some(path) = socket
            && let Ok(stream) = UnixStream::connect(path)
        {
            let stream = Self::with_timeouts(Self::Unix(stream), timeout)?;
            return Ok((stream, ResolvedEndpoint::Socket));
        }
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)
            .map_err(|error| format!("QMP is not answering: {error}"))?;
        let stream = Self::with_timeouts(Self::Tcp(stream), timeout)?;
        Ok((stream, ResolvedEndpoint::Tcp(port)))
    }

    fn with_timeouts(stream: Self, timeout: Duration) -> Result<Self, String> {
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        Ok(stream)
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<(), String> {
        let result = match self {
            Self::Unix(stream) => stream.set_read_timeout(timeout),
            Self::Tcp(stream) => stream.set_read_timeout(timeout),
        };
        result.map_err(|error| format!("cannot set QMP timeout: {error}"))
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> Result<(), String> {
        let result = match self {
            Self::Unix(stream) => stream.set_write_timeout(timeout),
            Self::Tcp(stream) => stream.set_write_timeout(timeout),
        };
        result.map_err(|error| format!("cannot set QMP timeout: {error}"))
    }
}

impl Read for QmpStream {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Unix(stream) => stream.read(buffer),
            Self::Tcp(stream) => stream.read(buffer),
        }
    }
}

impl Write for QmpStream {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Unix(stream) => stream.write(buffer),
            Self::Tcp(stream) => stream.write(buffer),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Unix(stream) => stream.flush(),
            Self::Tcp(stream) => stream.flush(),
        }
    }
}

/// Connects to a QMP Unix socket and negotiates capabilities.
///
/// Used by live suspend/resume, which drives several commands over one
/// connection instead of the single screendump [`capture`] sends.
pub(crate) fn connect_unix(
    socket: &Path,
    io_timeout: Duration,
) -> Result<BufReader<QmpStream>, String> {
    // A private dial takes over the single QMP slot: drop the cached
    // session first so its connection does not block this one's greeting
    // (QEMU's socket chardev accepts one client at a time).
    invalidate_qmp_session();
    let stream = UnixStream::connect(socket)
        .map_err(|error| format!("QMP socket is not answering: {error}"))?;
    // The caller's timeout covers the greeting too: a busy QEMU can take
    // longer than the dial-per-op default just to accept and answer.
    let stream = QmpStream::with_timeouts(QmpStream::Unix(stream), io_timeout)?;
    let mut reader = BufReader::new(stream);
    read_greeting(&mut reader)?;
    send(
        &mut reader,
        &serde_json::json!({ "execute": "qmp_capabilities" }),
    )?;
    expect_success(read_reply(&mut reader)?)?;
    Ok(reader)
}

/// Where a cached QMP session connects: the engine socket, or the legacy
/// TCP port when no socket path is known.
///
/// Identity and dialing are separate concerns here: `port` is stored
/// exactly as given so a fresh dial can still fall back to the legacy TCP
/// port when the socket connect fails (the preview passes its configured
/// port for exactly that fallback). Equality ignores the port whenever
/// a socket is present — the preview passes the configured port while
/// input callers pass 0, and treating those as different sessions
/// dropped and redialed on every alternation (losing keystrokes to
/// greeting races). Without a socket the port *is* the address, so it
/// participates in equality. Reuse additionally checks the cached
/// [`ResolvedEndpoint`] (`endpoint_reusable`): a session that actually
/// reached TCP port N is only reused for a key whose port is N, even
/// though the keys themselves compare equal.
#[derive(Clone, Debug)]
pub(crate) struct SessionKey {
    socket: Option<std::path::PathBuf>,
    port: u16,
}

impl PartialEq for SessionKey {
    fn eq(&self, other: &Self) -> bool {
        match (&self.socket, &other.socket) {
            (Some(left), Some(right)) => left == right,
            (None, None) => self.port == other.port,
            _ => false,
        }
    }
}

impl Eq for SessionKey {}

impl SessionKey {
    /// Builds a session key, keeping `port` as-is for dialing: it is the
    /// TCP fallback address used when the socket connect fails, even when
    /// a socket is present. Cache identity ignores it in that case (see
    /// the [`PartialEq`] impl), so callers may pass their configured port
    /// or 0 interchangeably; a cached session that resolved to TCP is
    /// still only reused when this port matches the dialed one.
    pub(crate) fn new(socket: Option<std::path::PathBuf>, port: u16) -> Self {
        Self { port, socket }
    }
}

/// The one cached QMP session shared by the preview loop, the staged
/// paste confirmation and CLI input. Guarded for its whole operation so
/// commands from different features never interleave on the wire. The
/// instant stamps the last successful operation: a session used moments
/// ago needs no validation ping (per-character typing would otherwise
/// pay a query-status round-trip per keystroke).
type CachedSession = Option<(
    SessionKey,
    ResolvedEndpoint,
    BufReader<QmpStream>,
    std::time::Instant,
)>;

static QMP_SESSION: std::sync::Mutex<CachedSession> = std::sync::Mutex::new(None);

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
        if reader.read_line(&mut line).expect("fake qmp read command") == 0 {
            break;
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

/// How long a cached session may idle before the next use re-validates
/// it with a ping.
const SESSION_IDLE_PING_AFTER: Duration = Duration::from_secs(2);

/// Read/write timeout for the long-lived cached session, greeting
/// included. The dial-per-op default (2s) is too tight here: a screendump
/// encode on QEMU's main loop can stall replies — and the accept of a
/// fresh connection right after the previous one closed — past it, and a
/// spurious timeout must not look like a dead connection.
const SESSION_IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Whether a cached session that resolved to `resolved` may be reused
/// for `key` (identity already matched): a socket session is reusable
/// for any incoming port — the socket is the address — while a
/// TCP-fallback session is reusable only for the exact port it dialed.
fn endpoint_reusable(resolved: ResolvedEndpoint, key: &SessionKey) -> bool {
    resolved == ResolvedEndpoint::Socket || resolved == ResolvedEndpoint::Tcp(key.port)
}

fn open_session(key: &SessionKey) -> Result<(BufReader<QmpStream>, ResolvedEndpoint), String> {
    let (stream, resolved) =
        QmpStream::open_with_timeout(key.socket.as_deref(), key.port, SESSION_IO_TIMEOUT)?;
    let mut reader = BufReader::new(stream);
    read_greeting(&mut reader)?;
    send(
        &mut reader,
        &serde_json::json!({ "execute": "qmp_capabilities" }),
    )?;
    expect_success(read_reply(&mut reader)?)?;
    Ok((reader, resolved))
}

/// Outcome of validating a cached session before use. The stage matters:
/// a failed *write* proves the connection is dead (safe to redial; at
/// most a partial newline-less fragment may have been sent, which QEMU
/// cannot execute because commands are newline-framed), while a failed
/// *read* after a successful write is ambiguous — the previous command
/// may have executed — so the caller must neither run its op nor redial
/// into a possibly busy server.
enum SessionPing {
    Alive,
    Dead,
    Unresponsive,
}

fn session_ping(reader: &mut BufReader<QmpStream>) -> SessionPing {
    if send(reader, &serde_json::json!({ "execute": "query-status" })).is_err() {
        return SessionPing::Dead;
    }
    match read_reply(reader).and_then(expect_success) {
        Ok(()) => SessionPing::Alive,
        Err(_) => SessionPing::Unresponsive,
    }
}

/// Runs `op` on the cached QMP session for `key`, dialing a fresh
/// connection when the cache is empty, stale (ping fails), or for another
/// VM. The op runs exactly once and is never retried here: input commands
/// are not idempotent (a retried paste would paste twice), and callers
/// with idempotent ops (screendump) retry at their own layer. A failed op
/// drops the session so the next caller redials.
///
/// When the idle validation ping is `Unresponsive` (the ping write
/// succeeded but no reply arrived), this returns `Err` *without* dialing
/// a fresh connection and *without* running `op`: a previous reply may
/// still be in flight, so the session is dropped for the next caller to
/// redial cleanly.
///
/// `op` runs while the session lock is held, so it must never call
/// [`connect_unix`] or `with_qmp_session` (directly or indirectly):
/// both take the same lock — `connect_unix` via
/// [`invalidate_qmp_session`] — and would self-deadlock.
pub(crate) fn with_qmp_session<R>(
    key: &SessionKey,
    op: impl FnOnce(&mut BufReader<QmpStream>) -> Result<R, String>,
) -> Result<R, String> {
    let mut guard = lock_unpoisoned(&QMP_SESSION);
    // QEMU's socket chardev accepts one client at a time: a cached reader
    // that is being replaced (key mismatch or dead ping) must be dropped
    // *before* dialing, or the old connection stalls the new greeting.
    let (mut reader, resolved) = match guard.take() {
        Some((cached_key, cached_resolved, mut cached, last_ok))
            if cached_key == *key && endpoint_reusable(cached_resolved, key) =>
        {
            if last_ok.elapsed() <= SESSION_IDLE_PING_AFTER {
                (cached, cached_resolved)
            } else {
                match session_ping(&mut cached) {
                    SessionPing::Alive => (cached, cached_resolved),
                    SessionPing::Dead => {
                        drop(cached);
                        open_session(key)?
                    }
                    // Ambiguous: a previous reply may still be in flight.
                    // Drop the session without dialing or running the op
                    // (callers retry naturally on their next tick/next
                    // invocation).
                    SessionPing::Unresponsive => {
                        drop(cached);
                        return Err(String::from(
                            "QMP session unresponsive; will redial next time",
                        ));
                    }
                }
            }
        }
        Some((_, _, cached, _)) => {
            drop(cached);
            open_session(key)?
        }
        None => open_session(key)?,
    };
    match op(&mut reader) {
        Ok(value) => {
            *guard = Some((key.clone(), resolved, reader, std::time::Instant::now()));
            Ok(value)
        }
        Err(error) => Err(error),
    }
}

/// Drops the cached session, freeing the single QMP slot for a private
/// dial (suspend/resume flows that own their connection end to end).
pub(crate) fn invalidate_qmp_session() {
    let mut guard = lock_unpoisoned(&QMP_SESSION);
    *guard = None;
}

/// The QKeyCode(s) for one character on a US layout: lowercase and digits
/// plain, uppercase and shifted punctuation as shift+key. `None` when the
/// character has no key. The one table behind both the CLI typer and the
/// guest-bootstrap typer, so they cannot drift apart.
pub(crate) fn char_qcodes(character: char) -> Option<Vec<&'static str>> {
    const LETTERS: &str = "abcdefghijklmnopqrstuvwxyz";
    const DIGITS: &str = "0123456789";
    let (modified, base): (bool, &'static str) = match character {
        'a'..='z' => {
            let index = character as usize - 'a' as usize;
            (false, &LETTERS[index..index + 1])
        }
        'A'..='Z' => {
            let index = character as usize - 'A' as usize;
            (true, &LETTERS[index..index + 1])
        }
        '0'..='9' => {
            let index = character as usize - '0' as usize;
            (false, &DIGITS[index..index + 1])
        }
        ' ' => (false, "spc"),
        '\n' | '\r' => (false, "ret"),
        '\t' => (false, "tab"),
        '-' => (false, "minus"),
        '=' => (false, "equal"),
        '[' => (false, "bracket_left"),
        ']' => (false, "bracket_right"),
        ';' => (false, "semicolon"),
        '\'' => (false, "apostrophe"),
        '`' => (false, "grave_accent"),
        '\\' => (false, "backslash"),
        ',' => (false, "comma"),
        '.' => (false, "dot"),
        '/' => (false, "slash"),
        '!' => (true, "1"),
        '@' => (true, "2"),
        '#' => (true, "3"),
        '$' => (true, "4"),
        '%' => (true, "5"),
        '^' => (true, "6"),
        '&' => (true, "7"),
        '*' => (true, "8"),
        '(' => (true, "9"),
        ')' => (true, "0"),
        '_' => (true, "minus"),
        '+' => (true, "equal"),
        '{' => (true, "bracket_left"),
        '}' => (true, "bracket_right"),
        ':' => (true, "semicolon"),
        '"' => (true, "apostrophe"),
        '~' => (true, "grave_accent"),
        '|' => (true, "backslash"),
        '<' => (true, "comma"),
        '>' => (true, "dot"),
        '?' => (true, "slash"),
        _ => return None,
    };
    let mut keys = Vec::new();
    if modified {
        keys.push("shift");
    }
    keys.push(base);
    Some(keys)
}

/// Pause between successive keystrokes of one typed run. Sent
/// back-to-back, keys are lost between the guest keyboard device's polls
/// (observed live as dropped characters mid-string); every typer paces
/// with this one value so they cannot drift apart.
pub(crate) const KEY_PACE: Duration = Duration::from_millis(35);

/// Builds the one `send-key` command shape every typer uses, hold time
/// included: with none, the guest's keyboard polling can miss keys sent
/// back-to-back (observed live as dropped characters).
pub(crate) fn send_key_command(keys: &[&str]) -> serde_json::Value {
    serde_json::json!({
        "execute": "send-key",
        "arguments": {
            "keys": keys
                .iter()
                .map(|key| serde_json::json!({ "type": "qcode", "data": key }))
                .collect::<Vec<_>>(),
            "hold-time": 100,
        },
    })
}

/// Writes one QMP command as a newline-delimited JSON object.
pub(crate) fn send(
    reader: &mut BufReader<QmpStream>,
    command: &serde_json::Value,
) -> Result<(), String> {
    let mut line = serde_json::to_string(command).map_err(|error| error.to_string())?;
    line.push('\n');
    reader
        .get_mut()
        .write_all(line.as_bytes())
        .and_then(|()| reader.get_mut().flush())
        .map_err(|error| format!("QMP write failed: {error}"))
}

/// Reads QEMU's one-line QMP greeting.
pub(crate) fn read_greeting(reader: &mut BufReader<QmpStream>) -> Result<(), String> {
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| format!("QMP read failed: {error}"))?;
        if read == 0 {
            return Err(String::from("QEMU closed the QMP connection"));
        }
        if line.trim().is_empty() {
            continue;
        }
        return if line.contains("\"QMP\"") {
            Ok(())
        } else {
            Err(format!("unexpected QMP greeting: {}", line.trim()))
        };
    }
}

/// Reads lines until a command reply arrives.
pub(crate) fn read_reply(reader: &mut BufReader<QmpStream>) -> Result<serde_json::Value, String> {
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| format!("QMP read failed: {error}"))?;
        if read == 0 {
            return Err(String::from("QEMU closed the QMP connection"));
        }
        if line.trim().is_empty() {
            continue;
        }
        let value: serde_json::Value =
            serde_json::from_str(&line).map_err(|error| format!("bad QMP reply: {error}"))?;
        if value.get("return").is_some() || value.get("error").is_some() {
            return Ok(value);
        }
    }
}

/// Turns a QMP error reply into the launcher's error text.
pub(crate) fn expect_success(reply: serde_json::Value) -> Result<(), String> {
    match reply.get("error") {
        Some(error) => Err(format!("QMP rejected the command: {error}")),
        None => Ok(()),
    }
}

/// Sends one `execute` command (with optional `arguments`) over `reader` and
/// returns the reply's `return` payload (`Null` when QEMU sends none).
///
/// This is the one send + read + [`expect_success`] sequence every caller
/// needs: an error reply surfaces as `QMP rejected the command: …` instead of
/// being read as a payload.
///
/// # Errors
///
/// Returns the write/read failure, a malformed reply, or `expect_success`'s
/// error text for an error reply.
pub(crate) fn execute_command(
    reader: &mut BufReader<QmpStream>,
    name: &str,
    args: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let mut payload = serde_json::json!({ "execute": name });
    if let Some(args) = args {
        payload["arguments"] = args;
    }
    send(reader, &payload)?;
    let reply = read_reply(reader)?;
    expect_success(reply.clone())?;
    Ok(reply
        .get("return")
        .cloned()
        .unwrap_or(serde_json::Value::Null))
}

/// The guest qcode for one modifier target, side-aware: the bare (left)
/// spellings map `Meta` to `meta_l`, the explicit right-side tokens
/// (`ctrl_r`, `alt_r`) keep their side (`Meta` → `meta_r`). `None` drops
/// the modifier from the chord.
fn target_qcode(target: reims_core::prelude::ModTarget, right: bool) -> Option<&'static str> {
    use reims_core::prelude::ModTarget;
    match (target, right) {
        (ModTarget::None, _) => None,
        (ModTarget::Ctrl, false) => Some("ctrl"),
        (ModTarget::Ctrl, true) => Some("ctrl_r"),
        (ModTarget::Alt, false) => Some("alt"),
        (ModTarget::Alt, true) => Some("alt_r"),
        (ModTarget::Meta, false) => Some("meta_l"),
        (ModTarget::Meta, true) => Some("meta_r"),
        (ModTarget::Shift, false) => Some("shift"),
        (ModTarget::Shift, true) => Some("shift_r"),
    }
}

/// The canonical spelling of a host chord, for binding matching: every
/// alias of a modifier group collapses to the group name (`ctrl`,
/// `alt`, `shift`, `super` — Cmd spellings included), the base-key
/// aliases (`spc`, `ret`, `esc`) take their long form (`space`, `enter`,
/// `escape`), modifiers are deduplicated and emitted in the fixed
/// ctrl/alt/shift/super order, and base keys follow in their given
/// order. `alt+spc`, `ALT+SPACE` and `option+space` all canonicalize to
/// `alt+space`.
///
/// # Errors
///
/// Returns an error for an empty part (`ctrl++alt`, a blank chord).
pub(crate) fn canonical_host_chord(chord: &str) -> Result<String, String> {
    let (mods, base) = canonical_parts(chord)?;
    Ok(join_canonical(mods, &base))
}

/// Modifier group indexes in canonical order: ctrl, alt, shift, super.
const MOD_CTRL: usize = 0;
const MOD_ALT: usize = 1;
const MOD_SHIFT: usize = 2;
const MOD_SUPER: usize = 3;

/// The canonical groups and base tokens of a chord: modifier flags in
/// ctrl/alt/shift/super order plus the base tokens in given order.
fn canonical_parts(chord: &str) -> Result<([bool; 4], Vec<String>), String> {
    let mut mods = [false; 4];
    let mut base: Vec<String> = Vec::new();
    for part in chord.split('+') {
        let normalized = part.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Err(format!("empty key in chord '{chord}'"));
        }
        match normalized.as_str() {
            "ctrl" | "control" | "ctrl_r" => mods[MOD_CTRL] = true,
            "alt" | "option" | "opt" | "alt_r" => mods[MOD_ALT] = true,
            "shift" | "shift_r" => mods[MOD_SHIFT] = true,
            "cmd" | "command" | "meta" | "super" | "win" | "meta_l" | "meta_r" => {
                mods[MOD_SUPER] = true;
            }
            "spc" => base.push(String::from("space")),
            "ret" => base.push(String::from("enter")),
            "esc" => base.push(String::from("escape")),
            other => base.push(other.to_owned()),
        }
    }
    Ok((mods, base))
}

/// Joins canonical modifier flags and base tokens into a chord string.
fn join_canonical(mods: [bool; 4], base: &[String]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (present, name) in mods.into_iter().zip(["ctrl", "alt", "shift", "super"]) {
        if present {
            parts.push(String::from(name));
        }
    }
    parts.extend(base.iter().cloned());
    parts.join("+")
}

/// Parses one key chord (`ctrl+c`, `cmd+space`) into QEMU qcode names,
/// applying only the VM's per-modifier
/// [`KeymapConfig`](reims_core::prelude::KeymapConfig) mapping — never the
/// whole-chord bindings. The guest-setup typer uses this, so bindings
/// cannot leak into setup typing.
///
/// Order: each `+`-separated part is trimmed and lowercased, friendly
/// aliases resolve to their modifier *group* (`control` joins `ctrl`,
/// `option`/`opt` join `alt`, `cmd`/`command`/`meta`/`super`/`win` join
/// the Super group, and `shift` has its own row), then each group is
/// mapped through the config. A target of `None` drops the token.
/// Explicit `meta_l`/`meta_r` tokens name the guest key directly and
/// pass through unmapped, as does every non-modifier key. A chord left
/// empty by the mapping is an error, as is an empty part
/// (`ctrl++alt`).
///
/// # Errors
///
/// Returns why the chord is unusable: an empty part, or nothing left
/// after the keymap dropped every key.
pub(crate) fn parse_key_chord_mods(
    chord: &str,
    keymap: &reims_core::prelude::KeymapConfig,
) -> Result<Vec<String>, String> {
    let mut keys = Vec::new();
    for part in chord.split('+') {
        let normalized = part.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Err(format!("empty key in chord '{chord}'"));
        }
        // Non-modifier keys — and the pass-through spellings `meta_l`,
        // `meta_r` — keep their normalized name; QEMU judges anything
        // it does not know.
        let mapped: Option<&str> = match normalized.as_str() {
            "ctrl" | "control" => target_qcode(keymap.ctrl, false),
            "ctrl_r" => target_qcode(keymap.ctrl, true),
            "alt" | "option" | "opt" => target_qcode(keymap.alt, false),
            "alt_r" => target_qcode(keymap.alt, true),
            "shift" => target_qcode(keymap.shift, false),
            "shift_r" => target_qcode(keymap.shift, true),
            "super" | "win" | "cmd" | "command" | "meta" => target_qcode(keymap.super_key, false),
            "escape" => Some("esc"),
            "enter" | "return" => Some("ret"),
            "space" => Some("spc"),
            other => {
                keys.push(other.to_owned());
                continue;
            }
        };
        if let Some(qcode) = mapped {
            keys.push(qcode.to_owned());
        }
    }
    if keys.is_empty() {
        return Err(format!(
            "key chord '{chord}' is empty after the keymap mapping"
        ));
    }
    Ok(keys)
}

/// Parses one host chord through the full resolution pipeline: an
/// exact binding whose canonical host spelling equals the incoming
/// chord's wins, and its guest chord is the final intent — parsed with
/// aliases only (cmd→`meta_l`, option→`alt`, space→`spc`, modifiers
/// literal, so a guest `ctrl` stays `ctrl` even under the macOS
/// modifier preset), never re-matched. With no matching binding, the
/// chord goes through the per-modifier pipeline
/// ([`parse_key_chord_mods`]). Bindings carrying a `*` token, or whose
/// guest side does not parse, are invalid and skipped: a hand-edited
/// `vm.toml` must not make every `key` invocation fail.
///
/// # Errors
///
/// Returns why the chord is unusable, from canonicalization.
pub(crate) fn parse_key_chord(
    chord: &str,
    keymap: &reims_core::prelude::KeymapConfig,
) -> Result<Vec<String>, String> {
    let canonical = canonical_host_chord(chord)?;
    for binding in &keymap.bindings {
        if has_star_token(&binding.host) || has_star_token(&binding.guest) {
            continue;
        }
        if canonical_host_chord(&binding.host).ok().as_deref() == Some(canonical.as_str())
            && let Ok(keys) =
                parse_key_chord_mods(&binding.guest, &reims_core::prelude::KeymapConfig::raw())
        {
            return Ok(keys);
        }
    }
    parse_key_chord_mods(chord, keymap)
}

/// Whether a chord side carries a standalone `*` token. Bindings have
/// no wildcard: a `*` anywhere makes the rule invalid (skipped at
/// resolution, rejected by [`validate_key_binding`]).
fn has_star_token(side: &str) -> bool {
    side.split('+')
        .any(|part| part.trim().eq_ignore_ascii_case("*"))
}

/// Validates one candidate binding and returns the canonical host
/// chord. Both sides must canonicalize, neither may carry a `*` token,
/// and the guest side must parse under the raw modifier mapping, so
/// its validity never depends on the currently configured targets.
///
/// # Errors
///
/// Returns the canonicalization or parse error for either side.
pub(crate) fn validate_key_binding(host: &str, guest: &str) -> Result<String, String> {
    let canonical = canonical_host_chord(host)?;
    canonical_host_chord(guest)?;
    if has_star_token(host) || has_star_token(guest) {
        return Err(String::from("'*' is not a valid key in a binding"));
    }
    parse_key_chord_mods(guest, &reims_core::prelude::KeymapConfig::raw())?;
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::{
        SessionKey, canonical_host_chord, parse_key_chord, parse_key_chord_mods,
        validate_key_binding,
    };
    use reims_core::prelude::{KeyBinding, KeymapConfig, ModTarget};

    fn chord(text: &str, keymap: &KeymapConfig) -> Vec<String> {
        parse_key_chord(text, keymap).expect("chord parses")
    }

    #[test]
    fn raw_keymap_keeps_host_modifiers_and_spells_cmd_as_meta_l() {
        let raw = KeymapConfig::raw();
        for spelling in ["cmd+c", "meta+c", "command+c", "super+c", "win+c"] {
            assert_eq!(chord(spelling, &raw), ["meta_l", "c"], "{spelling}");
        }
        assert_eq!(chord("option+c", &raw), ["alt", "c"]);
        assert_eq!(chord("ctrl+c", &raw), ["ctrl", "c"]);
        assert_eq!(chord("ctrl+alt+delete", &raw), ["ctrl", "alt", "delete"]);
        assert_eq!(chord("CTRL+C", &raw), ["ctrl", "c"]);
        assert_eq!(chord("ctrl + c", &raw), ["ctrl", "c"]);
        assert!(parse_key_chord("ctrl++alt", &raw).is_err());
    }

    #[test]
    fn macos_keymap_sends_host_ctrl_as_guest_cmd() {
        let mac = KeymapConfig::macos();
        assert_eq!(chord("ctrl+c", &mac), ["meta_l", "c"]);
        assert_eq!(chord("ctrl+alt+delete", &mac), ["meta_l", "alt", "delete"]);
        assert_eq!(chord("ctrl_r+c", &mac), ["meta_r", "c"]);
        assert_eq!(chord("cmd+c", &mac), ["meta_l", "c"]);
        // An explicit guest-side meta token is never remapped.
        assert_eq!(chord("meta_r+c", &mac), ["meta_r", "c"]);
    }

    #[test]
    fn per_modifier_targets_remap_or_drop_their_group() {
        let mut custom = KeymapConfig::raw();
        custom.alt = ModTarget::Ctrl;
        custom.super_key = ModTarget::None;
        assert_eq!(chord("option+c", &custom), ["ctrl", "c"]);
        assert_eq!(chord("alt_r+c", &custom), ["ctrl_r", "c"]);
        assert_eq!(chord("cmd+c", &custom), ["c"]);
        assert!(parse_key_chord("win", &custom).is_err());
        assert_eq!(chord("shift+cmd+a", &custom), ["shift", "a"]);

        // The Shift row itself: dropped when its target is None.
        let mut no_shift = KeymapConfig::raw();
        no_shift.shift = ModTarget::None;
        assert_eq!(chord("shift+a", &no_shift), ["a"]);
    }

    fn binding(host: &str, guest: &str) -> KeyBinding {
        KeyBinding {
            host: String::from(host),
            guest: String::from(guest),
        }
    }

    #[test]
    fn canonical_host_chord_collapses_aliases_and_orders_modifiers() {
        let canon = |text: &str| canonical_host_chord(text).expect("canonical");
        assert_eq!(canon("alt+spc"), "alt+space");
        assert_eq!(canon("ALT+SPACE"), "alt+space");
        assert_eq!(canon("option+space"), "alt+space");
        assert_eq!(canon("cmd+space"), "super+space");
        assert_eq!(canon("ctrl+alt+delete"), "ctrl+alt+delete");
        assert_eq!(canon("super+shift+control+alt+x"), "ctrl+alt+shift+super+x");
        assert_eq!(canon("ctrl+ctrl+c"), "ctrl+c");
        assert_eq!(canon("ret"), "enter");
        assert_eq!(canon("esc"), "escape");
        assert!(canonical_host_chord("ctrl++alt").is_err());
    }

    #[test]
    fn exact_binding_wins_and_guest_is_literal_under_mac_mods() {
        let mut keymap = KeymapConfig::macos();
        keymap.bindings = vec![binding("alt+space", "cmd+space")];
        assert_eq!(chord("alt+space", &keymap), ["meta_l", "spc"]);
        assert_eq!(chord("ALT+SPACE", &keymap), ["meta_l", "spc"]);
        // A matched guest ctrl stays ctrl even under the Mac preset:
        // bindings name the final guest intent, aliases only.
        keymap.bindings = vec![binding("alt+x", "ctrl+x")];
        assert_eq!(chord("alt+x", &keymap), ["ctrl", "x"]);
        // The mods-only pipeline never sees bindings.
        assert_eq!(
            parse_key_chord_mods("alt+space", &KeymapConfig::raw()).expect("mods"),
            ["alt", "spc"]
        );
    }

    #[test]
    fn every_modifier_row_offers_every_target_side_preserving() {
        // The uniform target set: each group can become any modifier (or
        // none), right-side tokens keep their side.
        let mut keymap = KeymapConfig::raw();
        keymap.ctrl = ModTarget::Shift;
        keymap.alt = ModTarget::Ctrl;
        keymap.super_key = ModTarget::Alt;
        keymap.shift = ModTarget::Meta;
        assert_eq!(chord("ctrl+c", &keymap), ["shift", "c"]);
        assert_eq!(chord("ctrl_r+c", &keymap), ["shift_r", "c"]);
        assert_eq!(chord("alt+c", &keymap), ["ctrl", "c"]);
        assert_eq!(chord("alt_r+c", &keymap), ["ctrl_r", "c"]);
        assert_eq!(chord("cmd+c", &keymap), ["alt", "c"]);
        assert_eq!(chord("shift+c", &keymap), ["meta_l", "c"]);
        assert_eq!(chord("shift_r+c", &keymap), ["meta_r", "c"]);

        let mut bare = KeymapConfig::raw();
        bare.ctrl = ModTarget::None;
        bare.alt = ModTarget::None;
        bare.super_key = ModTarget::None;
        bare.shift = ModTarget::None;
        assert_eq!(chord("ctrl+alt+shift+cmd+x", &bare), ["x"]);
    }

    #[test]
    fn star_bindings_are_invalid_and_skipped() {
        let mut keymap = KeymapConfig::raw();
        keymap.bindings = vec![
            binding("ctrl+*", "cmd+*"),
            binding("alt+space", "cmd+space"),
        ];
        // The star rule never matches; the exact rule still applies.
        assert_eq!(chord("ctrl+c", &keymap), ["ctrl", "c"]);
        assert_eq!(chord("alt+space", &keymap), ["meta_l", "spc"]);
        assert!(validate_key_binding("ctrl+*", "cmd+*").is_err());
        assert!(validate_key_binding("ctrl+c", "cmd+*").is_err());
    }

    #[test]
    fn session_key_ignores_the_port_when_the_socket_matches() {
        let socket = std::path::PathBuf::from("qmp.sock");
        let preview = SessionKey::new(Some(socket.clone()), 4444);
        let input = SessionKey::new(Some(socket), 0);
        assert_eq!(preview, input, "same socket is the same session");
        assert_eq!(
            preview.port, 4444,
            "the dial port is kept as-is for the TCP fallback, not zeroed"
        );

        let tcp_a = SessionKey::new(None, 4444);
        let tcp_b = SessionKey::new(None, 0);
        assert_ne!(tcp_a, tcp_b, "without a socket the port is the address");
    }

    #[test]
    fn session_falls_back_to_tcp_and_redials_for_a_different_port() {
        use super::{
            FakeAction, QmpStream, ResolvedEndpoint, expect_success, invalidate_qmp_session,
            lock_for_test, lock_unpoisoned, read_reply, send, serve_fake_qmp, with_qmp_session,
        };
        use std::io::BufReader;
        let _session_lock = lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        // The socket path does not exist: the dial must fall back to TCP.
        let socket = directory.path().join("no-such-qmp.sock");
        let first_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("first listener");
        let first_port = first_listener.local_addr().expect("address").port();
        let second_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("second listener");
        let second_port = second_listener.local_addr().expect("address").port();
        let accepts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server_accepts = accepts.clone();
        // Serve both dials: the redial for the second port arrives as a
        // second accepted connection once the first is dropped.
        let server = std::thread::spawn(move || {
            for listener in [first_listener, second_listener] {
                let (stream, _) = listener.accept().expect("accept");
                server_accepts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                serve_fake_qmp(stream, |_request, _captured| {
                    FakeAction::Reply(serde_json::json!({ "return": {} }))
                });
            }
        });
        fn ping(reader: &mut BufReader<QmpStream>) -> Result<(), String> {
            send(reader, &serde_json::json!({ "execute": "query-status" }))?;
            expect_success(read_reply(reader)?)
        }
        let key = SessionKey::new(Some(socket.clone()), first_port);
        with_qmp_session(&key, ping).expect("session opens via TCP fallback");
        // The cached entry records the endpoint actually dialed.
        {
            let guard = lock_unpoisoned(&super::QMP_SESSION);
            let resolved = guard.as_ref().map(|(_, resolved, _, _)| *resolved);
            assert_eq!(resolved, Some(ResolvedEndpoint::Tcp(first_port)));
        }
        // Same socket, different port: the keys compare equal, but the
        // cached session resolved to TCP(first_port), so it is not
        // reusable for this port — it is dropped and redialed.
        let same_socket_other_port = SessionKey::new(Some(socket), second_port);
        with_qmp_session(&same_socket_other_port, ping).expect("session redials");
        {
            let guard = lock_unpoisoned(&super::QMP_SESSION);
            let resolved = guard.as_ref().map(|(_, resolved, _, _)| *resolved);
            assert_eq!(resolved, Some(ResolvedEndpoint::Tcp(second_port)));
        }
        invalidate_qmp_session();
        server.join().expect("server thread");
        assert_eq!(
            accepts.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "the different port must redial instead of reusing the TCP session"
        );
    }

    #[test]
    fn session_resolved_to_the_socket_is_reusable_for_any_port() {
        use super::{
            FakeAction, QmpStream, ResolvedEndpoint, expect_success, invalidate_qmp_session,
            lock_for_test, lock_unpoisoned, read_reply, send, serve_fake_qmp, with_qmp_session,
        };
        use std::io::BufReader;
        let _session_lock = lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let socket = directory.path().join("qmp.sock");
        let listener = super::bind_fake_qmp_socket(&socket).expect("socket listener");
        let accepts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server_accepts = accepts.clone();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            server_accepts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            serve_fake_qmp(stream, |_request, _captured| {
                FakeAction::Reply(serde_json::json!({ "return": {} }))
            })
        });
        fn ping(reader: &mut BufReader<QmpStream>) -> Result<(), String> {
            send(reader, &serde_json::json!({ "execute": "query-status" }))?;
            expect_success(read_reply(reader)?)
        }
        let key = SessionKey::new(Some(socket.clone()), 0);
        with_qmp_session(&key, ping).expect("session opens via the socket");
        {
            let guard = lock_unpoisoned(&super::QMP_SESSION);
            let resolved = guard.as_ref().map(|(_, resolved, _, _)| *resolved);
            assert_eq!(resolved, Some(ResolvedEndpoint::Socket));
        }
        // A socket-resolved session is reusable whatever port the
        // incoming key carries: no second connection is accepted.
        let other_port = SessionKey::new(Some(socket), 4444);
        with_qmp_session(&other_port, ping).expect("socket session reused");
        invalidate_qmp_session();
        server.join().expect("server thread");
        assert_eq!(accepts.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn binding_validation_rejects_stars_and_empty_parts() {
        assert_eq!(
            validate_key_binding("ALT+SPACE", "cmd+space").expect("exact ok"),
            "alt+space"
        );
        assert!(validate_key_binding("", "cmd+c").is_err());
        assert!(validate_key_binding("alt+space", "").is_err());
        assert!(validate_key_binding("alt++space", "cmd+space").is_err());
        assert!(validate_key_binding("alt+space", "cmd++space").is_err());
    }

    /// Finds a bundled `qemu-system-x86_64` for the real-QEMU proof: the
    /// `REIMS_QEMU_BIN` override first, then the first
    /// `engines/<id>/bin/qemu-system-x86_64(.exe)` under the repo root
    /// (two levels up from this crate). `None` skips the test on machines
    /// without an engine bundle, mirroring the other presence-gated tests.
    fn bundled_qemu() -> Option<std::path::PathBuf> {
        if let Some(explicit) = std::env::var_os("REIMS_QEMU_BIN") {
            let path = std::path::PathBuf::from(explicit);
            return path.is_file().then_some(path);
        }
        let binary = if cfg!(windows) {
            "qemu-system-x86_64.exe"
        } else {
            "qemu-system-x86_64"
        };
        let engines = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("engines");
        let mut found: Vec<std::path::PathBuf> = std::fs::read_dir(&engines)
            .ok()?
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path().join("bin").join(binary))
            .filter(|path| path.is_file())
            .collect();
        found.sort();
        found.into_iter().next()
    }

    /// Reads QMP lines until a command reply (`return`/`error`) arrives,
    /// skipping asynchronous events, like [`super::read_reply`] does for
    /// a socket — but over the child's stdout.
    fn read_reply(reader: &mut std::io::BufReader<std::process::ChildStdout>) -> serde_json::Value {
        use std::io::BufRead as _;
        loop {
            let mut line = String::new();
            let read = reader.read_line(&mut line).expect("qemu stdout");
            assert!(read > 0, "qemu closed the QMP stdio connection");
            let value: serde_json::Value =
                serde_json::from_str(line.trim()).expect("qemu reply is JSON");
            if value.get("return").is_some() || value.get("error").is_some() {
                return value;
            }
        }
    }

    /// Sends one command to the child QEMU and returns its reply.
    fn command(
        stdin: &mut std::process::ChildStdin,
        reader: &mut std::io::BufReader<std::process::ChildStdout>,
        command: &serde_json::Value,
    ) -> serde_json::Value {
        use std::io::Write as _;
        writeln!(stdin, "{command}").expect("write to qemu");
        stdin.flush().expect("flush to qemu");
        read_reply(reader)
    }

    /// Proves the parser's output against a real bundled QEMU: the chords
    /// it builds for `cmd+c` (raw keymap) and `ctrl+c` (macOS keymap) are
    /// accepted by `send-key` on a headless machine with no guest OS.
    ///
    /// Honest limit: this proves QEMU accepts and forwards the chord to
    /// its keyboard device. It does not prove a booted macOS performs
    /// Copy — that needs a real guest, which CI does not have.
    #[test]
    #[ignore = "needs a bundled qemu-system binary under engines/ (or REIMS_QEMU_BIN)"]
    fn real_qemu_accepts_parsed_key_chords() {
        use std::io::BufReader;
        let Some(qemu) = bundled_qemu() else {
            return;
        };
        let mut child = std::process::Command::new(&qemu)
            .args([
                "-display",
                "none",
                "-qmp",
                "stdio",
                "-machine",
                "none",
                "-m",
                "16",
                "-nodefaults",
                "-no-reboot",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn qemu");
        let mut stdin = child.stdin.take().expect("qemu stdin");
        let mut reader = BufReader::new(child.stdout.take().expect("qemu stdout"));

        // The greeting is one line before any reply is read.
        {
            use std::io::BufRead as _;
            let mut greeting = String::new();
            reader.read_line(&mut greeting).expect("qemu greeting");
            assert!(greeting.contains("\"QMP\""), "{greeting}");
        }
        let hello = command(
            &mut stdin,
            &mut reader,
            &serde_json::json!({ "execute": "qmp_capabilities" }),
        );
        assert!(hello.get("return").is_some(), "{hello}");

        // The schema is why the parser spells Cmd as meta_l: this QEMU's
        // QKeyCode enum has meta_l/meta_r and no bare "meta".
        let schema = command(
            &mut stdin,
            &mut reader,
            &serde_json::json!({ "execute": "query-qmp-schema" }),
        );
        let schema_text = schema.to_string();
        assert!(schema_text.contains("\"meta_l\""), "schema lists meta_l");
        assert!(
            !schema_text.contains("\"meta\""),
            "schema must not list a bare meta qcode"
        );

        for (label, keys) in [
            (
                "cmd+c (raw)",
                parse_key_chord("cmd+c", &KeymapConfig::raw()).expect("raw chord"),
            ),
            (
                "ctrl+c (mac)",
                parse_key_chord("ctrl+c", &KeymapConfig::macos()).expect("mac chord"),
            ),
        ] {
            let reply = command(
                &mut stdin,
                &mut reader,
                &serde_json::json!({
                    "execute": "send-key",
                    "arguments": {
                        "keys": keys
                            .iter()
                            .map(|key| serde_json::json!({ "type": "qcode", "data": key }))
                            .collect::<Vec<_>>(),
                        "hold-time": 100,
                    },
                }),
            );
            assert!(reply.get("return").is_some(), "{label} rejected: {reply}");
        }

        let _ = command(
            &mut stdin,
            &mut reader,
            &serde_json::json!({ "execute": "quit" }),
        );
        drop(stdin);
        let status = child.wait().expect("qemu exits");
        assert!(status.success(), "qemu status {status}");
    }
}
