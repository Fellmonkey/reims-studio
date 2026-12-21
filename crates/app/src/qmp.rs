//! Minimal QMP client shared by the screen preview and suspend/resume.
//!
//! `reims-ctl` gives QEMU a Unix-domain QMP socket even on Windows, so the
//! socket is tried first; the TCP port from `settings.toml` is only a
//! fallback for engines that still publish QMP over TCP. This module owns
//! the connection, greeting and reply framing; callers own the commands
//! they send (`screendump`, migration, `quit`, …) over one connection.
//!
//! Exactly one client owns the QMP socket at a time: a shared session
//! operation ([`with_qmp_session`]) or one private connection
//! ([`connect_unix`]), guarded by [`QmpSocketOwner`]. QEMU's socket
//! chardev accepts one client at a time, so a second dial would queue on
//! (and later steal) the slot a suspend migration is using.
//!
//! It also owns the one spelling table for key chords: both the CLI `key`
//! command and the guest paste chord spell chords through
//! [`parse_key_chord`], so `cmd+c` means Cmd+C everywhere.

use std::io::{BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(windows)]
use uds_windows::UnixStream;

#[cfg(test)]
mod fake;
mod keyboard;

#[cfg(test)]
pub(crate) use fake::{
    FakeAction, FakeQmpStream, bind_fake_qmp_socket, lock_for_test, serve_fake_qmp,
    serve_fake_qmp_listener, wake_fake_qmp_listener,
};
pub(crate) use keyboard::{
    KEY_PACE, canonical_host_chord, char_qcodes, execute_command, expect_success, parse_key_chord,
    parse_key_chord_mods, read_greeting, read_reply, send, send_key_command, validate_key_binding,
};

const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);

/// Attempts for one TCP dial before an `AddrInUse` failure is surfaced,
/// and the pause between them. On Windows a loopback `connect` can
/// transiently fail with `WSAEADDRINUSE` (10048) when the ephemeral-port
/// pool / TIME_WAIT state collides under parallel load, even though the
/// QMP listener is healthy; the next attempt a few milliseconds later
/// lands on a different ephemeral port. Bounded so a genuinely stuck
/// port still fails fast: 20 attempts sleep at most 190 ms in total.
/// Only `AddrInUse` is retried — every other error keeps its meaning.
const TCP_DIAL_ADDR_IN_USE_ATTEMPTS: usize = 20;
const TCP_DIAL_ADDR_IN_USE_PAUSE: Duration = Duration::from_millis(10);

fn is_transient_addr_in_use(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::AddrInUse
        || (cfg!(windows) && error.raw_os_error() == Some(10048))
}

/// Runs `dial` until it succeeds, retrying only transient `AddrInUse`
/// failures (see [`TCP_DIAL_ADDR_IN_USE_ATTEMPTS`]); the last error is
/// returned unchanged once the budget is spent.
fn retry_transient_addr_in_use<T>(
    mut dial: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        match dial() {
            Ok(value) => return Ok(value),
            Err(error)
                if attempt < TCP_DIAL_ADDR_IN_USE_ATTEMPTS && is_transient_addr_in_use(&error) =>
            {
                std::thread::sleep(TCP_DIAL_ADDR_IN_USE_PAUSE);
            }
            Err(error) => return Err(error),
        }
    }
}

/// Dials a loopback TCP QMP port, absorbing transient Windows ephemeral
/// collisions ([`retry_transient_addr_in_use`]). The per-attempt
/// `timeout` is unchanged; `AddrInUse` errors return immediately, so
/// the retry budget adds only the bounded pauses above.
///
/// A dial whose assigned ephemeral port equals the destination port is
/// the same collision from the other side: Windows hands back a
/// "successful" socket connected to itself (`local == peer`) when the
/// destination is closed, which would falsely read as a live QMP port.
/// A real listener can never produce it — it owns the destination port,
/// so the implicit bind fails with `AddrInUse` instead — so such a
/// socket is dropped and retried like an `AddrInUse` failure.
pub(crate) fn connect_tcp_loopback(
    address: SocketAddr,
    timeout: Duration,
) -> std::io::Result<TcpStream> {
    retry_transient_addr_in_use(|| {
        let stream = TcpStream::connect_timeout(&address, timeout)?;
        if stream.local_addr().is_ok_and(|local| local == address) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                "transient loopback self-connect (ephemeral port collision)",
            ));
        }
        Ok(stream)
    })
}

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

