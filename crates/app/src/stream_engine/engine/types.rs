//! Public configuration, commands and effects of the Stream engine.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use reims_platform::present;
use reims_stream::keymap::{ModifierMap, SmartModifierConfig};
use reims_stream::layout::HostGeometry;
use reims_stream::session_sm::{
    FailureReason, LogTag, PauseReason, PowerConfig, SessionPhase, SessionStatus, WakeReason,
};
use reims_stream::types::{StreamView, SurfaceId};

use super::window_feed::WindowSource;

/// Keymap and modifier configuration of one engine instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeymapConfig {
    /// Base modifier map used by the raw mode.
    pub base: ModifierMap,
    /// Smart modifier policy (defaults to `Smart`: host Ctrl becomes guest
    /// Cmd outside terminal applications).
    pub smart: SmartModifierConfig,
}

impl Default for KeymapConfig {
    fn default() -> Self {
        Self {
            base: ModifierMap::raw(),
            smart: SmartModifierConfig::default(),
        }
    }
}

/// RFB endpoint the engine dials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RfbEndpoint {
    /// Unix-domain socket (AF_UNIX).
    Unix(PathBuf),
    /// Loopback TCP endpoint on `127.0.0.1:<port>`.
    TcpLoopback {
        /// TCP port on the loopback interface.
        port: u16,
    },
}

/// Where the engine obtains the RFB endpoint and the VNC password.
#[derive(Clone)]
pub enum RfbTarget {
    /// Explicit endpoint and password.
    ///
    /// `password: None` is intended for local test servers that offer the
    /// `None` security type; production Stream sessions always pass a
    /// password and install it through QMP `set_password` before dialing.
    Direct {
        /// Endpoint to dial.
        endpoint: RfbEndpoint,
        /// VNC password, or `None` for an unauthenticated test server.
        password: Option<String>,
    },
    /// Read `stream.password` once at start and `stream.endpoint` before
    /// every RFB connect attempt from the VM Stream runtime directory.
    RuntimeDir(PathBuf),
}

impl fmt::Debug for RfbTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Direct { endpoint, password } => formatter
                .debug_struct("RfbTarget::Direct")
                .field("endpoint", endpoint)
                .field("password", &password.as_ref().map(|_| "<redacted>"))
                .finish(),
            Self::RuntimeDir(dir) => formatter
                .debug_tuple("RfbTarget::RuntimeDir")
                .field(dir)
                .finish(),
        }
    }
}

impl RfbTarget {
    /// Builds an explicit Unix-socket target with a VNC password.
    #[must_use]
    pub fn unix(path: impl Into<PathBuf>, password: impl Into<String>) -> Self {
        Self::Direct {
            endpoint: RfbEndpoint::Unix(path.into()),
            password: Some(password.into()),
        }
    }

    /// Builds a target that reads its endpoint and password from a Stream
    /// runtime directory.
    #[must_use]
    pub fn runtime_dir(dir: impl Into<PathBuf>) -> Self {
        Self::RuntimeDir(dir.into())
    }
}

/// Synchronous request to raise a guest window when a host surface gains
/// focus (submitted as the guest `raise_window` job without moving the guest
/// pointer).
pub type RaiseWindowHandler = Arc<dyn Fn(i32, u32) + Send + Sync>;

/// Callback receiving converted guest-bridge drag-in events from the
/// Surface Host Thread.
///
/// The engine converts the platform drag event, validates the resulting
/// [`reims_guest_bridge::HostDragEvent`] and returns `false` when invalid.
/// Lifecycle code typically forwards it to a per-VM drag relay.
pub type GuestDragHandler = Box<dyn Fn(reims_guest_bridge::HostDragEvent) -> bool + Send + Sync>;

/// Configuration of one [`super::StreamEngine`] instance.
pub struct StreamEngineConfig {
    /// Portable root (used to derive `vms/<name>/app-icons` unless
    /// [`Self::icon_dir`] overrides it).
    pub root: PathBuf,
    /// VM name used in UI snapshots and diagnostics.
    pub vm_name: String,
    /// Initial presentation view.
    pub view: StreamView,
    /// Host monitor work area and UI scale.
    pub host: HostGeometry,
    /// Modifier and keymap configuration.
    pub keymap: KeymapConfig,
    /// Whether host surfaces accept file drops for the guest.
    pub drop_to_guest: bool,
    /// RFB endpoint or runtime directory source.
    pub rfb: RfbTarget,
    /// Guest window snapshot source polled by the engine main loop.
    pub window_source: Option<Box<dyn WindowSource>>,
    /// Optional drag-in callback (converted to the platform [`present::DragSink`]).
    pub drag_handler: Option<GuestDragHandler>,
    /// Optional idle power policy; `None` disables automatic pause.
    pub power: Option<PowerConfig>,
    /// Optional override for the application icon directory.
    pub icon_dir: Option<PathBuf>,
    /// Optional waker invoked after a new UI snapshot is published.
    pub snapshot_waker: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Optional synchronous `raise_window` request handler for focus
    /// activation.
    pub raise_handler: Option<RaiseWindowHandler>,
}

