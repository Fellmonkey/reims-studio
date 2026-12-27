//! Session phases, events, effects and timing constants.

use crate::types::{DisplayProfile, StreamView};

/// Time after the first full frame (or first window snapshot) within which
/// the guest must show an Aqua session before the session degrades to
/// [`DegradeReason::NoAquaSession`].
pub const AQUA_SESSION_TIMEOUT_MS: u64 = 15_000;

/// Time within which a wake must be confirmed and produce fresh frames
/// before the machine retries (up to [`WAKE_MAX_RETRIES`]) and then fails
/// with [`FailureReason::Timeout`].
pub const WAKE_TIMEOUT_MS: u64 = 2_000;

/// Maximum number of wake retries before failing with
/// [`FailureReason::Timeout`].
pub const WAKE_MAX_RETRIES: u8 = 2;

/// Base RFB reconnect backoff in milliseconds (`250 * 2^attempt`).
pub const RFB_RETRY_BASE_MS: u32 = 250;

/// Upper bound of the RFB reconnect backoff in milliseconds.
pub const RFB_RETRY_MAX_MS: u32 = 2_000;

/// Phase of the stream session state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPhase {
    /// No engine is running.
    Stopped,
    /// Launching the VM in Stream mode: launch -> QMP ready -> VNC password
    /// -> VNC listener.
    Starting,
    /// Connecting RFB (unix socket or loopback TCP).
    Connecting {
        /// Zero-based connection attempt index used for backoff.
        attempt: u32,
    },
    /// RFB is ready; waiting for a full frame, a fresh window snapshot and
    /// an Aqua-session signal.
    Syncing {
        /// A full frame has been applied since entering this sync.
        full_frame: bool,
        /// A fresh window snapshot has been received since entering this sync.
        fresh_windows: bool,
    },
    /// Streaming normally; frames and window snapshots are fresh.
    Live,
    /// Stream is degraded but the VM may still be running.
    Degraded {
        /// What degraded the stream.
        reason: DegradeReason,
    },
    /// VM is paused (`QMP stop`).
    Paused {
        /// Why the VM was paused.
        reason: PauseReason,
    },
    /// Resuming from pause (`QMP cont` sent, waiting for frames/windows).
    Waking,
    /// Saving the VM memory to disk.
    Hibernating {
        /// Real migration progress percentage, when known.
        percent: Option<u8>,
    },
    /// VM memory was saved; the engine may be stopped.
    Hibernated,
    /// Shutting the stream/VM down.
    Stopping,
    /// Terminal failure for this run.
    Failed {
        /// Failure cause.
        reason: FailureReason,
    },
}

/// Reason for [`SessionPhase::Degraded`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DegradeReason {
    /// RFB transport is down; reconnecting with backoff.
    RfbDisconnected,
    /// The guest stopped sending window snapshots; frames continue.
    WindowsStale,
    /// Frames flow, but no Aqua session/guest agent was seen after the
    /// timeout (guest is sitting at `loginwindow`).
    NoAquaSession,
}

/// Reason for [`SessionPhase::Paused`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PauseReason {
    /// Explicit user (or tray) pause.
    User,
    /// Automatic pause after the guest stayed idle.
    Idle,
}

/// Terminal failure cause of a stream run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureReason {
    /// VNC authentication was rejected.
    RfbAuth,
    /// RFB protocol violation or unsupported handshake.
    RfbProtocol,
    /// The VNC listener could not be reached.
    VncConnect,
    /// QMP handshake or command failure.
    Qmp,
    /// The engine process failed to start.
    EngineStart,
    /// The suspend snapshot belongs to another display profile.
    ResumeProfileMismatch,
    /// A timed operation (wake, start) timed out.
    Timeout,
    /// No Aqua session was available for a requested operation.
    NoAquaSession,
    /// The VM/engine stopped unexpectedly.
    Stopped,
}

/// UI-facing status derived from [`SessionPhase`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionStatus {
    /// Not running.
    Stopped,
    /// Starting, connecting RFB or syncing the first frame.
    Connecting,
    /// Live stream.
    Connected,
    /// Paused by the user or by idle power.
    Paused,
    /// Resuming from pause.
    Waking,
    /// Saving VM memory to disk.
    Hibernating,
    /// VM memory saved.
    Hibernated,
    /// Reconnecting RFB after a transport loss.
    Reconnecting,
    /// Window list is stale while frames continue.
    StaleWindows,
    /// Guest is at the login screen (no Aqua session).
    WaitingForLogin,
    /// Terminal failure.
    Failed,
    /// Shutting down.
    Stopping,
}

/// Reason for a wake request from [`SessionPhase::Paused`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WakeReason {
    /// User input arrived.
    Input,
    /// Tray or UI resume action.
    Tray,
    /// An application job was queued while paused.
    Job,
    /// View switch requested a live stream.
    ViewSwitch,
}

