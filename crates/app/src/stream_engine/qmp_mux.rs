//! Prioritized QMP multiplexer for the Stream engine.
//!
//! One actor thread owns the single QMP Unix-domain socket of a VM. Callers
//! submit commands through [`QmpMuxHandle`] at one of three priorities:
//! [`QmpPriority::Input`] (interactive guest input batches),
//! [`QmpPriority::Control`] (lifecycle and state commands) and
//! [`QmpPriority::Preview`] (periodic `screendump` frames). The actor
//! handshakes once per connection (`qmp_capabilities`), sends one command at
//! a time, enforces per-command reply timeouts and reconnects with backoff
//! when the connection drops.
//!
//! Scheduling: while Input has work it is served first; otherwise Control
//! goes before Preview. After [`INPUT_BURST_BEFORE_CONTROL`] consecutive
//! Input commands one waiting Control command is sent so steady input cannot
//! starve lifecycle work. Preview never runs while Input or Control is
//! waiting, and only one preview is ever pending (latest wins).

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::oneshot;

use crate::qmp::{QmpStream, connect_unix};

mod registry;
#[cfg_attr(
    not(test),
    expect(
        unused_imports,
        reason = "the Stream session lifecycle calls register/unregister"
    )
)]
pub(crate) use registry::{active_mux, register_active_mux, unregister_active_mux};

/// Maximum number of queued Input batches.
pub const INPUT_QUEUE_CAPACITY: usize = 64;
/// Maximum number of queued Control commands. Critical lifecycle commands
/// (`stop`, `cont`) may exceed it only when every slot already holds another
/// lifecycle command.
pub const CONTROL_QUEUE_CAPACITY: usize = 32;
/// Number of consecutive Input commands after which one waiting Control
/// command is sent before the next Input command.
pub const INPUT_BURST_BEFORE_CONTROL: u32 = 16;

/// Poll granularity while the actor waits on socket I/O: small enough to
/// notice shutdown and reply deadlines promptly, large enough not to spin.
const IO_POLL_SLICE: Duration = Duration::from_millis(20);

/// Scheduling class of a QMP command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QmpPriority {
    /// Interactive guest input batches (`input-send-event`). Served first;
    /// movable batches (absolute moves and wheel clicks) are evicted oldest
    /// first when the queue overflows, while key-up/button-up batches are
    /// never evicted.
    Input,
    /// Lifecycle and state commands (`stop`, `cont`, `set_password`, …).
    /// Served after Input and before Preview. Regular Control commands are
    /// rejected with [`QmpMuxError::Busy`] when the queue is full; critical
    /// lifecycle commands break past the cap.
    Control,
    /// Low-priority periodic work such as dashboard `screendump` frames.
    /// At most one pending preview is kept (latest wins), and it is sent
    /// only when Input and Control have nothing waiting and no preview is
    /// in flight.
    Preview,
}

/// Connection state of the QMP multiplexer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QmpMuxState {
    /// No live connection: the actor is waiting to reconnect or shut down.
    Disconnected,
    /// Dialing or performing the QMP greeting and `qmp_capabilities`
    /// handshake.
    Handshaking,
    /// Handshake complete; commands can be sent.
    Ready,
}

impl QmpMuxState {
    const DISCONNECTED: u8 = 0;
    const HANDSHAKING: u8 = 1;
    const READY: u8 = 2;

    fn encode(self) -> u8 {
        match self {
            Self::Disconnected => Self::DISCONNECTED,
            Self::Handshaking => Self::HANDSHAKING,
            Self::Ready => Self::READY,
        }
    }

    fn decode(value: u8) -> Self {
        match value {
            Self::HANDSHAKING => Self::Handshaking,
            Self::READY => Self::Ready,
            _ => Self::Disconnected,
        }
    }
}

/// Successful reply to a QMP command: the `return` payload of QEMU's reply
/// line (`Value::Null` when the reply carried no payload).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QmpReply {
    value: Value,
}

impl QmpReply {
    /// Borrows the `return` payload.
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// Consumes the reply and returns the `return` payload.
    pub fn into_value(self) -> Value {
        self.value
    }
}