impl fmt::Debug for StreamEngineConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StreamEngineConfig")
            .field("root", &self.root)
            .field("vm_name", &self.vm_name)
            .field("view", &self.view)
            .field("host", &self.host)
            .field("keymap", &self.keymap)
            .field("drop_to_guest", &self.drop_to_guest)
            .field("rfb", &self.rfb)
            .field("has_window_source", &self.window_source.is_some())
            .field("has_drag_handler", &self.drag_handler.is_some())
            .field("power", &self.power)
            .field("icon_dir", &self.icon_dir)
            .field("has_snapshot_waker", &self.snapshot_waker.is_some())
            .field("has_raise_handler", &self.raise_handler.is_some())
            .finish()
    }
}

impl StreamEngineConfig {
    /// Creates a configuration with the contract defaults: raw base modifier
    /// map, smart modifier mode, drop-to-guest disabled, no window feed, no
    /// idle auto-pause and the default icon directory.
    #[must_use]
    pub fn new(
        root: impl Into<PathBuf>,
        vm_name: impl Into<String>,
        view: StreamView,
        host: HostGeometry,
        rfb: RfbTarget,
    ) -> Self {
        Self {
            root: root.into(),
            vm_name: vm_name.into(),
            view,
            host,
            keymap: KeymapConfig::default(),
            drop_to_guest: false,
            rfb,
            window_source: None,
            drag_handler: None,
            power: None,
            icon_dir: None,
            snapshot_waker: None,
            raise_handler: None,
        }
    }

    /// Replaces the keymap configuration.
    #[must_use]
    pub fn with_keymap(mut self, keymap: KeymapConfig) -> Self {
        self.keymap = keymap;
        self
    }

    /// Sets the drop-to-guest policy.
    #[must_use]
    pub fn with_drop_to_guest(mut self, enabled: bool) -> Self {
        self.drop_to_guest = enabled;
        self
    }

    /// Attaches a guest window snapshot source.
    #[must_use]
    pub fn with_window_source(mut self, source: Box<dyn WindowSource>) -> Self {
        self.window_source = Some(source);
        self
    }

    /// Attaches the drag-in callback.
    #[must_use]
    pub fn with_drag_handler(mut self, handler: GuestDragHandler) -> Self {
        self.drag_handler = Some(handler);
        self
    }

    /// Sets the idle power policy.
    #[must_use]
    pub fn with_power(mut self, power: PowerConfig) -> Self {
        self.power = Some(power);
        self
    }

    /// Overrides the application icon directory.
    #[must_use]
    pub fn with_icon_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.icon_dir = Some(dir.into());
        self
    }

    /// Sets the snapshot waker.
    #[must_use]
    pub fn with_snapshot_waker(mut self, waker: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.snapshot_waker = Some(waker);
        self
    }

    /// Sets the synchronous focus-activation raise handler.
    #[must_use]
    pub fn with_raise_handler(mut self, handler: RaiseWindowHandler) -> Self {
        self.raise_handler = Some(handler);
        self
    }
}

/// Commands accepted by the engine thread from its owner.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineCommand {
    /// Switches the presentation view without restarting the VM or threads.
    SetView(StreamView),
    /// Pauses the VM with QMP `stop` and disables RFB update requests.
    Pause {
        /// Why the pause was requested.
        reason: PauseReason,
    },
    /// Resumes a paused VM with QMP `cont` and requests a full refresh.
    Resume {
        /// Why the wake was requested.
        reason: WakeReason,
    },
    /// Stops the stream session (flushes input, closes RFB, asks the
    /// lifecycle to stop the VM process).
    Stop,
    /// Updates the host work area and scale (for example after a DPI
    /// change) and reconfigures the present backend.
    Reconfigure(HostGeometry),
    /// Enables or disables drop-to-guest for every live surface.
    SetDropToGuest(bool),
    /// Stops the engine thread and all of its worker threads.
    Shutdown,
}

