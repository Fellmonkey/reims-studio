//! RFB I/O thread: blocking socket, sans-I/O [`RfbClient`] and notices.
//!
//! The thread waits for a `Connect` command from the engine (sent only after
//! QMP `set_password` succeeded), dials the Unix socket or loopback TCP
//! endpoint, drives the RFB handshake and forwards protocol events to the
//! engine over an mpsc channel. Read slices are bounded so commands such as
//! `SetRequestsEnabled(false)` and `Shutdown` are noticed promptly.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use reims_stream::damage::DamageRegion;
use reims_stream::rfb::{
    CursorImage, RfbClient, RfbConfig, RfbError, RfbEvent, RfbLimits, SharedFrame,
};

use super::runtime::EngineInput;
use super::types::{RfbEndpoint, RfbTarget};

#[cfg(unix)]
use std::os::unix::net::UnixStream as PlatformUnixStream;
#[cfg(windows)]
use uds_windows::UnixStream as PlatformUnixStream;

/// Read timeout per socket slice: bounds command latency while avoiding a
/// busy loop.
const READ_SLICE: Duration = Duration::from_millis(250);
/// Write timeout for outgoing protocol bytes.
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// Dial timeout for loopback TCP.
const TCP_DIAL_TIMEOUT: Duration = Duration::from_millis(500);
/// Idle wait for the first command on the command channel.
const IDLE_WAIT: Duration = Duration::from_millis(50);
/// Largest chunk read from the RFB socket at once.
const READ_BUFFER: usize = 64 * 1024;

/// Commands sent from the engine to the RFB I/O thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RfbCommand {
    /// Dial the endpoint and start the RFB handshake.
    Connect {
        /// `true` for a fresh full connection request.
        full: bool,
    },
    /// Close the current connection quietly (no disconnect notice).
    Disconnect,
    /// Enable or disable outgoing `FramebufferUpdateRequest`s.
    SetRequestsEnabled(bool),
    /// Request a complete (non-incremental) framebuffer refresh.
    RequestFullRefresh,
    /// Stop the RFB thread.
    Shutdown,
}

/// Failure class reported by the RFB connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RfbFailure {
    /// Transport/dial failure or unexpected EOF; reconnectable.
    Transport(String),
    /// Authentication/security failure; terminal for the session.
    Auth(String),
    /// Protocol violation; terminal for the session.
    Protocol(String),
}

/// Notices sent from the RFB I/O thread to the engine.
#[derive(Debug, Clone)]
pub(super) enum RfbNotice {
    /// Transport connected; handshake in progress.
    Connected,
    /// `ServerInit` parsed.
    Ready {
        /// Desktop width.
        width: u16,
        /// Desktop height.
        height: u16,
    },
    /// A `FramebufferUpdate` was applied to the shared frame.
    Damage {
        /// Damaged rectangles.
        region: DamageRegion,
        /// `true` when the desktop size changed or the whole frame is new.
        full: bool,
        /// Monotonic damage frame sequence from the RFB client.
        frame_seq: u64,
    },
    /// A cursor pseudo-rectangle arrived.
    Cursor(CursorImage),
    /// The cursor should fall back to the system arrow.
    CursorReset,
    /// Bell message.
    Bell,
    /// Server cut text within limits.
    CutText(String),
    /// The connection ended.
    Disconnected {
        /// Why the connection ended.
        failure: RfbFailure,
    },
}

/// Endpoint and credential settings of the RFB I/O thread.
pub(super) struct RfbThreadConfig {
    /// Explicit endpoint or runtime directory source.
    pub(super) target: RfbTarget,
    /// Password passed to [`RfbClient`] (`None` for `None`-auth tests).
    pub(super) password: Option<String>,
    /// Shared master framebuffer.
    pub(super) frame: SharedFrame,
    /// Notice sender.
    pub(super) notices: Sender<RfbNotice>,
    /// Engine wake sender.
    pub(super) wake: Sender<EngineInput>,
}

/// Spawns the `reims-stream-rfb` thread.
pub(super) fn spawn_rfb_thread(
    config: RfbThreadConfig,
) -> io::Result<(Sender<RfbCommand>, JoinHandle<()>)> {
    let (command_tx, commands) = mpsc::channel();
    let RfbThreadConfig {
        target,
        password,
        frame,
        notices,
        wake,
    } = config;
    let thread = thread::Builder::new()
        .name(String::from("reims-stream-rfb"))
        .spawn(move || run_rfb_thread(&target, password, frame, commands, notices, wake))?;
    Ok((command_tx, thread))
}

enum RfbStream {
    Unix(PlatformUnixStream),
    Tcp(TcpStream),
}

impl RfbStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Unix(stream) => stream.set_read_timeout(timeout),
            Self::Tcp(stream) => stream.set_read_timeout(timeout),
        }
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Unix(stream) => stream.set_write_timeout(timeout),
            Self::Tcp(stream) => stream.set_write_timeout(timeout),
        }
    }
}

impl Read for RfbStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Unix(stream) => stream.read(buffer),
            Self::Tcp(stream) => stream.read(buffer),
        }
    }
}

