//! Native host surfaces for streamed guest application windows.
//!
//! A present backend owns one Surface Host Thread that creates host windows,
//! copies planned blits into native buffers, translates host input and drag
//! events into platform-neutral messages and reports user-driven window
//! changes back to the stream engine. The Win32 backend is selected on
//! Windows; other hosts get an [`UnsupportedBackend`] until their backend
//! lands.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::thread::JoinHandle;

pub use drop_target::{
    DragSink, DropTargetSession, HostDragEvent, HostDragPhase, PresentedRect, map_pointer,
};
pub use reims_stream::blit::{FrameSet, SurfaceBlits};
pub use reims_stream::input::{HostInputEvent, PointerButton};
pub use reims_stream::layout::{GeometryPolicy, HostGeometry, SurfacePlacement};
pub use reims_stream::rfb::CursorImage;
pub use reims_stream::types::Size;
use reims_stream::types::{StreamView, SurfaceId};

#[cfg(any(windows, test))]
mod cursor;
mod drop_target;
#[cfg(any(windows, test))]
mod mapping;
#[cfg(test)]
mod tests;
#[cfg(any(target_os = "linux", test))]
mod x11;

mod wayland;

#[cfg(windows)]
mod win32;

pub use wayland::WaylandBackend;

/// The host window system a backend targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PresentKind {
    /// Windows Win32 windows, GDI and OLE.
    Win32,
    /// Wayland surfaces.
    Wayland,
    /// X11 windows.
    X11,
}

/// Cursor update requested by the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CursorCommand {
    /// Use a custom cursor image supplied by the guest.
    Set(CursorImage),
    /// Restore the host system cursor.
    Reset,
}

/// One frame's presentation plan for the Surface Host Thread.
#[derive(Debug, Clone, PartialEq)]
pub struct PresentPlan {
    /// Monotonic plan revision.
    pub revision: u64,
    /// Diagnostic correlation metadata: RFB damage frame sequence that
    /// produced this plan.
    ///
    /// Backends may ignore it and must not change presentation behavior based
    /// on it. `0` before any damage frame; a new RFB connection restarts the
    /// sequence.
    pub frame_seq: u64,
    /// Diagnostic correlation metadata: guest window geometry snapshot
    /// sequence (`WindowSnapshot.seq`).
    ///
    /// Backends may ignore it and must not change presentation behavior based
    /// on it. `None` before the first window snapshot.
    pub geometry_seq: Option<u64>,
    /// Active stream view.
    pub view: StreamView,
    /// Front-to-back placements with their desired order.
    pub placements: Vec<SurfacePlacement>,
    /// Per-surface blit operations for this frame.
    pub blits: Vec<SurfaceBlits>,
    /// Cursor state after this frame.
    pub cursor: CursorCommand,
    /// Surface the engine wants focused, when it changed.
    pub focus_hint: Option<SurfaceId>,
}

/// Effect allowed for a host drag-out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOutEffect {
    /// Copy only: the drag source never offers or accepts a move.
    Copy,
}

/// Request to start a host drag of already staged files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DragOutRequest {
    /// Engine-assigned request identifier echoed in the finish event.
    pub request_id: u64,
    /// Surface the guest drag started on.
    pub origin_surface: SurfaceId,
    /// Host paths to drag.
    pub files: Vec<PathBuf>,
    /// Effect the OS may offer.
    pub allowed_effect: DragOutEffect,
}

/// How a host drag-out ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOutStatus {
    /// A drop target accepted the files.
    Dropped,
    /// The drag was cancelled before a drop.
    Cancelled,
    /// The drag was cancelled by the watchdog because no button was held.
    Unheld,
}

impl From<crate::drag_out::DragOutcome> for DragOutStatus {
    fn from(outcome: crate::drag_out::DragOutcome) -> Self {
        match outcome {
            crate::drag_out::DragOutcome::Dropped => Self::Dropped,
            crate::drag_out::DragOutcome::Cancelled => Self::Cancelled,
            crate::drag_out::DragOutcome::Unheld => Self::Unheld,
        }
    }
}