/// Notifications and lifecycle effects emitted by the engine thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineEffect {
    /// The session phase changed.
    PhaseChanged {
        /// New session phase.
        phase: SessionPhase,
        /// UI status derived from the phase.
        status: SessionStatus,
    },
    /// The session entered a terminal failure.
    Failed {
        /// Terminal failure cause.
        reason: FailureReason,
    },
    /// RFB transport connected (handshake not finished yet).
    RfbConnected,
    /// RFB handshake finished.
    RfbReady {
        /// Desktop width reported by `ServerInit`.
        width: u16,
        /// Desktop height reported by `ServerInit`.
        height: u16,
    },
    /// RFB transport was lost or the endpoint could not be dialed; the
    /// engine reconnects with session-machine backoff.
    RfbDisconnected {
        /// Diagnostic message, when available.
        message: Option<String>,
    },
    /// RFB authentication failed.
    RfbAuthFailed {
        /// Diagnostic message (never contains the password).
        message: String,
    },
    /// RFB protocol violation.
    RfbProtocolFailed {
        /// Diagnostic message.
        message: String,
    },
    /// QMP `set_password` succeeded; a runtime endpoint can be published.
    VncPasswordInstalled,
    /// QMP `set_password` failed permanently.
    VncPasswordFailed {
        /// Diagnostic message (never contains the password).
        message: String,
    },
    /// The session reached `Live` after initial sync or a wake resync.
    ResyncComplete,
    /// The session machine asked the lifecycle to stop the VM process.
    StopEngineRequested,
    /// The session machine requested a pause (the phase already changed).
    PauseRequested {
        /// Why the pause was requested.
        reason: PauseReason,
    },
    /// UX notice key emitted by the session machine.
    Notice {
        /// Static UX notice key.
        key: &'static str,
    },
    /// Structured log tag emitted by the session machine.
    Log(LogTag),
    /// Present backend fault.
    Fault(present::PresentFault),
    /// Host drag-out finished.
    DragOutFinished {
        /// Request identifier echoed from [`present::DragOutRequest`].
        request_id: u64,
        /// Final drag outcome.
        outcome: present::DragOutStatus,
    },
    /// User asked to close a surface window; best-effort Cmd+W was attempted.
    ClosedByUser {
        /// Affected surface.
        surface: SurfaceId,
    },
    /// User moved or resized a surface window; guest bounds are reapplied.
    GeometryChangedByUser {
        /// Affected surface.
        surface: SurfaceId,
    },
    /// A focused App surface asked the guest to raise its window without
    /// moving the guest pointer (`raise_window` job).
    RaiseWindow {
        /// Focused host surface.
        surface: SurfaceId,
        /// Owning guest process id.
        pid: i32,
        /// Guest window id (`CGWindowID`).
        window_id: u32,
    },
    /// Unicode/text fallback input that must be posted to the local bridge
    /// `POST /input/type` endpoint.
    TypeText {
        /// Text to type.
        text: String,
    },
    /// Guest bell (RFB Bell).
    Bell,
    /// Guest clipboard text (RFB `ServerCutText` within limits).
    CutText {
        /// Clip text reported by the guest.
        text: String,
    },
    /// Non-terminal runtime error (diagnostics).
    Error {
        /// Diagnostic message.
        message: String,
    },
}

/// Fatal error starting the engine.
#[derive(Debug)]
pub enum StreamEngineError {
    /// The present backend could not be started.
    Present(present::PresentError),
    /// A worker thread could not be spawned.
    Thread(std::io::Error),
}

impl fmt::Display for StreamEngineError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Present(error) => write!(formatter, "present backend failed to start: {error}"),
            Self::Thread(error) => {
                write!(formatter, "stream engine thread failed to start: {error}")
            }
        }
    }
}

impl std::error::Error for StreamEngineError {}

/// Converts a platform drag-in event into the guest-bridge DTO without
/// changing any field.
#[must_use]
pub fn convert_host_drag_event(
    event: &present::HostDragEvent,
) -> reims_guest_bridge::HostDragEvent {
    use present::HostDragPhase as PlatformPhase;
    use reims_guest_bridge::HostDragPhase as BridgePhase;
    let phase = match event.phase {
        PlatformPhase::Enter => BridgePhase::Enter,
        PlatformPhase::Over => BridgePhase::Over,
        PlatformPhase::Leave => BridgePhase::Leave,
        PlatformPhase::Drop => BridgePhase::Drop,
    };
    reims_guest_bridge::HostDragEvent {
        session: event.session,
        phase,
        display_index: event.display_index,
        norm_x: event.norm_x,
        norm_y: event.norm_y,
        in_image: event.in_image,
        paths: event.paths.clone(),
    }
}

/// Wraps a lifecycle drag handler into the synchronous [`present::DragSink`]
/// passed to the present backend.
#[must_use]
pub fn drag_sink_from_handler(handler: GuestDragHandler) -> present::DragSink {
    let handler = Arc::new(handler);
    Arc::new(move |event| {
        let guest = convert_host_drag_event(&event);
        if !guest.is_valid() {
            return false;
        }
        handler.as_ref()(guest)
    })
}
