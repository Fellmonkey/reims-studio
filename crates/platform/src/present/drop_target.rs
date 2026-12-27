//! Platform-neutral host drag-in event shapes and drop-target math.
//!
//! The drop-target state machine is pure: it freezes the presented guest
//! rectangle at drag entry, maps surface-local pointer coordinates into
//! normalized guest-display coordinates and derives the event the backend
//! hands to the synchronous [`DragSink`] from every OS callback.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use reims_stream::types::{Rect, Size, SurfaceId};

/// The phase of one live host drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostDragPhase {
    /// Files entered the surface; `paths` names them.
    Enter,
    /// The pointer moved over the surface.
    Over,
    /// The drag left the surface without dropping.
    Leave,
    /// The drag dropped on the surface.
    Drop,
}

/// One live host-drag event delivered to the launcher's drag-in relay.
#[derive(Debug, Clone, PartialEq)]
pub struct HostDragEvent {
    /// The drag session's number, the same from enter to drop.
    pub session: u64,
    /// What happened.
    pub phase: HostDragPhase,
    /// The guest display the pointer is over.
    pub display_index: u32,
    /// The pointer's horizontal place over the display image, `0..=1`.
    pub norm_x: f64,
    /// The pointer's vertical place over the display image, `0..=1`.
    pub norm_y: f64,
    /// Whether the pointer is over the image.
    pub in_image: bool,
    /// The host files the drag carries, 1..=64 on `Enter`, empty otherwise.
    pub paths: Vec<String>,
}

impl HostDragEvent {
    /// Validates what the OS callbacks cannot: a nonzero session, finite
    /// coordinates in `0.0..=1.0`, and `Enter` carrying 1 to 64 non-empty host
    /// paths while the other phases carry none.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let unit = |value: f64| value.is_finite() && (0.0..=1.0).contains(&value);
        if self.session == 0 || !unit(self.norm_x) || !unit(self.norm_y) {
            return false;
        }
        match self.phase {
            HostDragPhase::Enter => {
                !self.paths.is_empty()
                    && self.paths.len() <= 64
                    && self.paths.iter().all(|path| !path.is_empty())
            }
            HostDragPhase::Over | HostDragPhase::Leave | HostDragPhase::Drop => {
                self.paths.is_empty()
            }
        }
    }
}

/// Synchronous in-process receiver of host drag events from drop targets.
///
/// Must not block and returns `true` when a handler accepted the event. A
/// `false` answer makes the drop target decline the OS drag immediately.
pub type DragSink = Arc<dyn Fn(HostDragEvent) -> bool + Send + Sync>;

/// Content rectangle of a surface and the guest-display rectangle it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresentedRect {
    /// Image rectangle inside the surface client area, in surface pixels.
    pub image_rect: Rect,
    /// Presented guest-display rectangle, in guest points.
    pub presented: Rect,
}

/// Maps a surface-local pointer position into normalized guest-display
/// coordinates.
///
/// The normalized coordinates are fractions of the whole guest display (not
/// of the window). `in_image` is true when the point lies inside
/// `image_rect` and `presented` is non-empty. Degenerate or non-finite input
/// yields `(0.0, 0.0, false)`.
#[must_use]
pub fn map_pointer(
    presented: &PresentedRect,
    disp: Size,
    local_x: f64,
    local_y: f64,
) -> (f64, f64, bool) {
    let image = presented.image_rect;
    let shown = presented.presented;
    if image.w <= 0
        || image.h <= 0
        || shown.w <= 0
        || shown.h <= 0
        || disp.w == 0
        || disp.h == 0
        || !local_x.is_finite()
        || !local_y.is_finite()
    {
        return (0.0, 0.0, false);
    }
    let in_image = local_x >= f64::from(image.x)
        && local_x < f64::from(image.right())
        && local_y >= f64::from(image.y)
        && local_y < f64::from(image.bottom());
    let rx = (local_x - f64::from(image.x)) / f64::from(image.w);
    let ry = (local_y - f64::from(image.y)) / f64::from(image.h);
    let gx = f64::from(shown.x) + rx * f64::from(shown.w);
    let gy = f64::from(shown.y) + ry * f64::from(shown.h);
    let norm_x = (gx / f64::from(disp.w)).clamp(0.0, 1.0);
    let norm_y = (gy / f64::from(disp.h)).clamp(0.0, 1.0);
    (norm_x, norm_y, in_image)
}

