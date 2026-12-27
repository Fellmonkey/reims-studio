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
//! While a Stream session runs, its multiplexer owns the VM's socket. Shared
//! session operations whose socket path has an active multiplexer
//! ([`crate::stream_engine::qmp_mux::register_active_mux`]) are routed
//! through it as a short-lived virtual [`QmpStream::Mux`] session instead of
//! dialing; without a registered multiplexer behavior is unchanged.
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
mod mux_stream;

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

/// Whether the legacy TCP QMP port actually speaks QMP: dials and requires
/// QEMU's greeting before answering. A bare listener on the port (some
/// other service, or a socket in a half-open state) is not a running VM,
/// so a plain connect success must never read as one.
pub(crate) fn tcp_qmp_answers(port: u16, timeout: Duration) -> bool {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(stream) = connect_tcp_loopback(address, timeout) else {
        return false;
    };
    let Ok(stream) = QmpStream::with_timeouts(QmpStream::Tcp(stream), timeout) else {
        return false;
    };
    let mut reader = BufReader::new(stream);
    read_greeting(&mut reader).is_ok()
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

/// Who currently owns one QMP socket, and how deep.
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

/// Each VM's QMP socket has one owning thread at a time. QEMU's socket
/// chardev serves one client at a time per VM, so two independent dials to
/// the *same* socket would fight over the slot: the second connect queues
/// behind the first, and commands on a stale cached session can land on (or
/// stall) the connection a suspend migration is using. Different VMs' Unix
/// sockets are independent, so a suspend on VM A never blocks input on VM B.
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
static QMP_SOCKET_OWNER: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, SocketOwnerState>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));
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
pub(crate) struct QmpSocketOwner {
    socket: std::path::PathBuf,
}