/// Why a QMP command submitted through [`QmpMuxHandle`] did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QmpMuxError {
    /// The command was not queued: the Control queue was full and the command
    /// is not a critical lifecycle command, the Input queue had no movable
    /// batch to evict, or a critical Control command displaced this queued
    /// non-critical Control command.
    Busy,
    /// A queued Input batch or Preview was replaced before it was sent:
    /// Input overflow evicted an old move/wheel batch, or a newer Preview
    /// superseded an older one.
    Evicted,
    /// The connection dropped after the command was sent and before its
    /// reply arrived. The command is never re-sent automatically.
    Disconnected,
    /// No reply arrived within the per-command timeout; the connection was
    /// dropped and is re-established in the background.
    Timeout,
    /// QEMU answered with an `error` object.
    Rejected {
        /// QMP error class, for example `"CommandNotFound"`.
        class: String,
        /// Human-readable QMP error description.
        desc: String,
    },
    /// The QMP greeting or a reply line was malformed, or a command could
    /// not be encoded as JSON.
    Protocol(String),
    /// The multiplexer was shut down before the command completed.
    Shutdown,
}

impl std::fmt::Display for QmpMuxError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => formatter.write_str("QMP queue is full"),
            Self::Evicted => formatter.write_str("QMP command was replaced before it was sent"),
            Self::Disconnected => {
                formatter.write_str("QMP connection was lost before the reply arrived")
            }
            Self::Timeout => formatter.write_str("QMP command timed out waiting for a reply"),
            Self::Rejected { class, desc } => {
                write!(formatter, "QMP rejected the command ({class}): {desc}")
            }
            Self::Protocol(message) => write!(formatter, "QMP protocol error: {message}"),
            Self::Shutdown => formatter.write_str("QMP multiplexer was shut down"),
        }
    }
}

impl std::error::Error for QmpMuxError {}

/// Timing and reconnect parameters of the QMP multiplexer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QmpMuxConfig {
    /// Budget for one dial, greeting and `qmp_capabilities` handshake.
    pub handshake_timeout: Duration,
    /// Request/response timeout for ordinary commands.
    pub command_timeout: Duration,
    /// Request/response timeout for critical lifecycle commands (`stop`,
    /// `cont`).
    pub lifecycle_timeout: Duration,
    /// Delay before the first reconnect attempt after a connection failure.
    pub reconnect_min: Duration,
    /// Upper bound of the exponential reconnect backoff.
    pub reconnect_max: Duration,
    /// How long [`QmpMuxHandle::shutdown`] waits for the actor thread.
    pub join_timeout: Duration,
}

impl Default for QmpMuxConfig {
    fn default() -> Self {
        Self {
            handshake_timeout: Duration::from_secs(2),
            command_timeout: Duration::from_secs(3),
            lifecycle_timeout: Duration::from_secs(8),
            reconnect_min: Duration::from_millis(250),
            reconnect_max: Duration::from_secs(2),
            join_timeout: Duration::from_secs(2),
        }
    }
}

/// Spawner for the QMP multiplexer actor.
#[derive(Debug, Clone, Copy, Default)]
pub struct QmpMux;

impl QmpMux {
    /// Spawns the multiplexer actor for the QMP Unix-domain socket at
    /// `socket` with default timings.
    ///
    /// # Errors
    ///
    /// Returns the OS error when the actor thread cannot be spawned. Socket
    /// connection failures are not errors: the actor retries in the
    /// background and reports progress through [`QmpMuxState`].
    pub fn spawn(socket: impl Into<PathBuf>) -> std::io::Result<QmpMuxHandle> {
        Self::spawn_with(socket, QmpMuxConfig::default())
    }