/// What kind of owner holds the socket. A shared session operation is
/// short-lived and worth a bounded wait; a private dial can be held across
/// a whole suspend migration, so a session must skip instead of queueing
/// behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OwnerKind {
    /// One shared session operation ([`with_qmp_session`]).
    Session,
    /// A private dial ([`connect_unix`]) held across a flow.
    Private,
}

/// Who currently owns the single QMP socket, and how deep.
///
/// Private connections nest on one thread: a suspend flow that reconnects
/// (or reconciles recursively) dials again while its previous connection is
/// still alive, and that nested dial must not wait on ownership its own
/// thread already holds. Depth counts those nested owners; `thread` is set
/// while depth is non-zero, and `kind` names the outermost owner so waiters
/// can tell a brief session from a long private dial.
#[derive(Default)]
struct SocketOwnerState {
    thread: Option<std::thread::ThreadId>,
    depth: usize,
    kind: Option<OwnerKind>,
}

/// The single QMP socket has one owning thread at a time. QEMU's socket
/// chardev serves one client at a time, so two independent dials would
/// fight over the slot: the second connect queues behind the first, and
/// commands on a stale cached session can land on (or stall) the
/// connection a suspend migration is using.
///
/// Ownership is an RAII latch, not the connection mutex:
///
/// * the shared cached session holds it for one [`with_qmp_session`]
///   operation;
/// * a private dial ([`connect_unix`]) holds it for the whole life of the
///   returned connection — the suspend/resume/discard flow keeps that
///   connection across its migration poll, so the flow owns the socket for
///   the whole operation;
/// * a flow-level guard, if taken, nests with the private dials on the same
///   thread (see [`SocketOwnerState`]).
///
/// Anyone who wants the socket while another thread owns it gets
/// [`QmpBusy`] from [`with_qmp_session`] after a short bounded wait for
/// another session, or waits in [`connect_unix`] up to its own timeout.
/// Nobody ever opens a second concurrent client.
static QMP_SOCKET_OWNER: std::sync::Mutex<SocketOwnerState> =
    std::sync::Mutex::new(SocketOwnerState {
        thread: None,
        depth: 0,
        kind: None,
    });
static QMP_SOCKET_RELEASED: std::sync::Condvar = std::sync::Condvar::new();

/// How long a shared session operation waits for another session
/// operation before reporting [`QmpBusy`]. Typing, paste, IME and
/// autoinstall input used to serialize on the session mutex; failing fast
/// on the owner latch dropped keystrokes on brief contention. A private
/// connection is never waited for here: it can hold the socket across a
/// whole suspend migration, so a preview skips its frame instead.
const SESSION_OWNER_WAIT: Duration = Duration::from_secs(2);

/// RAII exclusive owner of the single QMP socket (see the ownership rule
/// on [`QMP_SOCKET_OWNER`]). Dropping it releases one ownership level, and
/// the last level wakes the next waiter.
#[derive(Debug)]
pub(crate) struct QmpSocketOwner;