/// Inputs to [`crate::session_sm::SessionMachine::on_event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    /// Start the VM in Stream mode; `resume_from_hibernate` continues a
    /// hibernated run instead of booting fresh.
    StartStream {
        /// `true` to resume from a hibernation snapshot.
        resume_from_hibernate: bool,
    },
    /// The engine accepted `reims-ctl start` and the QMP socket exists.
    EngineStarted,
    /// QMP handshake completed.
    QmpReady,
    /// QMP `set_password` was accepted.
    PasswordInstalled,
    /// QEMU is ready to accept VNC connections.
    VncListenerReady,
    /// RFB transport (unix or TCP) is established.
    RfbConnected,
    /// RFB handshake finished; dimensions from `ServerInit`.
    RfbReady {
        /// Framebuffer width in pixels.
        width: u16,
        /// Framebuffer height in pixels.
        height: u16,
    },
    /// RFB handshake or transport failed.
    RfbFailed {
        /// Failure cause.
        reason: FailureReason,
    },
    /// RFB transport was lost.
    RfbDisconnected,
    /// A full frame was applied after connect/wake.
    FullFrame {
        /// Event timestamp from the RFB thread.
        at_ms: u64,
    },
    /// A damage update was applied in sync.
    DamageFrame,
    /// A `/windows` snapshot or delta was accepted.
    WindowsSnapshot {
        /// Monotonic `wingeom` sequence number.
        seq: u64,
        /// Event timestamp from the bridge feed.
        at_ms: u64,
    },
    /// First `wingeom` hello/snapshot or successful user poll proves an Aqua
    /// session exists. During `Waking` any fresh window-feed message also
    /// proves the window feed is fresh without requiring a new snapshot
    /// sequence.
    AquaSessionSeen {
        /// Event timestamp from the bridge feed.
        at_ms: u64,
    },
    /// No `/windows` messages arrived for more than 3 seconds.
    WindowsStale,
    /// The window feed is updating again.
    WindowsFresh,
    /// Guest input was delivered or queued (activity signal and wake trigger).
    UserInput {
        /// Event timestamp.
        at_ms: u64,
    },
    /// An application job started.
    JobStarted {
        /// Job identifier.
        id: u64,
    },
    /// An application job finished.
    JobFinished {
        /// Job identifier.
        id: u64,
    },
    /// Audio activity changed.
    AudioActive(bool),
    /// Pause the running VM.
    PauseRequested {
        /// Why the pause was requested.
        reason: PauseReason,
    },
    /// QMP confirmed the VM is paused.
    Paused,
    /// Resume the paused VM.
    WakeRequested {
        /// Why the wake was requested.
        reason: WakeReason,
    },
    /// QMP confirmed the VM is running again (`query-status`).
    Resumed,
    /// Engine-side resync finished.
    ResyncComplete,
    /// Hibernate the VM (only when `hibernate_verified`).
    HibernateRequested,
    /// Migration progress update.
    HibernateProgress {
        /// Progress percentage, when known.
        percent: Option<u8>,
    },
    /// Hibernation finished.
    Hibernated,
    /// Hibernation failed.
    HibernateFailed {
        /// Failure description for logs.
        reason: String,
    },
    /// Stop the stream/VM.
    StopRequested,
    /// Engine/VM stopped.
    Stopped,
    /// Presentation view changed (App windows <-> Mac mode).
    ViewChanged {
        /// New view.
        view: StreamView,
    },
    /// Periodic timer tick.
    Tick {
        /// Current monotonic time in milliseconds.
        now_ms: u64,
    },
}

/// Outward effect emitted by [`crate::session_sm::SessionMachine::on_event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEffect {
    /// Start the engine/VM in the given display profile.
    LaunchEngine {
        /// Display profile to launch.
        profile: DisplayProfile,
    },
    /// Issue QMP `set_password` for the VNC password (Control priority).
    InstallVncPassword,
    /// Open an RFB connection; `full` requests a complete session start.
    ConnectRfb {
        /// `true` for a fresh full connection.
        full: bool,
    },
    /// Close the RFB connection.
    CloseRfb,
    /// Enable or disable outgoing RFB update requests.
    SetRequestsEnabled(bool),
    /// Request a complete framebuffer refresh.
    RequestFullRefresh,
    /// Issue QMP `stop`.
    SendQmpStop,
    /// Issue QMP `cont`.
    SendQmpCont,
    /// Release all held keys/buttons (Input priority).
    FlushInputs,
    /// Stop the engine/VM process.
    StopEngine,
    /// Resynchronize the guest clock after wake (Control priority).
    ResyncGuestClock,
    /// Clock, full frame and fresh window snapshot have been resynchronized
    /// (emitted on transitions into [`SessionPhase::Live`]).
    ResyncComplete,
    /// Start VM hibernation (QMP migrate to disk).
    RequestHibernate,
    /// Cancel an in-progress hibernation.
    CancelHibernate,
    /// Apply a presentation view.
    SetView(StreamView),
    /// Show or hide streamed surfaces.
    ShowSurfaces(bool),
    /// Request publication of a fresh UI snapshot.
    PublishSnapshot,
    /// Structured log entry.
    Log(LogTag),
    /// User-facing notice key (see UX dictionary).
    Notice {
        /// Static UX notice key.
        key: &'static str,
    },
    /// Schedule the next attempt after `ms` milliseconds.
    RetryAfter {
        /// Delay in milliseconds.
        ms: u32,
    },
}

/// Log tags carried by [`SessionEffect::Log`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogTag {
    /// Stream start requested.
    StartRequested,
    /// QMP handshake completed.
    QmpReady,
    /// RFB connection attempt started.
    RfbConnecting,
    /// RFB is ready.
    RfbReady,
    /// RFB failure or disconnect observed.
    RfbFailed,
    /// RFB reconnect scheduled.
    RfbRetryScheduled,
    /// Sync completed and the stream is live.
    Live,
    /// Window feed became stale.
    WindowsStale,
    /// Window feed recovered.
    WindowsFresh,
    /// No Aqua session detected in time.
    NoAquaSession,
    /// Aqua session signal received.
    AquaSessionSeen,
    /// Pause requested.
    PauseRequested,
    /// Wake requested.
    WakeRequested,
    /// Wake confirmed by QMP.
    Resumed,
    /// Wake retry scheduled.
    WakeRetry,
    /// Hibernation started.
    Hibernating,
    /// Hibernation finished.
    Hibernated,
    /// Hibernation failed.
    HibernateFailed,
    /// Stop requested.
    StopRequested,
    /// Session stopped.
    Stopped,
    /// Session failed.
    Failed,
    /// Presentation view changed.
    ViewChanged,
}