/// Process-wide live drag session counter; values are nonzero.
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

fn next_session() -> u64 {
    let session = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
    if session == 0 {
        NEXT_SESSION.fetch_add(1, Ordering::Relaxed)
    } else {
        session
    }
}

/// One active drop-target session on a surface.
///
/// The presented rectangle is frozen at [`DropTargetSession::begin`] so
/// window moves or resizes during a drag do not shift the mapping. The
/// `offered` flag records that the drop target is enabled and the sink
/// accepted the drag; `in_image` is refreshed from every pointer position.
#[derive(Debug, Clone, PartialEq)]
pub struct DropTargetSession {
    surface: SurfaceId,
    session: u64,
    presented: PresentedRect,
    enabled: bool,
    offered: bool,
    in_image: bool,
    active: bool,
}

impl DropTargetSession {
    /// Starts a new session for `surface` with a freshly allocated nonzero
    /// session number and the frozen presented geometry.
    #[must_use]
    pub fn begin(surface: SurfaceId, presented: PresentedRect, enabled: bool) -> Self {
        Self {
            surface,
            session: next_session(),
            presented,
            enabled,
            offered: false,
            in_image: false,
            active: false,
        }
    }

    /// Surface this session belongs to.
    #[must_use]
    pub fn surface(&self) -> SurfaceId {
        self.surface
    }

    /// Session number shared by every event from enter to leave or drop.
    #[must_use]
    pub fn session(&self) -> u64 {
        self.session
    }

    /// Frozen presented geometry.
    #[must_use]
    pub fn presented(&self) -> PresentedRect {
        self.presented
    }

    /// Whether the drag is still in progress.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Whether the drop target is enabled and the sink accepted the drag.
    #[must_use]
    pub fn accepts(&self) -> bool {
        self.enabled && self.offered
    }

    /// Whether the target is enabled, accepted the drag and the last pointer
    /// position was inside the image; this is the condition for answering
    /// `COPY` to the OS.
    #[must_use]
    pub fn is_offered(&self) -> bool {
        self.accepts() && self.in_image
    }

    /// Marks the drag as rejected by the sink; later phases are ignored.
    pub fn reject(&mut self) {
        self.offered = false;
        self.active = false;
    }

    /// Builds the `Enter` event and marks the session active.
    ///
    /// `offered` records that the sink accepted the drag; the backend calls
    /// [`Self::reject`] when the sink returns `false`.
    pub fn enter(
        &mut self,
        disp: Size,
        local: (f64, f64),
        paths: &[String],
        offered: bool,
    ) -> HostDragEvent {
        let (norm_x, norm_y, in_image) = map_pointer(&self.presented, disp, local.0, local.1);
        self.active = true;
        self.offered = offered;
        self.in_image = in_image;
        HostDragEvent {
            session: self.session,
            phase: HostDragPhase::Enter,
            display_index: 0,
            norm_x,
            norm_y,
            in_image,
            paths: paths.to_vec(),
        }
    }

    /// Builds an `Over` event, refreshing `in_image` at `local`.
    pub fn over(&mut self, disp: Size, local: (f64, f64)) -> HostDragEvent {
        let (norm_x, norm_y, in_image) = map_pointer(&self.presented, disp, local.0, local.1);
        self.in_image = in_image;
        HostDragEvent {
            session: self.session,
            phase: HostDragPhase::Over,
            display_index: 0,
            norm_x,
            norm_y,
            in_image,
            paths: Vec::new(),
        }
    }

    /// Builds the synthetic or real `Leave` event and ends the session.
    pub fn leave(&mut self) -> HostDragEvent {
        self.active = false;
        self.offered = false;
        self.in_image = false;
        HostDragEvent {
            session: self.session,
            phase: HostDragPhase::Leave,
            display_index: 0,
            norm_x: 0.0,
            norm_y: 0.0,
            in_image: false,
            paths: Vec::new(),
        }
    }

    /// Builds the `Drop` event at `local` and ends the session.
    pub fn drop(&mut self, disp: Size, local: (f64, f64)) -> HostDragEvent {
        let (norm_x, norm_y, in_image) = map_pointer(&self.presented, disp, local.0, local.1);
        self.in_image = in_image;
        self.active = false;
        self.offered = false;
        HostDragEvent {
            session: self.session,
            phase: HostDragPhase::Drop,
            display_index: 0,
            norm_x,
            norm_y,
            in_image,
            paths: Vec::new(),
        }
    }
}