/// Commands sent from the stream engine to the Surface Host Thread.
#[derive(Debug)]
pub enum PresentCommand {
    /// Present one planned frame.
    Present {
        /// Frame plan including placements, blits and cursor.
        plan: PresentPlan,
        /// Frames locked for the duration of the copies.
        frames: FrameSet,
    },
    /// Change the cursor without a new frame.
    SetCursor(CursorCommand),
    /// Show a hidden surface window.
    ShowSurface(SurfaceId),
    /// Hide a surface window without destroying it.
    HideSurface(SurfaceId),
    /// Destroy a surface window and its resources.
    CloseSurface(SurfaceId),
    /// Give a surface window focus and bring it forward.
    FocusSurface(SurfaceId),
    /// Restack a surface window.
    RaiseSurface {
        /// Surface to restack.
        surface: SurfaceId,
        /// Surface to place it directly above, or `None` for the top.
        above: Option<SurfaceId>,
    },
    /// Enable or disable the drop target of a surface.
    SetDropTarget {
        /// Target surface.
        surface: SurfaceId,
        /// Whether drops are accepted.
        enabled: bool,
    },
    /// Start a host drag of staged files on its own thread.
    StartDragOut {
        /// Drag request from the stream engine.
        request: DragOutRequest,
    },
    /// Replace the host geometry used for logical-to-physical conversions.
    Reconfigure(HostGeometry),
    /// Stop the Surface Host Thread and release every surface.
    Shutdown,
    /// Sets the guest display size in points used to normalize drop
    /// coordinates.
    SetDisplay(Size),
    /// Updates the title of a surface window.
    SetTitle {
        /// Target surface.
        surface: SurfaceId,
        /// New title text.
        title: String,
    },
    /// Updates the icon of a surface window from an ICO file.
    SetIcon {
        /// Target surface.
        surface: SurfaceId,
        /// Path to an ICO file, or `None` to clear the icon.
        icon: Option<PathBuf>,
    },
}

/// Non-pixel faults reported by the Surface Host Thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresentFault {
    /// The rendering device or its backing memory was lost.
    LostDevice,
    /// The host compositor or desktop session went away.
    CompositorGone,
    /// A host window could not be created or configured.
    WindowFailed {
        /// Affected surface, when known.
        surface: Option<SurfaceId>,
    },
    /// A surface buffer could not be allocated or painted.
    PresentationFailed {
        /// Affected surface.
        surface: SurfaceId,
    },
    /// A custom cursor image could not be converted.
    CursorFailed,
    /// A drag source or drop target operation could not be started.
    DragFailed,
}

/// Events sent from the Surface Host Thread to the stream engine.
#[derive(Debug, Clone, PartialEq)]
pub enum PresentEvent {
    /// Host input for a surface.
    Input(HostInputEvent),
    /// A surface window gained focus.
    SurfaceFocused(SurfaceId),
    /// A surface window lost focus.
    SurfaceBlurred(SurfaceId),
    /// The user asked to close a surface window.
    ClosedByUser(SurfaceId),
    /// The user resized a surface window.
    ResizedByUser {
        /// Resized surface.
        surface: SurfaceId,
        /// New content width in host logical pixels.
        w: u32,
        /// New content height in host logical pixels.
        h: u32,
        /// Host scale used for the conversion.
        scale: f32,
    },
    /// The user moved a surface window.
    MovedByUser {
        /// Moved surface.
        surface: SurfaceId,
        /// New content origin x in host logical pixels.
        x: i32,
        /// New content origin y in host logical pixels.
        y: i32,
    },
    /// A host-driven resize interaction started or ended; while active, the
    /// engine applies guest geometry changes immediately so live frames follow
    /// the host window.
    ResizeActive {
        /// Surface being resized.
        surface: SurfaceId,
        /// Whether a resize interaction is active.
        active: bool,
    },
    /// A host-driven move interaction started or ended; while active, the
    /// engine applies guest geometry changes immediately so live frames follow
    /// the host window without snapping back.
    MoveActive {
        /// Surface being moved.
        surface: SurfaceId,
        /// Whether a move interaction is active.
        active: bool,
    },
    /// A host-driven resize interaction ended; the engine should reconcile
    /// the host window with the guest bounds after they settle.
    GeometrySettled {
        /// Surface whose interaction ended.
        surface: SurfaceId,
    },
    /// A host drag-out finished.
    DragOutFinished {
        /// Request identifier from [`DragOutRequest::request_id`].
        request_id: u64,
        /// Final drag outcome.
        outcome: DragOutStatus,
    },
    /// A non-pixel backend fault.
    Fault(PresentFault),
}