impl QmpSocketOwner {
    /// Waits up to `wait` for `socket` to be free and takes one private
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
    pub(crate) fn acquire_timeout(wait: Duration, socket: &std::path::Path) -> Option<Self> {
        let current = std::thread::current().id();
        let deadline = std::time::Instant::now() + wait;
        let mut owners = lock_unpoisoned(&QMP_SOCKET_OWNER);
        let mut nested = false;
        if let Some(state) = owners.get_mut(socket)
            && state.thread == Some(current)
        {
            state.depth += 1;
            nested = true;
        }
        if nested {
            return Some(Self {
                socket: socket.to_path_buf(),
            });
        }
        while owners.get(socket).is_some_and(|state| state.depth > 0) {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let (next, timed_out) = QMP_SOCKET_RELEASED
                .wait_timeout(owners, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            owners = next;
            if timed_out.timed_out() && owners.get(socket).is_some_and(|state| state.depth > 0) {
                return None;
            }
        }
        owners.insert(
            socket.to_path_buf(),
            SocketOwnerState {
                thread: Some(current),
                depth: 1,
                kind: Some(OwnerKind::Private),
            },
        );
        Some(Self {
            socket: socket.to_path_buf(),
        })
    }

    /// Takes one shared-session level for `socket`, waiting up to `wait`
    /// for another session operation to finish but never for a private
    /// connection: that one may hold the socket across a whole suspend
    /// migration, so a preview skips the frame and input reports busy
    /// instead of queueing a second client on QEMU's single slot.
    ///
    /// Deliberately not reentrant — a nested session operation on the same
    /// thread would deadlock on the session mutex anyway, so it is refused
    /// here first.
    fn acquire_session(wait: Duration, socket: &std::path::Path) -> Option<Self> {
        let current = std::thread::current().id();
        let deadline = std::time::Instant::now() + wait;
        let mut owners = lock_unpoisoned(&QMP_SOCKET_OWNER);
        if owners
            .get(socket)
            .is_some_and(|state| state.thread == Some(current))
        {
            return None;
        }
        while let Some(state) = owners.get(socket)
            && state.depth > 0
        {
            if state.kind == Some(OwnerKind::Private) {
                return None;
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let (next, timed_out) = QMP_SOCKET_RELEASED
                .wait_timeout(owners, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            owners = next;
            if timed_out.timed_out() && owners.get(socket).is_some_and(|state| state.depth > 0) {
                return None;
            }
        }
        owners.insert(
            socket.to_path_buf(),
            SocketOwnerState {
                thread: Some(current),
                depth: 1,
                kind: Some(OwnerKind::Session),
            },
        );
        Some(Self {
            socket: socket.to_path_buf(),
        })
    }

    /// Takes one ownership level only if no thread owns `socket`. Used by
    /// session operations that must not wait at all (the preview's own
    /// frame gate decides before this) and by tests.
    pub(crate) fn try_acquire(socket: &std::path::Path) -> Option<Self> {
        Self::acquire_session(Duration::ZERO, socket)
    }
}

impl Drop for QmpSocketOwner {
    fn drop(&mut self) {
        let mut owners = lock_unpoisoned(&QMP_SOCKET_OWNER);
        let release = if let Some(state) = owners.get_mut(&self.socket) {
            state.depth = state.depth.saturating_sub(1);
            state.depth == 0
        } else {
            false
        };
        if release {
            owners.remove(&self.socket);
            drop(owners);
            QMP_SOCKET_RELEASED.notify_all();
        }
    }
}

/// Whether any QMP socket currently has a client (a running session
/// operation or a private connection). Test-only now that production checks
/// the active VM's socket via [`socket_owned_for`].
#[cfg(test)]
pub(crate) fn socket_owned() -> bool {
    !lock_unpoisoned(&QMP_SOCKET_OWNER).is_empty()
}

/// Whether one specific VM's QMP socket is currently owned by a legacy
/// session or private dial. A suspend on another VM does not gate this VM's
/// preview. An active Stream multiplexer is not reported as an owner here:
/// it owns the socket for its session, but legacy preview operations are
/// routed through it at Preview priority instead of skipping the frame.
pub(crate) fn socket_owned_for(socket: &std::path::Path) -> bool {
    if crate::stream_engine::qmp_mux::active_mux(socket).is_some() {
        return false;
    }
    lock_unpoisoned(&QMP_SOCKET_OWNER)
        .get(socket)
        .is_some_and(|state| state.depth > 0)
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
    /// A short-lived legacy session virtualized over the active QMP
    /// multiplexer instead of a dialled socket (see [`mux_stream`]).
    Mux(mux_stream::MuxStream),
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
            Self::Mux(_) => Ok(()),
        };
        result.map_err(|error| format!("cannot set QMP timeout: {error}"))
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> Result<(), String> {
        let result = match self {
            Self::Unix { stream, .. } => stream.set_write_timeout(timeout),
            Self::Tcp(stream) => stream.set_write_timeout(timeout),
            Self::Mux(_) => Ok(()),
        };
        result.map_err(|error| format!("cannot set QMP timeout: {error}"))
    }

    /// Whether this stream is multiplexer-backed and saw its Control queue
    /// refuse a command during the current operation.
    fn saw_mux_busy(&self) -> bool {
        match self {
            Self::Mux(stream) => stream.saw_busy(),
            _ => false,
        }
    }
}

impl Read for QmpStream {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Unix { stream, .. } => stream.read(buffer),
            Self::Tcp(stream) => stream.read(buffer),
            Self::Mux(stream) => stream.read(buffer),
        }
    }
}