impl Write for RfbStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        match self {
            Self::Unix(stream) => stream.write(buffer),
            Self::Tcp(stream) => stream.write(buffer),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Unix(stream) => stream.flush(),
            Self::Tcp(stream) => stream.flush(),
        }
    }
}

fn open_endpoint(endpoint: &RfbEndpoint) -> Result<RfbStream, String> {
    match endpoint {
        RfbEndpoint::Unix(path) => open_unix(path),
        RfbEndpoint::TcpLoopback { port } => {
            let address = SocketAddr::from(([127, 0, 0, 1], *port));
            let stream = TcpStream::connect_timeout(&address, TCP_DIAL_TIMEOUT)
                .map_err(|error| format!("RFB TCP connect failed: {error}"))?;
            Ok(RfbStream::Tcp(stream))
        }
    }
}

fn open_unix(path: &Path) -> Result<RfbStream, String> {
    let stream = PlatformUnixStream::connect(path)
        .map_err(|error| format!("RFB Unix connect failed: {error}"))?;
    Ok(RfbStream::Unix(stream))
}

fn resolve_endpoint(target: &RfbTarget) -> Result<RfbEndpoint, String> {
    match target {
        RfbTarget::Direct { endpoint, .. } => Ok(endpoint.clone()),
        RfbTarget::RuntimeDir(dir) => match crate::stream_profile::read_stream_endpoint(dir) {
            Ok(Some(endpoint)) => Ok(match endpoint {
                crate::stream_profile::StreamEndpoint::Unix(path) => RfbEndpoint::Unix(path),
                crate::stream_profile::StreamEndpoint::TcpLoopback { port } => {
                    RfbEndpoint::TcpLoopback { port }
                }
            }),
            Ok(None) => Err(String::from("stream endpoint has not been published")),
            Err(error) => Err(format!("cannot read stream endpoint: {error}")),
        },
    }
}

fn classify_rfb_error(error: RfbError) -> RfbFailure {
    let message = error.to_string();
    match error {
        RfbError::AuthFailed(_)
        | RfbError::PasswordRequired
        | RfbError::AuthUnavailable
        | RfbError::SecurityFailure(_)
        | RfbError::UnsupportedSecurityTypes(_) => RfbFailure::Auth(message),
        _ => RfbFailure::Protocol(message),
    }
}

fn is_retryable_io(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock
            | io::ErrorKind::TimedOut
            | io::ErrorKind::Interrupted
            | io::ErrorKind::ConnectionReset
    )
}

struct Connection {
    stream: RfbStream,
    client: RfbClient,
    /// Reused receive buffer for every socket read slice.
    read_buffer: Vec<u8>,
    /// A full refresh was requested while requests were disabled; the next
    /// enable must send it even when an older request is still in flight.
    full_refresh_armed: bool,
}

enum Step {
    Progress(Vec<RfbNotice>),
    Closed(RfbFailure),
}

impl Connection {
    fn open(
        endpoint: &RfbEndpoint,
        password: Option<&str>,
        frame: SharedFrame,
    ) -> Result<Self, String> {
        let stream = open_endpoint(endpoint)?;
        stream
            .set_read_timeout(Some(READ_SLICE))
            .map_err(|error| format!("cannot set RFB read timeout: {error}"))?;
        stream
            .set_write_timeout(Some(WRITE_TIMEOUT))
            .map_err(|error| format!("cannot set RFB write timeout: {error}"))?;
        let client = RfbClient::new(
            RfbConfig {
                password: password.map(str::to_owned),
                limits: RfbLimits::default(),
                requests_enabled: false,
                shared: true,
            },
            frame,
        );
        Ok(Self {
            stream,
            client,
            read_buffer: vec![0_u8; READ_BUFFER],
            full_refresh_armed: false,
        })
    }

    fn flush_outgoing(&mut self) -> Result<(), RfbFailure> {
        let bytes = self.client.poll_outgoing();
        if bytes.is_empty() {
            return Ok(());
        }
        self.stream
            .write_all(&bytes)
            .and_then(|()| self.stream.flush())
            .map_err(|error| RfbFailure::Transport(format!("RFB write failed: {error}")))
    }

    fn read_step(&mut self) -> Step {
        match self.stream.read(&mut self.read_buffer) {
            Ok(0) => Step::Closed(RfbFailure::Transport(String::from(
                "RFB server closed the connection",
            ))),
            Ok(count) => match self.client.push_bytes(&self.read_buffer[..count]) {
                Ok(events) => {
                    let notices = events
                        .into_iter()
                        .map(|event| match event {
                            RfbEvent::Ready { width, height, .. } => {
                                RfbNotice::Ready { width, height }
                            }
                            RfbEvent::Damage {
                                region,
                                full,
                                frame_seq,
                            } => RfbNotice::Damage {
                                region,
                                full,
                                frame_seq,
                            },
                            RfbEvent::Cursor(image) => RfbNotice::Cursor(image),
                            RfbEvent::Bell => RfbNotice::Bell,
                            RfbEvent::CutText(text) => RfbNotice::CutText(text),
                        })
                        .collect();
                    match self.flush_outgoing() {
                        Ok(()) => Step::Progress(notices),
                        Err(failure) => Step::Closed(failure),
                    }
                }
                Err(error) => Step::Closed(classify_rfb_error(error)),
            },
            Err(error) if is_retryable_io(&error) => Step::Progress(Vec::new()),
            Err(error) => Step::Closed(RfbFailure::Transport(format!("RFB read failed: {error}"))),
        }
    }
}