/// Backend startup or command-channel error.
#[derive(Debug, thiserror::Error)]
pub enum PresentError {
    /// No backend implementation exists for this host.
    #[error("the {kind:?} present backend is not available on this host")]
    Unsupported {
        /// Requested backend kind.
        kind: PresentKind,
    },
    /// `start` was called twice on one backend value.
    #[error("the present backend has already been started")]
    AlreadyStarted,
    /// The Surface Host Thread could not be spawned.
    #[error("could not start the surface host thread: {0}")]
    Thread(#[from] std::io::Error),
    /// Thread initialization failed before the backend became ready.
    #[error("the surface host thread failed to initialize: {0}")]
    Initialize(String),
}

/// Channels and thread handle returned by [`PresentBackend::start`].
pub struct PresentChannels {
    /// Command sender to the Surface Host Thread.
    pub commands: Sender<PresentCommand>,
    /// Event receiver from the Surface Host Thread.
    pub events: Receiver<PresentEvent>,
    /// Join handle of the Surface Host Thread.
    pub thread: JoinHandle<()>,
}

/// A host presentation backend with a single Surface Host Thread.
pub trait PresentBackend: Send {
    /// Which host window system this backend targets.
    fn kind(&self) -> PresentKind;
    /// Geometry policy selected by this backend.
    fn policy(&self) -> GeometryPolicy;
    /// Starts the Surface Host Thread and returns its channels.
    fn start(
        &mut self,
        host: HostGeometry,
        drag: DragSink,
    ) -> Result<PresentChannels, PresentError>;
}

/// Backend stub for hosts whose presentation backend is not implemented yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnsupportedBackend {
    kind: PresentKind,
}

impl UnsupportedBackend {
    /// Creates a stub for `kind`.
    #[must_use]
    pub fn new(kind: PresentKind) -> Self {
        Self { kind }
    }
}

impl PresentBackend for UnsupportedBackend {
    fn kind(&self) -> PresentKind {
        self.kind
    }

    fn policy(&self) -> GeometryPolicy {
        GeometryPolicy::Mirror
    }

    fn start(
        &mut self,
        _host: HostGeometry,
        _drag: DragSink,
    ) -> Result<PresentChannels, PresentError> {
        Err(PresentError::Unsupported { kind: self.kind })
    }
}

/// Win32 presentation backend.
///
/// On Windows it owns a Surface Host Thread with a Win32 message pump, GDI
/// DIBSection surfaces and OLE drop targets. On other hosts [`PresentBackend::start`]
/// returns [`PresentError::Unsupported`].
#[derive(Debug, Default)]
pub struct Win32Backend {
    started: bool,
}

impl Win32Backend {
    /// Creates an unstarted Win32 backend.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl PresentBackend for Win32Backend {
    fn kind(&self) -> PresentKind {
        PresentKind::Win32
    }

    fn policy(&self) -> GeometryPolicy {
        GeometryPolicy::Native
    }

    fn start(
        &mut self,
        host: HostGeometry,
        drag: DragSink,
    ) -> Result<PresentChannels, PresentError> {
        if self.started {
            return Err(PresentError::AlreadyStarted);
        }
        #[cfg(windows)]
        {
            let channels = win32::start(host, drag)?;
            self.started = true;
            Ok(channels)
        }
        #[cfg(not(windows))]
        {
            let _ = (host, drag);
            Err(PresentError::Unsupported {
                kind: PresentKind::Win32,
            })
        }
    }
}

/// X11 presentation backend.
///
/// On Linux it owns a Surface Host Thread with a dedicated X11 connection,
/// MIT-SHM (falling back to `PutImage`) pixel buffers and XDND version 5
/// drag-in and drag-out. On other hosts [`PresentBackend::start`] returns
/// [`PresentError::Unsupported`].
#[derive(Debug, Default)]
pub struct X11Backend {
    started: bool,
}

impl X11Backend {
    /// Creates an unstarted X11 backend.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl PresentBackend for X11Backend {
    fn kind(&self) -> PresentKind {
        PresentKind::X11
    }

    fn policy(&self) -> GeometryPolicy {
        GeometryPolicy::Mirror
    }

    fn start(
        &mut self,
        host: HostGeometry,
        drag: DragSink,
    ) -> Result<PresentChannels, PresentError> {
        if self.started {
            return Err(PresentError::AlreadyStarted);
        }
        #[cfg(target_os = "linux")]
        {
            let channels = x11::start(host, drag)?;
            self.started = true;
            Ok(channels)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (host, drag);
            Err(PresentError::Unsupported {
                kind: PresentKind::X11,
            })
        }
    }
}

/// Returns the presentation backend for the current host.
///
/// Windows always gets [`Win32Backend`]. On Linux a Wayland session (a
/// non-empty `WAYLAND_DISPLAY`) gets [`WaylandBackend`], otherwise an X11
/// display gets [`X11Backend`]; a session without either gets an
/// [`UnsupportedBackend`] naming the expected window system.
#[must_use]
pub fn backend_for_host() -> Box<dyn PresentBackend> {
    #[cfg(windows)]
    {
        Box::new(Win32Backend::new())
    }
    #[cfg(target_os = "linux")]
    {
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty());
        if wayland {
            return Box::new(WaylandBackend::new());
        }
        let x11 = std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty());
        if x11 {
            Box::new(X11Backend::new())
        } else {
            Box::new(UnsupportedBackend::new(PresentKind::X11))
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Box::new(UnsupportedBackend::new(PresentKind::Wayland))
    }
}