impl Write for QmpStream {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Unix { stream, .. } => stream.write(buffer),
            Self::Tcp(stream) => stream.write(buffer),
            Self::Mux(stream) => stream.write(buffer),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Unix { stream, .. } => stream.flush(),
            Self::Tcp(stream) => stream.flush(),
            Self::Mux(stream) => stream.flush(),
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
    let Some(owner) = QmpSocketOwner::acquire_timeout(io_timeout, socket) else {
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

/// Read/write budget for one shared-session op (a typed key, a paste
/// chord, a preview screendump): QEMU answers these from its main loop in
/// milliseconds, so 3 s only ever fires on a wedged peer. The 10 s
/// session budget stays for dialing and the greeting; a stuck op is
/// dropped at 3 s instead of queueing the next IME key or paste behind it
/// for ten (RUST_STYLE: screendump gets 3 seconds).
const OP_IO_TIMEOUT: Duration = Duration::from_secs(3);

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
/// When the Stream engine has an active QMP multiplexer registered for
/// `key`'s socket, `op` instead runs against a short-lived virtual stream
/// over that multiplexer, bypassing the socket owner and cached session:
/// `screendump` commands are queued at `QmpPriority::Preview`, every other
/// command at `QmpPriority::Control`, QMP error replies come back as `error`
/// lines, a full Control queue returns [`QmpBusy`]'s message, and each
/// multiplexer reply waits at most the per-op timeout ([`OP_IO_TIMEOUT`]).
///
/// Without an active multiplexer, `op` runs while the session lock and the
/// socket ownership are held, so
/// it must never call [`connect_unix`] (directly or indirectly): that dial
/// waits for ownership on the same thread and would deadlock. A nested
/// [`with_qmp_session`] is refused as busy instead.
pub(crate) fn with_qmp_session<R>(
    key: &SessionKey,
    op: impl FnOnce(&mut BufReader<QmpStream>) -> Result<R, String>,
) -> Result<R, String> {
    with_qmp_session_io(key, OP_IO_TIMEOUT, op)
}

/// [`with_qmp_session`] with an explicit per-op I/O budget (a parameter so
/// tests can prove a stuck op is dropped on time instead of waiting the
/// production 3 s).
pub(crate) fn with_qmp_session_io<R>(
    key: &SessionKey,
    op_timeout: Duration,
    op: impl FnOnce(&mut BufReader<QmpStream>) -> Result<R, String>,
) -> Result<R, String> {
    if let Some(socket) = key.socket.as_deref()
        && let Some(mux) = crate::stream_engine::qmp_mux::active_mux(socket)
    {
        return mux_stream::with_mux_session(mux, op_timeout, op);
    }
    with_direct_session(key, op_timeout, op)
}

/// The unchanged direct-socket path of [`with_qmp_session_io`], used when
/// no multiplexer is registered for `key`'s socket.
fn with_direct_session<R>(
    key: &SessionKey,
    op_timeout: Duration,
    op: impl FnOnce(&mut BufReader<QmpStream>) -> Result<R, String>,
) -> Result<R, String> {
    // One operation owns the socket at a time. A private suspend/resume
    // connection keeps it for its whole life, so the preview skips this
    // frame instead of queueing a second client on QEMU's single slot. Two
    // session operations (typing vs. a preview dump) instead wait briefly
    // for each other: they used to serialize on the session mutex, and
    // failing fast here dropped keystrokes on that contention.
    let socket = key.socket.as_deref().unwrap_or(std::path::Path::new(""));
    let _owner = match QmpSocketOwner::try_acquire(socket) {
        Some(owner) => owner,
        None => match QmpSocketOwner::acquire_session(SESSION_OWNER_WAIT, socket) {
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
    // The op runs under a short interactive budget: one stuck command (a
    // screendump encode, a wedged peer) must not hold the single QMP socket
    // for the 10 s session timeout while IME keys and paste chords wait
    // behind it. The long budget is restored before the session is cached
    // for the next ping/greeting.
    reader.get_ref().set_read_timeout(Some(op_timeout))?;
    reader.get_ref().set_write_timeout(Some(op_timeout))?;
    let result = op(&mut reader);
    match result {
        Ok(value) => {
            reader
                .get_ref()
                .set_read_timeout(Some(SESSION_IO_TIMEOUT))?;
            reader
                .get_ref()
                .set_write_timeout(Some(SESSION_IO_TIMEOUT))?;
            *guard = Some((key.clone(), resolved, reader, std::time::Instant::now()));
            Ok(value)
        }
        // A failed op drops the session (its slot was taken above), so the
        // next caller redials cleanly instead of reading a half-answered
        // connection.
        Err(error) => Err(error),
    }
}

/// Drops the cached session, freeing the connection it holds. Does not
/// touch socket ownership: a private dial in progress keeps its own
/// [`QmpSocketOwner`] independently of the cache, and an active Stream
/// multiplexer registration is untouched (its session owns its lifecycle).
pub(crate) fn invalidate_qmp_session() {
    let mut guard = lock_unpoisoned(&QMP_SESSION);
    *guard = None;
}

#[cfg(test)]
mod tests;