impl QmpSocketOwner {
    /// Waits up to `wait` for the socket to be free and takes one private
    /// ownership level; a nested private dial on this thread nests instead
    /// of waiting. Returns `None` when another thread still owns the socket
    /// at the deadline.
    ///
    /// Used by private dials: a suspend must ride out one in-flight session
    /// operation, never fail because a preview happened to run, and a
    /// reconnect inside the same flow must not deadlock on the flow's own
    /// ownership. A probe or the QMP `quit` fallback passes its own short
    /// timeout, so it stops waiting instead of queueing behind a migration
    /// forever.
    pub(crate) fn acquire_timeout(wait: Duration) -> Option<Self> {
        let current = std::thread::current().id();
        let deadline = std::time::Instant::now() + wait;
        let mut state = lock_unpoisoned(&QMP_SOCKET_OWNER);
        if state.thread == Some(current) {
            state.depth += 1;
            return Some(Self);
        }
        while state.depth > 0 {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let (next, timed_out) = QMP_SOCKET_RELEASED
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
            if timed_out.timed_out() && state.depth > 0 {
                return None;
            }
        }
        state.thread = Some(current);
        state.depth = 1;
        state.kind = Some(OwnerKind::Private);
        Some(Self)
    }

    /// Takes one shared-session level, waiting up to `wait` for another
    /// session operation to finish but never for a private connection: that
    /// one may hold the socket across a whole suspend migration, so a
    /// preview skips the frame and input reports busy instead of queueing a
    /// second client on QEMU's single slot.
    ///
    /// Deliberately not reentrant — a nested session operation on the same
    /// thread would deadlock on the session mutex anyway, so it is refused
    /// here first.
    fn acquire_session(wait: Duration) -> Option<Self> {
        let current = std::thread::current().id();
        let deadline = std::time::Instant::now() + wait;
        let mut state = lock_unpoisoned(&QMP_SOCKET_OWNER);
        if state.thread == Some(current) {
            return None;
        }
        while state.depth > 0 {
            if state.kind == Some(OwnerKind::Private) {
                return None;
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let (next, timed_out) = QMP_SOCKET_RELEASED
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
            if timed_out.timed_out() && state.depth > 0 {
                return None;
            }
        }
        state.thread = Some(current);
        state.depth = 1;
        state.kind = Some(OwnerKind::Session);
        Some(Self)
    }

    /// Takes one ownership level only if no thread owns the socket. Used by
    /// session operations that must not wait at all (the preview's own
    /// frame gate decides before this) and by tests.
    pub(crate) fn try_acquire() -> Option<Self> {
        Self::acquire_session(Duration::ZERO)
    }

    /// Whether any thread owns the socket right now.
    pub(crate) fn is_held() -> bool {
        lock_unpoisoned(&QMP_SOCKET_OWNER).depth > 0
    }
}

impl Drop for QmpSocketOwner {
    fn drop(&mut self) {
        let mut state = lock_unpoisoned(&QMP_SOCKET_OWNER);
        state.depth = state.depth.saturating_sub(1);
        if state.depth == 0 {
            state.thread = None;
            state.kind = None;
            drop(state);
            QMP_SOCKET_RELEASED.notify_all();
        }
    }
}

/// Whether a QMP client (a running session operation or a private
/// connection) currently owns the socket. The preview skips a frame while
/// true instead of dialing onto the slot.
pub(crate) fn socket_owned() -> bool {
    QmpSocketOwner::is_held()
}

/// The single QMP socket is owned elsewhere, so [`with_qmp_session`]
/// refused to dial. The refusal travels through the usual `String` error
/// channel; callers that must tell a busy skip from a real failure compare
/// against [`QmpBusy::MESSAGE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct QmpBusy;

impl QmpBusy {
    /// Stable message returned when the socket is owned elsewhere.
    pub(crate) const MESSAGE: &str =
        "QMP is busy: another operation or a suspend/resume connection owns the socket";
}

impl std::fmt::Display for QmpBusy {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(Self::MESSAGE)
    }
}

impl std::error::Error for QmpBusy {}