fn notify(notices: &Sender<RfbNotice>, wake: &Sender<EngineInput>, notice: RfbNotice) {
    if notices.send(notice).is_ok() {
        let _ = wake.send(EngineInput::RfbWake);
    }
}

fn run_rfb_thread(
    target: &RfbTarget,
    password: Option<String>,
    frame: SharedFrame,
    commands: Receiver<RfbCommand>,
    notices: Sender<RfbNotice>,
    wake: Sender<EngineInput>,
) {
    let mut active: Option<Connection> = None;
    let mut pending_full_before_connect = false;

    'outer: loop {
        if active.is_none() {
            match commands.recv_timeout(IDLE_WAIT) {
                Ok(command) => {
                    if !apply_command(
                        command,
                        &mut active,
                        &mut pending_full_before_connect,
                        target,
                        password.as_deref(),
                        &frame,
                        &notices,
                        &wake,
                    ) {
                        break 'outer;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        loop {
            match commands.try_recv() {
                Ok(command) => {
                    if !apply_command(
                        command,
                        &mut active,
                        &mut pending_full_before_connect,
                        target,
                        password.as_deref(),
                        &frame,
                        &notices,
                        &wake,
                    ) {
                        break 'outer;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break 'outer,
            }
        }
        let Some(connection) = active.as_mut() else {
            continue;
        };
        match connection.read_step() {
            Step::Progress(batch) => {
                for notice in batch {
                    notify(&notices, &wake, notice);
                }
            }
            Step::Closed(failure) => {
                active = None;
                pending_full_before_connect = false;
                notify(&notices, &wake, RfbNotice::Disconnected { failure });
            }
        }
    }
    drop(active);
}

#[expect(
    clippy::too_many_arguments,
    reason = "the RFB thread command handler needs the connection slot, shared frame and both output channels"
)]
fn apply_command(
    command: RfbCommand,
    active: &mut Option<Connection>,
    pending_full_before_connect: &mut bool,
    target: &RfbTarget,
    password: Option<&str>,
    frame: &SharedFrame,
    notices: &Sender<RfbNotice>,
    wake: &Sender<EngineInput>,
) -> bool {
    match command {
        RfbCommand::Connect { .. } => {
            if active.is_some() {
                return true;
            }
            let endpoint = match resolve_endpoint(target) {
                Ok(endpoint) => endpoint,
                Err(message) => {
                    notify(
                        notices,
                        wake,
                        RfbNotice::Disconnected {
                            failure: RfbFailure::Transport(message),
                        },
                    );
                    return true;
                }
            };
            match Connection::open(&endpoint, password, std::sync::Arc::clone(frame)) {
                Ok(mut connection) => {
                    if *pending_full_before_connect {
                        connection.client.request_full_refresh();
                        *pending_full_before_connect = false;
                    }
                    let connected = connection.flush_outgoing();
                    notify(notices, wake, RfbNotice::Connected);
                    notify(notices, wake, RfbNotice::CursorReset);
                    match connected {
                        Ok(()) => *active = Some(connection),
                        Err(failure) => {
                            notify(notices, wake, RfbNotice::Disconnected { failure });
                        }
                    }
                }
                Err(message) => {
                    notify(
                        notices,
                        wake,
                        RfbNotice::Disconnected {
                            failure: RfbFailure::Transport(message),
                        },
                    );
                }
            }
        }
        RfbCommand::Disconnect => {
            *active = None;
            *pending_full_before_connect = false;
        }
        RfbCommand::SetRequestsEnabled(enabled) => {
            if let Some(connection) = active.as_mut() {
                let awaiting_before = connection.client.awaiting_update();
                connection.client.set_requests_enabled(enabled);
                if enabled && connection.full_refresh_armed {
                    connection.full_refresh_armed = false;
                    if awaiting_before && connection.client.awaiting_update() {
                        connection.client.request_full_refresh_now();
                    }
                }
                if let Err(failure) = connection.flush_outgoing() {
                    *active = None;
                    *pending_full_before_connect = false;
                    notify(notices, wake, RfbNotice::Disconnected { failure });
                }
            }
        }
        RfbCommand::RequestFullRefresh => {
            if let Some(connection) = active.as_mut() {
                connection.full_refresh_armed = true;
                if connection.client.requests_enabled() {
                    connection.full_refresh_armed = false;
                    connection.client.request_full_refresh_now();
                } else {
                    connection.client.request_full_refresh();
                }
                if let Err(failure) = connection.flush_outgoing() {
                    *active = None;
                    *pending_full_before_connect = false;
                    notify(notices, wake, RfbNotice::Disconnected { failure });
                }
            } else {
                *pending_full_before_connect = true;
            }
        }
        RfbCommand::Shutdown => return false,
    }
    true
}