    /// Spawns the multiplexer actor with explicit timing and reconnect
    /// parameters.
    ///
    /// # Errors
    ///
    /// Returns the OS error when the actor thread cannot be spawned.
    pub fn spawn_with(
        socket: impl Into<PathBuf>,
        config: QmpMuxConfig,
    ) -> std::io::Result<QmpMuxHandle> {
        let shared = Arc::new(Shared {
            socket: socket.into(),
            config,
            queues: Mutex::new(Queues::default()),
            wake: Condvar::new(),
            state: AtomicU8::new(QmpMuxState::Disconnected.encode()),
            shutdown: AtomicBool::new(false),
            finished: Mutex::new(false),
            finished_cv: Condvar::new(),
            thread: Mutex::new(None),
            handles: AtomicUsize::new(1),
        });
        let actor_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name(String::from("reims-qmp-mux"))
            .spawn(move || actor_thread(actor_shared))?;
        *lock(&shared.thread) = Some(thread);
        Ok(QmpMuxHandle { shared })
    }
}

/// Cloneable handle to the running QMP multiplexer actor.
pub struct QmpMuxHandle {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for QmpMuxHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("QmpMuxHandle")
            .field("state", &self.state())
            .finish()
    }
}

impl Clone for QmpMuxHandle {
    fn clone(&self) -> Self {
        self.shared.handles.fetch_add(1, Ordering::AcqRel);
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl Drop for QmpMuxHandle {
    fn drop(&mut self) {
        if self.shared.handles.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.shared.signal_shutdown();
        }
    }
}

impl QmpMuxHandle {
    /// Queues `command` at `priority` and returns a receiver for its reply.
    ///
    /// Queueing is non-blocking. Admission failures ([`QmpMuxError::Busy`],
    /// [`QmpMuxError::Evicted`], and [`QmpMuxError::Shutdown`] once the mux
    /// has stopped) are delivered through the receiver.
    pub fn request(
        &self,
        priority: QmpPriority,
        command: Value,
    ) -> oneshot::Receiver<Result<QmpReply, QmpMuxError>> {
        self.shared.submit(priority, command)
    }

    /// Queues one serialized `input-send-event` batch built from `events` at
    /// [`QmpPriority::Input`].
    ///
    /// This is the temporary input seam until `reims_stream::input::InputBatch`
    /// is available: callers pass the serialized QMP events (exactly what
    /// `InputBatch::to_qmp_command` places under `arguments.events`). The
    /// batch is classified as movable (evictable on overflow) only when every
    /// event is an absolute pointer move or a wheel click.
    pub fn input_events(
        &self,
        events: Vec<Value>,
    ) -> oneshot::Receiver<Result<QmpReply, QmpMuxError>> {
        self.request(QmpPriority::Input, input_send_event_command(events))
    }

    /// Returns the current connection state.
    pub fn state(&self) -> QmpMuxState {
        QmpMuxState::decode(self.shared.state.load(Ordering::SeqCst))
    }

    /// Shuts the multiplexer down and waits for the actor thread.
    ///
    /// Pending and in-flight commands resolve with [`QmpMuxError::Shutdown`].
    /// Returns once the actor has exited, or after
    /// [`QmpMuxConfig::join_timeout`] if the actor is still blocked in a
    /// handshake. Calling it again (or from a clone) is a no-op.
    pub fn shutdown(&self) {
        self.shared.shutdown();
    }
}

/// Builds a QMP `input-send-event` command from serialized event objects.
pub fn input_send_event_command(events: Vec<Value>) -> Value {
    serde_json::json!({
        "execute": "input-send-event",
        "arguments": { "events": events },
    })
}

/// One queued command with its reply channel and admission class.
struct Pending {
    command: Value,
    reply: oneshot::Sender<Result<QmpReply, QmpMuxError>>,
    /// Critical lifecycle command (`stop`/`cont`): may exceed the Control cap
    /// and gets the longer reply timeout.
    lifecycle: bool,
    /// Input batch consisting only of evictable events (moves and wheel).
    movable: bool,
}

#[derive(Default)]
struct Queues {
    input: VecDeque<Pending>,
    control: VecDeque<Pending>,
    preview: Option<Pending>,
}

impl Queues {
    /// Chooses the next priority class, or `None` when every queue is empty.
    ///
    /// Input wins while non-empty, except that after
    /// [`INPUT_BURST_BEFORE_CONTROL`] consecutive Input commands a waiting
    /// Control command gets one turn. Control always goes before Preview, so
    /// a pending preview is sent only when both are empty.
    fn next_priority(&self, consecutive_input: u32) -> Option<QmpPriority> {
        if consecutive_input >= INPUT_BURST_BEFORE_CONTROL && !self.control.is_empty() {
            return Some(QmpPriority::Control);
        }
        if !self.input.is_empty() {
            return Some(QmpPriority::Input);
        }
        if !self.control.is_empty() {
            return Some(QmpPriority::Control);
        }
        self.preview.is_some().then_some(QmpPriority::Preview)
    }