/// One QMP connection: the Unix socket used by `reims-ctl`, or legacy TCP.
pub(crate) enum QmpStream {
    /// A Unix-domain connection. `_owner` is `Some` for a private dial
    /// ([`connect_unix`]), which keeps the QMP socket exclusively owned
    /// until the connection drops; the cached shared session carries
    /// `None` because [`with_qmp_session`] owns the socket itself for the
    /// duration of one operation.
    Unix {
        stream: UnixStream,
        _owner: Option<QmpSocketOwner>,
    },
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
            let stream = Self::with_timeouts(
                Self::Unix {
                    stream,
                    _owner: None,
                },
                timeout,
            )?;
            return Ok((stream, ResolvedEndpoint::Socket));
        }
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let stream = connect_tcp_loopback(address, CONNECT_TIMEOUT)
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
            Self::Unix { stream, .. } => stream.set_read_timeout(timeout),
            Self::Tcp(stream) => stream.set_read_timeout(timeout),
        };
        result.map_err(|error| format!("cannot set QMP timeout: {error}"))
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> Result<(), String> {
        let result = match self {
            Self::Unix { stream, .. } => stream.set_write_timeout(timeout),
            Self::Tcp(stream) => stream.set_write_timeout(timeout),
        };
        result.map_err(|error| format!("cannot set QMP timeout: {error}"))
    }
}

impl Read for QmpStream {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Unix { stream, .. } => stream.read(buffer),
            Self::Tcp(stream) => stream.read(buffer),
        }
    }
}

impl Write for QmpStream {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Unix { stream, .. } => stream.write(buffer),
            Self::Tcp(stream) => stream.write(buffer),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Unix { stream, .. } => stream.flush(),
            Self::Tcp(stream) => stream.flush(),
        }
    }
}

/// Connects to a QMP Unix socket and negotiates capabilities.
///
/// Used by live suspend/resume, which drives several commands over one
/// connection instead of the single screendump [`capture`] sends.
///
/// The returned connection is the exclusive owner of the QMP socket for
/// its whole lifetime (see [`QmpSocketOwner`]): while it lives, every
/// [`with_qmp_session`] call on another thread is refused with
/// [`QmpBusy`], so a preview can never dial onto the slot the migration
/// is using. A nested dial on the same thread (a reconnect or a recursive
/// reconcile inside one suspend flow) nests instead of deadlocking.
///
/// # Errors
///
/// Returns the busy timeout, dial, timeout or greeting failure.
pub(crate) fn connect_unix(
    socket: &Path,
    io_timeout: Duration,
) -> Result<BufReader<QmpStream>, String> {
    // A private dial takes over the single QMP slot for its whole life:
    // own it before dialing so no session can open in the window after the
    // cached one is dropped, then drop the cached session so its connection
    // does not block this one's greeting (QEMU's socket chardev accepts one
    // client at a time). The wait is bounded by the caller's own timeout:
    // a probe or the QMP `quit` fallback must never queue behind a suspend
    // migration forever, and a leaked owner must not hang a VM stop.
    let Some(owner) = QmpSocketOwner::acquire_timeout(io_timeout) else {
        return Err(QmpBusy.to_string());
    };
    invalidate_qmp_session();
    let stream = UnixStream::connect(socket)
        .map_err(|error| format!("QMP socket is not answering: {error}"))?;
    // The caller's timeout covers the greeting too: a busy QEMU can take
    // longer than the dial-per-op default just to accept and answer.
    let stream = QmpStream::with_timeouts(
        QmpStream::Unix {
            stream,
            _owner: Some(owner),
        },
        io_timeout,
    )?;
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
/// The call owns the QMP socket for the whole operation (see
/// [`QmpSocketOwner`]). When a private suspend/resume connection owns it,
/// this returns [`QmpBusy`]'s message without dialing and without running
/// `op`; a preview treats that as a skipped frame. Behind another shared
/// session operation it waits up to [`SESSION_OWNER_WAIT`] first, so brief
/// contention (typing while a preview dumps a frame) does not drop input.
///
/// When the idle validation ping is `Unresponsive` (the ping write
/// succeeded but no reply arrived), this returns `Err` *without* dialing
/// a fresh connection and *without* running `op`: a previous reply may
/// still be in flight, so the session is dropped for the next caller to
/// redial cleanly.
///
/// `op` runs while the session lock and the socket ownership are held, so
/// it must never call [`connect_unix`] (directly or indirectly): that dial
/// waits for ownership on the same thread and would deadlock. A nested
/// [`with_qmp_session`] is refused as busy instead.
pub(crate) fn with_qmp_session<R>(
    key: &SessionKey,
    op: impl FnOnce(&mut BufReader<QmpStream>) -> Result<R, String>,
) -> Result<R, String> {
    // One operation owns the socket at a time. A private suspend/resume
    // connection keeps it for its whole life, so the preview skips this
    // frame instead of queueing a second client on QEMU's single slot. Two
    // session operations (typing vs. a preview dump) instead wait briefly
    // for each other: they used to serialize on the session mutex, and
    // failing fast here dropped keystrokes on that contention.
    let _owner = match QmpSocketOwner::try_acquire() {
        Some(owner) => owner,
        None => match QmpSocketOwner::acquire_session(SESSION_OWNER_WAIT) {
            Some(owner) => owner,
            None => return Err(QmpBusy.to_string()),
        },
    };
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

/// Drops the cached session, freeing the connection it holds. Does not
/// touch socket ownership: a private dial in progress keeps its own
/// [`QmpSocketOwner`] independently of the cache.
pub(crate) fn invalidate_qmp_session() {
    let mut guard = lock_unpoisoned(&QMP_SESSION);
    *guard = None;
}

#[cfg(test)]
mod tests {
    use super::{
        SessionKey, TCP_DIAL_ADDR_IN_USE_ATTEMPTS, canonical_host_chord, connect_tcp_loopback,
        is_transient_addr_in_use, parse_key_chord, parse_key_chord_mods,
        retry_transient_addr_in_use, validate_key_binding,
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
    fn addr_in_use_classification_matches_kind_and_the_windows_raw_code() {
        let in_use = std::io::Error::new(std::io::ErrorKind::AddrInUse, "ephemeral port collision");
        assert!(is_transient_addr_in_use(&in_use));
        let refused = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "no listener");
        assert!(!is_transient_addr_in_use(&refused));
        #[cfg(windows)]
        {
            // WSAEADDRINUSE: the raw code matters even where the kind
            // mapping differs; 10061 (connection refused) must not retry.
            assert!(is_transient_addr_in_use(
                &std::io::Error::from_raw_os_error(10048)
            ));
            assert!(!is_transient_addr_in_use(
                &std::io::Error::from_raw_os_error(10061)
            ));
        }
    }

    #[test]
    fn addr_in_use_retry_succeeds_after_transient_failures() {
        let mut calls = 0usize;
        let result = retry_transient_addr_in_use(|| {
            calls += 1;
            if calls < 3 {
                Err(std::io::Error::new(
                    std::io::ErrorKind::AddrInUse,
                    "ephemeral port collision",
                ))
            } else {
                Ok(())
            }
        });
        result.expect("third attempt connects");
        assert_eq!(calls, 3);
    }

    #[test]
    fn addr_in_use_retry_stops_at_the_attempt_budget() {
        let mut calls = 0usize;
        let error = retry_transient_addr_in_use(|| {
            calls += 1;
            Err::<(), std::io::Error>(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                "ephemeral port collision",
            ))
        })
        .expect_err("budget exhausted");
        assert_eq!(calls, TCP_DIAL_ADDR_IN_USE_ATTEMPTS);
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
    }

    #[test]
    fn non_addr_in_use_errors_are_not_retried() {
        let mut calls = 0usize;
        let error = retry_transient_addr_in_use(|| {
            calls += 1;
            Err::<(), std::io::Error>(std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                "no listener",
            ))
        })
        .expect_err("refusal surfaces at once");
        assert_eq!(calls, 1);
        assert_eq!(error.kind(), std::io::ErrorKind::ConnectionRefused);
    }

    #[test]
    fn tcp_loopback_dial_connects_to_a_listener() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let stream = connect_tcp_loopback(address, std::time::Duration::from_millis(500))
            .expect("dial succeeds");
        assert_eq!(stream.peer_addr().expect("peer"), address);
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

    /// Ownership waits are bounded: a private dial gives up at its deadline,
    /// a session rides out brief contention, and a session skips a private
    /// owner at once.
    #[test]
    fn socket_ownership_waits_are_bounded_and_skip_a_private_owner() {
        let _session_lock = super::lock_for_test();
        use super::QmpSocketOwner;
        use std::time::Duration;
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _held = QmpSocketOwner::try_acquire().expect("socket free");
            ready_tx.send(()).expect("ready");
            std::thread::sleep(Duration::from_millis(400));
        });
        ready_rx.recv().expect("holder owns the socket");
        assert!(QmpSocketOwner::acquire_timeout(Duration::from_millis(50)).is_none());
        assert!(QmpSocketOwner::acquire_session(Duration::from_secs(2)).is_some());
        holder.join().expect("holder thread");
        let _private = QmpSocketOwner::acquire_timeout(Duration::ZERO).expect("socket free");
        let skipped = std::thread::spawn(|| {
            QmpSocketOwner::acquire_session(Duration::from_secs(2)).is_none()
        });
        assert!(skipped.join().expect("skipper thread"));
    }

    /// A private suspend connection owns the QMP socket for its whole
    /// life: a preview session dialed meanwhile is refused as busy (no
    /// second client reaches the listener), and once the private
    /// connection is gone a session opens normally.
    #[test]
    fn qmp_preview_never_dials_while_a_private_suspend_connection_owns_the_socket() {
        use super::fake::FakeQmpListener;
        use super::{
            FakeAction, QmpBusy, SessionKey, bind_fake_qmp_socket, connect_unix, expect_success,
            lock_for_test, read_reply, send, serve_fake_qmp, socket_owned, wake_fake_qmp_listener,
            with_qmp_session,
        };
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let _session_lock = lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let socket = directory.path().join("qmp.sock");
        let listener = bind_fake_qmp_socket(&socket).expect("socket listener");
        let accepts = std::sync::Arc::new(AtomicUsize::new(0));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let server_accepts = accepts.clone();
        let server_stop = stop.clone();
        let server = std::thread::spawn(move || {
            loop {
                let stream = listener.fake_accept().expect("accept");
                if server_stop.load(Ordering::SeqCst) {
                    break;
                }
                server_accepts.fetch_add(1, Ordering::SeqCst);
                serve_fake_qmp(stream, |_request, _captured| FakeAction::AutoReply);
            }
        });

        // The suspend dial: this connection owns the socket while it lives.
        let private = connect_unix(&socket, std::time::Duration::from_secs(2))
            .expect("private suspend connection");
        assert!(socket_owned());
        assert_eq!(
            accepts.load(Ordering::SeqCst),
            1,
            "the private dial is the only accepted client"
        );

        // A preview (any session) meanwhile must be refused before dialing:
        // no second connection may queue on QEMU's single-client slot.
        let key = SessionKey::new(Some(socket.clone()), 0);
        let busy = with_qmp_session(&key, |_reader| Ok(())).expect_err("session refused");
        assert_eq!(busy, QmpBusy::MESSAGE);
        assert_eq!(
            accepts.load(Ordering::SeqCst),
            1,
            "the refused preview never dialed"
        );

        // Releasing the private connection frees the socket for a session.
        drop(private);
        assert!(!socket_owned());
        with_qmp_session(&key, |reader| {
            send(reader, &serde_json::json!({ "execute": "query-status" }))?;
            expect_success(read_reply(reader)?)
        })
        .expect("session opens after the private connection ends");
        assert_eq!(
            accepts.load(Ordering::SeqCst),
            2,
            "the session dialed exactly once after release"
        );

        super::invalidate_qmp_session();
        stop.store(true, Ordering::SeqCst);
        wake_fake_qmp_listener(&socket).expect("wake listener");
        server.join().expect("server thread");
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