    fn pop(&mut self, priority: QmpPriority) -> Option<Pending> {
        match priority {
            QmpPriority::Input => self.input.pop_front(),
            QmpPriority::Control => self.control.pop_front(),
            QmpPriority::Preview => self.preview.take(),
        }
    }

    fn drain(&mut self, out: &mut Vec<Pending>) {
        out.extend(self.input.drain(..));
        out.extend(self.control.drain(..));
        out.extend(self.preview.take());
    }
}

struct Shared {
    socket: PathBuf,
    config: QmpMuxConfig,
    queues: Mutex<Queues>,
    wake: Condvar,
    state: AtomicU8,
    shutdown: AtomicBool,
    finished: Mutex<bool>,
    finished_cv: Condvar,
    thread: Mutex<Option<JoinHandle<()>>>,
    handles: AtomicUsize,
}

impl Shared {
    fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    fn set_state(&self, state: QmpMuxState) {
        self.state.store(state.encode(), Ordering::SeqCst);
    }

    /// Marks the mux as shutting down under the queue lock, so `submit`
    /// cannot enqueue after the actor has drained the queues.
    fn signal_shutdown(&self) {
        let _queues = lock(&self.queues);
        self.shutdown.store(true, Ordering::SeqCst);
        self.wake.notify_all();
    }

    fn shutdown(&self) {
        self.signal_shutdown();
        let mut finished = lock(&self.finished);
        let deadline = Instant::now() + self.config.join_timeout;
        while !*finished {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (guard, timeout) = self
                .finished_cv
                .wait_timeout(finished, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            finished = guard;
            if timeout.timed_out() {
                break;
            }
        }
        let exited = *finished;
        drop(finished);
        if exited {
            let thread = lock(&self.thread).take();
            if let Some(thread) = thread {
                // The actor has already recorded its exit; a panic payload
                // has no caller to propagate to from shutdown().
                let _ = thread.join();
            }
        }
    }

    fn submit(
        &self,
        priority: QmpPriority,
        command: Value,
    ) -> oneshot::Receiver<Result<QmpReply, QmpMuxError>> {
        let (reply, receiver) = oneshot::channel();
        let entry = Pending {
            lifecycle: priority == QmpPriority::Control && is_lifecycle_command(&command),
            movable: priority == QmpPriority::Input && is_movable_input(&command),
            command,
            reply,
        };
        let mut queues = lock(&self.queues);
        if self.is_shutdown() {
            drop(queues);
            resolve(entry.reply, Err(QmpMuxError::Shutdown));
            return receiver;
        }
        match priority {
            QmpPriority::Input => {
                if queues.input.len() >= INPUT_QUEUE_CAPACITY
                    && let Some(index) = queues.input.iter().position(|pending| pending.movable)
                    && let Some(evicted) = queues.input.remove(index)
                {
                    resolve(evicted.reply, Err(QmpMuxError::Evicted));
                }
                if queues.input.len() >= INPUT_QUEUE_CAPACITY {
                    drop(queues);
                    resolve(entry.reply, Err(QmpMuxError::Busy));
                    return receiver;
                }
                queues.input.push_back(entry);
            }
            QmpPriority::Control => {
                if queues.control.len() >= CONTROL_QUEUE_CAPACITY {
                    if entry.lifecycle {
                        if let Some(index) =
                            queues.control.iter().position(|pending| !pending.lifecycle)
                            && let Some(displaced) = queues.control.remove(index)
                        {
                            resolve(displaced.reply, Err(QmpMuxError::Busy));
                        }
                    } else {
                        drop(queues);
                        resolve(entry.reply, Err(QmpMuxError::Busy));
                        return receiver;
                    }
                }
                queues.control.push_back(entry);
            }
            QmpPriority::Preview => {
                if let Some(previous) = queues.preview.replace(entry) {
                    resolve(previous.reply, Err(QmpMuxError::Evicted));
                }
            }
        }
        self.wake.notify_one();
        drop(queues);
        receiver
    }

    /// Waits until `deadline`; `false` when shutdown was signalled first.
    fn wait_until(&self, deadline: Instant) -> bool {
        let mut queues = lock(&self.queues);
        loop {
            if self.is_shutdown() {
                return false;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return true;
            }
            let (guard, _timeout) = self
                .wake
                .wait_timeout(queues, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queues = guard;
        }
    }

    fn fail_queued(&self, error: QmpMuxError) {
        let mut drained = Vec::new();
        {
            let mut queues = lock(&self.queues);
            queues.drain(&mut drained);
        }
        for pending in drained {
            resolve(pending.reply, Err(error.clone()));
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn resolve(
    reply: oneshot::Sender<Result<QmpReply, QmpMuxError>>,
    result: Result<QmpReply, QmpMuxError>,
) {
    // The caller may already have dropped its receiver; the outcome is then
    // intentionally discarded.
    let _delivered = reply.send(result);
}

fn is_lifecycle_command(command: &Value) -> bool {
    matches!(
        command.get("execute").and_then(Value::as_str),
        Some("stop" | "cont")
    )
}

/// Whether an Input-priority command is a batch of evictable events only:
/// absolute pointer moves and wheel clicks. Key and button events (above all
/// key-up/button-up) make the batch protected, and non-input commands are
/// never evicted.
fn is_movable_input(command: &Value) -> bool {
    if command.get("execute").and_then(Value::as_str) != Some("input-send-event") {
        return false;
    }
    let Some(events) = command
        .pointer("/arguments/events")
        .and_then(Value::as_array)
    else {
        return false;
    };
    !events.is_empty() && events.iter().all(is_movable_event)
}

fn is_movable_event(event: &Value) -> bool {
    match event.get("type").and_then(Value::as_str) {
        Some("abs") => true,
        Some("btn") => matches!(
            event.pointer("/data/button").and_then(Value::as_str),
            Some("wheel-up" | "wheel-down" | "wheel-left" | "wheel-right")
        ),
        _ => false,
    }
}

/// Fails queued commands and records the actor exit even if `run_actor`
/// panics, so shutdown waiters and receivers never hang.
struct ActorGuard {
    shared: Arc<Shared>,
}

impl Drop for ActorGuard {
    fn drop(&mut self) {
        self.shared.set_state(QmpMuxState::Disconnected);
        self.shared.fail_queued(QmpMuxError::Shutdown);
        let mut finished = lock(&self.shared.finished);
        *finished = true;
        self.shared.finished_cv.notify_all();
    }
}

fn actor_thread(shared: Arc<Shared>) {
    let guard = ActorGuard {
        shared: Arc::clone(&shared),
    };
    run_actor(&shared);
    drop(guard);
}

fn next_command(shared: &Shared, consecutive_input: &mut u32) -> Option<(Pending, QmpPriority)> {
    let mut queues = lock(&shared.queues);
    loop {
        if shared.is_shutdown() {
            return None;
        }
        if let Some(priority) = queues.next_priority(*consecutive_input)
            && let Some(entry) = queues.pop(priority)
        {
            return Some((entry, priority));
        }
        // An empty queue ends a burst: the next Input command starts fresh.
        *consecutive_input = 0;
        queues = shared
            .wake
            .wait(queues)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
}

fn next_backoff(current: Duration, maximum: Duration) -> Duration {
    current.saturating_mul(2).min(maximum)
}

fn run_actor(shared: &Shared) {
    let socket = shared.socket.clone();
    let config = shared.config.clone();
    let mut stream: Option<BufReader<QmpStream>> = None;
    let mut backoff = config.reconnect_min;
    let mut retry_at: Option<Instant> = None;
    let mut consecutive_input: u32 = 0;
    // Bytes read past a reply line stay here for the next command so
    // unsolicited QMP events can never desynchronize reply framing.
    let mut pending: Vec<u8> = Vec::new();

    while !shared.is_shutdown() {
        if stream.is_none() {
            if let Some(deadline) = retry_at
                && !shared.wait_until(deadline)
            {
                break;
            }
            retry_at = None;
            if shared.is_shutdown() {
                break;
            }
            shared.set_state(QmpMuxState::Handshaking);
            match connect_unix(&socket, config.handshake_timeout) {
                Ok(reader) => {
                    if shared.is_shutdown() {
                        drop(reader);
                        break;
                    }
                    backoff = config.reconnect_min;
                    consecutive_input = 0;
                    pending.clear();
                    stream = Some(reader);
                    shared.set_state(QmpMuxState::Ready);
                }
                Err(_) => {
                    shared.set_state(QmpMuxState::Disconnected);
                    retry_at = Some(Instant::now() + backoff);
                    backoff = next_backoff(backoff, config.reconnect_max);
                    continue;
                }
            }
        }

        let Some((entry, priority)) = next_command(shared, &mut consecutive_input) else {
            break;
        };
        if entry.reply.is_closed() {
            continue;
        }
        match priority {
            QmpPriority::Input => {
                consecutive_input = consecutive_input
                    .saturating_add(1)
                    .min(INPUT_BURST_BEFORE_CONTROL);
            }
            QmpPriority::Control | QmpPriority::Preview => consecutive_input = 0,
        }
        let Some(active) = stream.as_mut() else {
            resolve(entry.reply, Err(QmpMuxError::Disconnected));
            shared.set_state(QmpMuxState::Disconnected);
            retry_at = Some(Instant::now() + backoff);
            backoff = next_backoff(backoff, config.reconnect_max);
            continue;
        };
        let timeout = if entry.lifecycle {
            config.lifecycle_timeout
        } else {
            config.command_timeout
        };
        match execute_command(active, &entry.command, timeout, shared, &mut pending) {
            ExecOutcome::Reply(result) => resolve(entry.reply, result),
            ExecOutcome::Lost(error) => {
                let shutting_down = matches!(error, QmpMuxError::Shutdown);
                pending.clear();
                drop(stream.take());
                shared.set_state(QmpMuxState::Disconnected);
                resolve(entry.reply, Err(error));
                if shutting_down {
                    break;
                }
                // The successful handshake reset `backoff` to `reconnect_min`.
                retry_at = Some(Instant::now() + backoff);
                backoff = next_backoff(backoff, config.reconnect_max);
            }
        }
    }
    drop(stream);
}

/// Result of one command exchange.
enum ExecOutcome {
    /// QMP answered (successfully or with an `error` object); the connection
    /// remains usable.
    Reply(Result<QmpReply, QmpMuxError>),
    /// The connection must be dropped; the error is the command outcome.
    Lost(QmpMuxError),
}

enum LineOutcome {
    Reply(Result<QmpReply, QmpMuxError>),
    Ignore,
    Malformed(String),
}

/// Sends one command and waits for its reply until `timeout` elapses.
///
/// The socket read timeout is driven in short slices so shutdown is noticed
/// while waiting for a slow peer. A timeout or a dropped connection makes
/// the stream unusable (the late reply would otherwise be mistaken for the
/// next command's reply), so callers drop it and reconnect.
fn execute_command(
    reader: &mut BufReader<QmpStream>,
    command: &Value,
    timeout: Duration,
    shared: &Shared,
    buffered: &mut Vec<u8>,
) -> ExecOutcome {
    if shared.is_shutdown() {
        return ExecOutcome::Lost(QmpMuxError::Shutdown);
    }
    let Ok(mut encoded) = serde_json::to_vec(command) else {
        return ExecOutcome::Reply(Err(QmpMuxError::Protocol(String::from(
            "cannot encode QMP command as JSON",
        ))));
    };
    encoded.push(b'\n');
    let deadline = Instant::now() + timeout;
    if set_write_timeout(reader.get_ref(), Some(timeout)).is_err() {
        return ExecOutcome::Lost(QmpMuxError::Disconnected);
    }
    if let Err(error) = reader
        .get_mut()
        .write_all(&encoded)
        .and_then(|()| reader.get_mut().flush())
    {
        return ExecOutcome::Lost(write_error(&error));
    }
    loop {
        while let Some(position) = buffered.iter().position(|byte| *byte == b'\n') {
            let raw: Vec<u8> = buffered.drain(..=position).collect();
            match parse_reply_line(&raw) {
                LineOutcome::Reply(result) => return ExecOutcome::Reply(result),
                LineOutcome::Ignore => {}
                LineOutcome::Malformed(message) => {
                    return ExecOutcome::Lost(QmpMuxError::Protocol(message));
                }
            }
        }
        if shared.is_shutdown() {
            return ExecOutcome::Lost(QmpMuxError::Shutdown);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return ExecOutcome::Lost(QmpMuxError::Timeout);
        }
        let slice = remaining.min(IO_POLL_SLICE).max(Duration::from_millis(1));
        if set_read_timeout(reader.get_ref(), Some(slice)).is_err() {
            return ExecOutcome::Lost(QmpMuxError::Disconnected);
        }
        match reader.fill_buf() {
            Ok([]) => return ExecOutcome::Lost(QmpMuxError::Disconnected),
            Ok(bytes) => {
                let len = bytes.len();
                buffered.extend_from_slice(bytes);
                reader.consume(len);
            }
            Err(error) if is_retryable_io(&error) => {}
            Err(_) => return ExecOutcome::Lost(QmpMuxError::Disconnected),
        }
    }
}

fn parse_reply_line(raw: &[u8]) -> LineOutcome {
    let Ok(text) = std::str::from_utf8(raw) else {
        return LineOutcome::Malformed(String::from("QMP reply line is not valid UTF-8"));
    };
    let text = text.trim();
    if text.is_empty() {
        return LineOutcome::Ignore;
    }
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return LineOutcome::Malformed(format!("malformed QMP reply line: {text}"));
    };
    if let Some(error) = value.get("error") {
        let class = error
            .get("class")
            .and_then(Value::as_str)
            .unwrap_or("GenericError");
        let desc = error
            .get("desc")
            .and_then(Value::as_str)
            .map_or_else(|| error.to_string(), str::to_owned);
        return LineOutcome::Reply(Err(QmpMuxError::Rejected {
            class: class.to_owned(),
            desc,
        }));
    }
    if let Some(payload) = value.get("return") {
        return LineOutcome::Reply(Ok(QmpReply {
            value: payload.clone(),
        }));
    }
    // Asynchronous QMP events (`{"event": ...}`) are not command replies.
    LineOutcome::Ignore
}

fn write_error(error: &std::io::Error) -> QmpMuxError {
    if is_timeout_kind(error) {
        QmpMuxError::Timeout
    } else {
        QmpMuxError::Disconnected
    }
}

fn is_timeout_kind(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    )
}

fn is_retryable_io(error: &std::io::Error) -> bool {
    is_timeout_kind(error) || error.kind() == std::io::ErrorKind::Interrupted
}

fn set_read_timeout(stream: &QmpStream, timeout: Option<Duration>) -> std::io::Result<()> {
    match stream {
        QmpStream::Unix { stream, .. } => stream.set_read_timeout(timeout),
        QmpStream::Tcp(stream) => stream.set_read_timeout(timeout),
        QmpStream::Mux(_) => Err(std::io::Error::other(
            "mux-backed QMP stream has no socket timeout",
        )),
    }
}

fn set_write_timeout(stream: &QmpStream, timeout: Option<Duration>) -> std::io::Result<()> {
    match stream {
        QmpStream::Unix { stream, .. } => stream.set_write_timeout(timeout),
        QmpStream::Tcp(stream) => stream.set_write_timeout(timeout),
        QmpStream::Mux(_) => Err(std::io::Error::other(
            "mux-backed QMP stream has no socket timeout",
        )),
    }
}

#[cfg(test)]
mod tests;
