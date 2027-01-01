//! Shared data types and wire DTOs for the stream pipeline.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// Bytes per pixel in the single v0 pixel format (BGRX 8888, little-endian).
pub const BYTES_PER_PIXEL: u32 = 4;

/// Maximum framebuffer width accepted by the stream pipeline.
///
/// Matches QEMU's `VNC_MAX_WIDTH`.
pub const MAX_FB_WIDTH: u16 = 5120;

/// Maximum framebuffer height accepted by the stream pipeline.
///
/// Matches QEMU's `VNC_MAX_HEIGHT`.
pub const MAX_FB_HEIGHT: u16 = 2160;

/// Maximum framebuffer size in bytes (`5120 * 2160 * 4`).
pub const MAX_FB_BYTES: usize = 5120 * 2160 * 4;

/// Maximum number of windows in a [`WindowSnapshot`].
pub const MAX_WINDOWS: usize = 256;

/// Maximum number of top-level menus in a [`MenuBarSnapshot`].
pub const MAX_MENUBAR_MENUS: usize = 32;
/// Maximum number of menu item nodes (excluding top-level menus) in a
/// [`MenuBarSnapshot`].
pub const MAX_MENUBAR_ITEMS: usize = 512;
/// Maximum nesting depth of menu item `children` (top-level menu items are
/// depth 1).
pub const MAX_MENUBAR_DEPTH: usize = 4;
/// Maximum byte length of a menu or menu item title.
pub const MAX_MENUBAR_TITLE_BYTES: usize = 128;
/// Maximum byte length of a menu item shortcut display string.
pub const MAX_MENUBAR_SHORTCUT_BYTES: usize = 32;
/// Maximum byte length of the menu bar feed `bundle` field.
const MAX_MENUBAR_BUNDLE_BYTES: usize = 128;
/// Maximum byte length of the menu bar feed `app` field.
const MAX_MENUBAR_APP_BYTES: usize = 128;
/// Maximum byte length of the menu bar feed `inst` field (eight hex digits).
const MAX_MENUBAR_INST_BYTES: usize = 8;

/// Maximum byte length of `bundle` in a [`WindowInfo`].
const MAX_BUNDLE_BYTES: usize = 128;
/// Maximum byte length of `app` in a [`WindowInfo`].
const MAX_APP_BYTES: usize = 128;
/// Maximum byte length of `title` in a [`WindowInfo`].
const MAX_TITLE_BYTES: usize = 512;
/// Maximum byte length of `inst` in a [`WindowSnapshot`].
const MAX_INST_BYTES: usize = 128;
/// Maximum width or height of a window in guest points.
const MAX_WINDOW_EDGE: i32 = 65_535;

/// Pixel rectangle, half-open: `[x, x + w) x [y, y + h)`.
///
/// Value invariant: `w >= 0 && h >= 0`. The origin is the top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Rect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width; non-negative.
    pub w: i32,
    /// Height; non-negative.
    pub h: i32,
}

impl Rect {
    /// The canonical empty rectangle at the origin.
    pub const EMPTY: Self = Self {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };

    /// Creates a rectangle at `(x, y)` with size `(w, h)`.
    ///
    /// # Panics
    ///
    /// In debug builds, panics if `w` or `h` is negative.
    #[must_use]
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        debug_assert!(
            w >= 0 && h >= 0,
            "rect width and height must be non-negative"
        );
        Self { x, y, w, h }
    }

    /// Creates a rectangle from two corners, clamping negative extents to zero.
    #[must_use]
    pub fn from_corners(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self {
            x: x0,
            y: y0,
            w: x1.saturating_sub(x0).max(0),
            h: y1.saturating_sub(y0).max(0),
        }
    }

    /// Returns `true` when the rectangle covers no pixels (`w == 0 || h == 0`).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// Exclusive right edge (`x + w`), saturating at `i32::MAX`.
    #[must_use]
    pub fn right(&self) -> i32 {
        self.x.saturating_add(self.w)
    }

    /// Exclusive bottom edge (`y + h`), saturating at `i32::MAX`.
    #[must_use]
    pub fn bottom(&self) -> i32 {
        self.y.saturating_add(self.h)
    }

    /// Area in pixels (`w * h`).
    #[must_use]
    pub fn area(&self) -> i64 {
        i64::from(self.w) * i64::from(self.h)
    }

    /// Returns `true` when the half-open rectangle contains the pixel `(x, y)`.
    #[must_use]
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// Returns `true` when the two rectangles share at least one pixel.
    #[must_use]
    pub fn intersects(&self, other: Rect) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    /// Exact intersection, or [`Rect::EMPTY`] when the rectangles do not overlap.
    #[must_use]
    pub fn intersection(&self, other: Rect) -> Rect {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 <= x0 || y1 <= y0 {
            Rect::EMPTY
        } else {
            Rect::new(x0, y0, x1 - x0, y1 - y0)
        }
    }

    /// Clips the rectangle to `bounds`; same as [`Rect::intersection`].
    #[must_use]
    pub fn clip_to(&self, bounds: Rect) -> Rect {
        self.intersection(bounds)
    }

    /// Translates the rectangle by `(dx, dy)`.
    ///
    /// Coordinates saturate at the `i32` bounds.
    #[must_use]
    pub fn translate(&self, dx: i32, dy: i32) -> Rect {
        Rect {
            x: self.x.saturating_add(dx),
            y: self.y.saturating_add(dy),
            w: self.w,
            h: self.h,
        }
    }

    /// Smallest rectangle covering both inputs; empty rectangles are ignored.
    #[must_use]
    pub fn union_bounds(&self, other: Rect) -> Rect {
        if self.is_empty() {
            return if other.is_empty() { Rect::EMPTY } else { other };
        }
        if other.is_empty() {
            return *self;
        }
        Rect::from_corners(
            self.x.min(other.x),
            self.y.min(other.y),
            self.right().max(other.right()),
            self.bottom().max(other.bottom()),
        )
    }

    /// Moves all four edges inward by `dx` horizontally and `dy` vertically.
    ///
    /// Negative values are treated as zero. If the rectangle collapses, the
    /// result keeps the shifted origin with zero width or height.
    #[must_use]
    pub fn inset(&self, dx: i32, dy: i32) -> Rect {
        let dx = dx.max(0);
        let dy = dy.max(0);
        let w = i64::from(self.w) - 2 * i64::from(dx);
        let h = i64::from(self.h) - 2 * i64::from(dy);
        let w = i32::try_from(w.clamp(0, i64::from(i32::MAX))).unwrap_or(i32::MAX);
        let h = i32::try_from(h.clamp(0, i64::from(i32::MAX))).unwrap_or(i32::MAX);
        Rect::new(self.x.saturating_add(dx), self.y.saturating_add(dy), w, h)
    }
}

/// Size in points or pixels; positive wherever it denotes a screen size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Size {
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

/// Integer point in display coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Point {
    /// Horizontal coordinate.
    pub x: i32,
    /// Vertical coordinate.
    pub y: i32,
}

/// Normalized point with finite coordinates in `0.0..=1.0`.
///
/// Validated at the boundary through [`NormPoint::new`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormPoint {
    /// Horizontal fraction, `0.0..=1.0`.
    pub x: f64,
    /// Vertical fraction, `0.0..=1.0`.
    pub y: f64,
}

impl NormPoint {
    /// Creates a normalized point if both coordinates are finite and within
    /// `0.0..=1.0`.
    #[must_use]
    pub fn new(x: f64, y: f64) -> Option<Self> {
        if x.is_finite() && y.is_finite() && (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) {
            Some(Self { x, y })
        } else {
            None
        }
    }
}

/// Display profile of the VM (ADR 0010).
///
/// Wire and serde form: `"window"` or `"stream"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayProfile {
    /// Classic in-VM window display.
    Window,
    /// Headless engine with VNC stream presented as host windows.
    Stream,
}

/// Presentation view inside the [`DisplayProfile::Stream`] profile.
///
/// Switching views does not restart the VM. Wire and serde form:
/// `"app_windows"` or `"mac_mode"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamView {
    /// One host surface per guest application window.
    #[default]
    AppWindows,
    /// The full guest desktop as a single surface.
    MacMode,
}

/// Marker type documenting the single v0 pixel format.
///
/// BGRX 8888, 4 bytes per pixel, little-endian: in memory each pixel is
/// `[B, G, R, X]`. `X` carries no meaning and is copied through unchanged. The
/// same layout is DIBSection 32bpp BI_RGB, `WL_SHM_FORMAT_XRGB8888` and X11
/// depth 24.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelFormatTag;

/// Master framebuffer (composited guest screen) in BGRX format.
///
/// Invariant: `pixels.len() == stride * height` and `stride == width * 4`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameBuffer {
    /// Width in pixels.
    pub width: u16,
    /// Height in pixels.
    pub height: u16,
    stride: u32,
    pixels: Vec<u8>,
}

impl FrameBuffer {
    /// Creates a zeroed framebuffer of `width x height` pixels.
    ///
    /// Callers validate dimensions against [`MAX_FB_WIDTH`] and
    /// [`MAX_FB_HEIGHT`] before allocating.
    #[must_use]
    pub fn new(width: u16, height: u16) -> Self {
        let stride = u32::from(width) * BYTES_PER_PIXEL;
        let len = usize::from(width) * usize::from(height) * (BYTES_PER_PIXEL as usize);
        Self {
            width,
            height,
            stride,
            pixels: vec![0; len],
        }
    }

    /// Bytes per row (`width * 4`).
    #[must_use]
    pub fn stride(&self) -> u32 {
        self.stride
    }

    /// Raw BGRX pixel bytes, row-major from top to bottom.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Mutable raw BGRX pixel bytes.
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }

    /// Byte offset of pixel `(x, y)`, or `None` when it lies outside the
    /// framebuffer.
    #[must_use]
    pub fn row_offset(&self, x: u16, y: u16) -> Option<usize> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let stride = usize::try_from(self.stride).ok()?;
        let bpp = usize::try_from(BYTES_PER_PIXEL).ok()?;
        Some(usize::from(y) * stride + usize::from(x) * bpp)
    }

    /// Length of the pixel buffer in bytes.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }

    /// Framebuffer dimensions as `(width, height)`.
    #[must_use]
    pub fn dims(&self) -> (u16, u16) {
        (self.width, self.height)
    }
}

/// Stable identifier of a host surface presented from the stream.
pub type SurfaceId = u64;

/// Synthetic surface carrying the active menu bar strip.
pub const MENUBAR_SURFACE_ID: SurfaceId = 1;

/// Synthetic surface carrying the full guest desktop in Mac mode.
pub const MAC_DESKTOP_SURFACE_ID: SurfaceId = 2;

/// Returns the surface identifier of a guest application window.
///
/// The identifier is `(1 << 32) | CGWindowID` and stays stable while the
/// window id is alive.
#[must_use]
pub fn app_surface_id(window_id: u32) -> SurfaceId {
    (1u64 << 32) | u64::from(window_id)
}

/// One window in a [`WindowSnapshot`].
///
/// Coordinates `x`, `y`, `w`, `h` are in points of the guest display (Quartz,
/// origin at the top-left corner of the main display). `x` and `y` may be
/// negative when the window is partially off-screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowInfo {
    /// CoreGraphics window id (`CGWindowID`); non-zero.
    pub id: u32,
    /// Process identifier owning the window.
    pub pid: i32,
    /// CoreGraphics window layer (`kCGWindowLayer`).
    pub layer: i32,
    /// Front-to-back index (`0` is frontmost); normalized by the bridge.
    pub z: u32,
    /// Bundle identifier, or an empty string when unknown.
    pub bundle: String,
    /// Application name; never empty.
    pub app: String,
    /// Window title when available (requires Screen Recording), otherwise `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Left edge in guest points.
    pub x: i32,
    /// Top edge in guest points.
    pub y: i32,
    /// Width in guest points; non-negative.
    pub w: i32,
    /// Height in guest points; non-negative.
    pub h: i32,
    /// `kCGWindowIsOnscreen`.
    pub on_screen: bool,
    /// Accessibility minimized state when available, otherwise `false`.
    pub minimized: bool,
}

/// Active menu bar slot in guest display points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MenuBarSlot {
    /// Menu bar height in points; greater than zero.
    pub h: u32,
    /// Left edge of the usable strip; less than `x1`.
    pub x0: u32,
    /// Right edge of the usable strip.
    pub x1: u32,
}

/// Full validated snapshot of the guest desktop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowSnapshot {
    /// Monotonic sequence number of the `wingeom` stream.
    pub seq: u64,
    /// Eight-hex-digit identifier of the `wingeom` run.
    pub inst: String,
    /// Guest display size in points; both dimensions positive.
    pub disp: [u32; 2],
    /// Backing scale factor (`backingScaleFactor`), `0.5..=8.0`.
    pub scale: f32,
    /// Frontmost application pid reported by the guest, if any.
    pub front_pid: Option<i32>,
    /// Active menu bar slot when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub menubar: Option<MenuBarSlot>,
    /// Windows in front-to-back order; at most [`MAX_WINDOWS`] with unique ids.
    pub windows: Vec<WindowInfo>,
    /// Host receive time; not part of the wire format.
    #[serde(skip)]
    pub received_at_ms: u64,
}

// `scale` is an `f32`, which cannot derive `Eq`; normalized snapshots always
// carry a finite scale, so equality is an equivalence relation for valid data.
impl Eq for WindowSnapshot {}

impl WindowSnapshot {
    /// Validates the snapshot shape and returns a normalized copy with
    /// `z = index`.
    ///
    /// Checks that `disp` is positive, `scale` is finite and within
    /// `0.5..=8.0`, `inst` is within its byte limit, there are at most
    /// [`MAX_WINDOWS`] windows with unique non-zero ids, `w` and `h` are in
    /// `0..=65535`, `app` is non-empty, and `bundle`, `app` and `title` are
    /// within their byte limits without control characters. Window `z` values
    /// are overwritten with their index in `windows`.
    ///
    /// # Errors
    ///
    /// Returns [`SnapshotError`] describing the first violated shape rule.
    pub fn normalized(mut self) -> Result<Self, SnapshotError> {
        if self.disp[0] == 0 || self.disp[1] == 0 {
            return Err(SnapshotError::InvalidDisplay {
                width: self.disp[0],
                height: self.disp[1],
            });
        }
        if !self.scale.is_finite() || self.scale < 0.5 || self.scale > 8.0 {
            return Err(SnapshotError::InvalidScale {
                value: self.scale.to_string(),
            });
        }
        check_snapshot_string("inst", &self.inst, MAX_INST_BYTES)?;
        let count = self.windows.len();
        if count > MAX_WINDOWS {
            return Err(SnapshotError::TooManyWindows { count });
        }
        let mut seen = HashSet::with_capacity(count);
        for (index, window) in self.windows.iter_mut().enumerate() {
            if window.id == 0 {
                return Err(SnapshotError::InvalidWindowId { id: window.id });
            }
            if !seen.insert(window.id) {
                return Err(SnapshotError::DuplicateWindowId { id: window.id });
            }
            if window.w < 0 || window.h < 0 {
                return Err(SnapshotError::NegativeWindowSize {
                    id: window.id,
                    w: window.w,
                    h: window.h,
                });
            }
            if window.w > MAX_WINDOW_EDGE || window.h > MAX_WINDOW_EDGE {
                return Err(SnapshotError::WindowTooLarge {
                    id: window.id,
                    w: window.w,
                    h: window.h,
                });
            }
            if window.app.trim().is_empty() {
                return Err(SnapshotError::EmptyApp { id: window.id });
            }
            check_window_string(window.id, "bundle", &window.bundle, MAX_BUNDLE_BYTES)?;
            check_window_string(window.id, "app", &window.app, MAX_APP_BYTES)?;
            if let Some(title) = window.title.as_deref() {
                check_window_string(window.id, "title", title, MAX_TITLE_BYTES)?;
            }
            window.z = u32::try_from(index).map_err(|_| SnapshotError::TooManyWindows { count })?;
        }
        Ok(self)
    }
}

/// Reasons a [`WindowSnapshot`] fails shape validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotError {
    /// Display size in points must have both dimensions positive.
    #[error("display size must be positive, got {width}x{height}")]
    InvalidDisplay {
        /// Reported display width.
        width: u32,
        /// Reported display height.
        height: u32,
    },
    /// Scale must be finite and within `0.5..=8.0`.
    #[error("scale must be finite and within 0.5..=8.0, got {value}")]
    InvalidScale {
        /// Formatted offending value.
        value: String,
    },
    /// The snapshot contains more than [`MAX_WINDOWS`] windows.
    #[error("too many windows: {count} (max {MAX_WINDOWS})")]
    TooManyWindows {
        /// Reported window count.
        count: usize,
    },
    /// A window has id zero.
    #[error("window id must be non-zero")]
    InvalidWindowId {
        /// Reported id.
        id: u32,
    },
    /// Two windows share the same `id`.
    #[error("duplicate window id {id}")]
    DuplicateWindowId {
        /// Repeated window id.
        id: u32,
    },
    /// A window has a negative width or height.
    #[error("window {id} has negative size {w}x{h}")]
    NegativeWindowSize {
        /// Window id.
        id: u32,
        /// Reported width.
        w: i32,
        /// Reported height.
        h: i32,
    },
    /// A window is wider or taller than 65535 points.
    #[error("window {id} size {w}x{h} exceeds 65535 points")]
    WindowTooLarge {
        /// Window id.
        id: u32,
        /// Reported width.
        w: i32,
        /// Reported height.
        h: i32,
    },
    /// A window has an empty or whitespace-only `app` name.
    #[error("window {id} has an empty app name")]
    EmptyApp {
        /// Window id.
        id: u32,
    },
    /// A snapshot string field exceeds its byte limit.
    #[error("snapshot field `{field}` exceeds {limit} bytes")]
    StringTooLong {
        /// Field name.
        field: &'static str,
        /// Maximum allowed byte length.
        limit: usize,
    },
    /// A snapshot string field contains a control character.
    #[error("snapshot field `{field}` contains a control character")]
    ControlCharacter {
        /// Field name.
        field: &'static str,
    },
    /// A window string field exceeds its byte limit.
    #[error("window {id} field `{field}` exceeds {limit} bytes")]
    WindowStringTooLong {
        /// Window id.
        id: u32,
        /// Field name.
        field: &'static str,
        /// Maximum allowed byte length.
        limit: usize,
    },
    /// A window string field contains a control character.
    #[error("window {id} field `{field}` contains a control character")]
    WindowControlCharacter {
        /// Window id.
        id: u32,
        /// Field name.
        field: &'static str,
    },
}

/// `NSWorkspace` events forwarded from `wingeom` and the `/windows` feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum WindowEvent {
    /// An application became frontmost (`activate`).
    Activate {
        /// Process identifier of the application.
        pid: i32,
        /// Bundle identifier, or an empty string when unknown.
        bundle: String,
        /// Localized application name.
        app: String,
    },
    /// An application launched (`launch`).
    Launch {
        /// Process identifier of the application.
        pid: i32,
        /// Bundle identifier, or an empty string when unknown.
        bundle: String,
        /// Localized application name.
        app: String,
    },
    /// An application terminated (`terminate`).
    Terminate {
        /// Process identifier of the application.
        pid: i32,
        /// Bundle identifier, or an empty string when unknown.
        bundle: String,
        /// Localized application name.
        app: String,
    },
    /// The active Space changed (`space`).
    Space {
        /// `CGSSpaceID` of the new active Space, or zero when unavailable.
        space_id: u64,
    },
}

/// Full menu bar snapshot from the `/menubar` v1 guest AX feed.
///
/// The wire envelope adds `"v":1` and `"type":"menubar"` around these fields
/// (validated by the bridge before deserializing this payload struct).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MenuBarSnapshot {
    /// Monotonic menu feed sequence; starts at 1 and is independent of the
    /// `/windows` sequence.
    pub seq: u64,
    /// Eight-hex-digit identifier of the `wingeom` helper instance.
    pub inst: String,
    /// Guest wall-clock time in Unix milliseconds.
    pub t: u64,
    /// Frontmost application process identifier; positive.
    pub pid: i32,
    /// Bundle identifier, or an empty string when unknown.
    pub bundle: String,
    /// Application name; never empty.
    pub app: String,
    /// Top-level menus; at most [`MAX_MENUBAR_MENUS`].
    pub menus: Vec<MenuBarMenu>,
    /// Host receive time; not part of the wire format.
    #[serde(skip)]
    pub received_at_ms: u64,
}

/// One top-level menu in a [`MenuBarSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MenuBarMenu {
    /// Top-level menu title (empty allowed).
    pub title: String,
    /// Whether the menu bar item is enabled.
    pub enabled: bool,
    /// Menu items; nested item nodes count toward [`MAX_MENUBAR_ITEMS`].
    pub items: Vec<MenuItem>,
}

/// One menu item in a [`MenuBarMenu`] or in another item's `children`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MenuItem {
    /// Item title; empty allowed for separators.
    pub title: String,
    /// Whether the item is enabled.
    pub enabled: bool,
    /// Display shortcut such as `⇧⌘N`, omitted when empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    /// Submenu items, omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<MenuItem>,
}

/// Reasons a [`MenuBarSnapshot`] fails shape validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MenuBarError {
    /// The helper instance id is not eight hex digits.
    #[error("menubar field `inst` must be eight hex digits")]
    InvalidInst,
    /// The menu feed sequence starts at 1.
    #[error("menubar `seq` must be non-zero")]
    InvalidSeq,
    /// The frontmost application pid must be positive.
    #[error("menubar `pid` must be positive, got {pid}")]
    InvalidPid {
        /// Reported pid.
        pid: i32,
    },
    /// A menu bar string field exceeds its byte limit.
    #[error("menubar field `{field}` exceeds {limit} bytes")]
    StringTooLong {
        /// Field name.
        field: &'static str,
        /// Maximum allowed byte length.
        limit: usize,
    },
    /// A menu bar string field contains a control character.
    #[error("menubar field `{field}` contains a control character")]
    ControlCharacter {
        /// Field name.
        field: &'static str,
    },
    /// A required menu bar string field is empty or whitespace-only.
    #[error("menubar field `{field}` must not be empty")]
    EmptyField {
        /// Field name.
        field: &'static str,
    },
    /// The snapshot contains more than [`MAX_MENUBAR_MENUS`] top-level menus.
    #[error("too many menus: {count} (max {MAX_MENUBAR_MENUS})")]
    TooManyMenus {
        /// Reported top-level menu count.
        count: usize,
    },
    /// The snapshot contains more than [`MAX_MENUBAR_ITEMS`] item nodes.
    #[error("too many menu items: {count} (max {MAX_MENUBAR_ITEMS})")]
    TooManyItems {
        /// Reported item node count at the first overflow.
        count: usize,
    },
    /// Menu item children nest deeper than [`MAX_MENUBAR_DEPTH`].
    #[error("menu item nesting exceeds depth {MAX_MENUBAR_DEPTH}")]
    DepthExceeded,
}

impl MenuBarSnapshot {
    /// Validates the snapshot shape and returns a normalized copy.
    ///
    /// Checks `inst` is eight hex digits, `seq` is non-zero, `pid` is
    /// positive, `bundle`/`app` fit their byte limits without control
    /// characters (`app` non-empty), there are at most [`MAX_MENUBAR_MENUS`]
    /// menus, at most [`MAX_MENUBAR_ITEMS`] item nodes in total (excluding
    /// top-level menus), nesting is at most [`MAX_MENUBAR_DEPTH`] items deep,
    /// every title fits [`MAX_MENUBAR_TITLE_BYTES`] without control
    /// characters, and shortcuts fit [`MAX_MENUBAR_SHORTCUT_BYTES`] without
    /// control characters; an empty shortcut normalizes to `None`.
    ///
    /// # Errors
    ///
    /// Returns [`MenuBarError`] describing the first violated rule.
    pub fn normalized(self) -> Result<Self, MenuBarError> {
        if self.inst.len() != MAX_MENUBAR_INST_BYTES
            || !self.inst.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(MenuBarError::InvalidInst);
        }
        if self.seq == 0 {
            return Err(MenuBarError::InvalidSeq);
        }
        if self.pid <= 0 {
            return Err(MenuBarError::InvalidPid { pid: self.pid });
        }
        check_menubar_string("bundle", &self.bundle, MAX_MENUBAR_BUNDLE_BYTES, true)?;
        check_menubar_string("app", &self.app, MAX_MENUBAR_APP_BYTES, false)?;
        if self.menus.len() > MAX_MENUBAR_MENUS {
            return Err(MenuBarError::TooManyMenus {
                count: self.menus.len(),
            });
        }
        let mut total_items = 0usize;
        let mut menus = Vec::with_capacity(self.menus.len());
        for menu in self.menus {
            check_menubar_string("menu title", &menu.title, MAX_MENUBAR_TITLE_BYTES, true)?;
            let items = normalize_menu_items(menu.items, 1, &mut total_items)?;
            menus.push(MenuBarMenu {
                title: menu.title,
                enabled: menu.enabled,
                items,
            });
        }
        Ok(Self {
            seq: self.seq,
            inst: self.inst,
            t: self.t,
            pid: self.pid,
            bundle: self.bundle,
            app: self.app,
            menus,
            received_at_ms: self.received_at_ms,
        })
    }
}

fn check_menubar_string(
    field: &'static str,
    value: &str,
    limit: usize,
    allow_empty: bool,
) -> Result<(), MenuBarError> {
    if value.len() > limit {
        return Err(MenuBarError::StringTooLong { field, limit });
    }
    if value.chars().any(char::is_control) {
        return Err(MenuBarError::ControlCharacter { field });
    }
    if !allow_empty && value.trim().is_empty() {
        return Err(MenuBarError::EmptyField { field });
    }
    Ok(())
}

fn normalize_menu_items(
    items: Vec<MenuItem>,
    depth: usize,
    total_items: &mut usize,
) -> Result<Vec<MenuItem>, MenuBarError> {
    if depth > MAX_MENUBAR_DEPTH {
        return Err(MenuBarError::DepthExceeded);
    }
    let mut normalized = Vec::with_capacity(items.len());
    for item in items {
        *total_items = total_items.saturating_add(1);
        if *total_items > MAX_MENUBAR_ITEMS {
            return Err(MenuBarError::TooManyItems {
                count: *total_items,
            });
        }
        check_menubar_string("item title", &item.title, MAX_MENUBAR_TITLE_BYTES, true)?;
        let shortcut = match item.shortcut {
            None => None,
            Some(shortcut) if shortcut.is_empty() => None,
            Some(shortcut) => {
                check_menubar_string(
                    "item shortcut",
                    &shortcut,
                    MAX_MENUBAR_SHORTCUT_BYTES,
                    false,
                )?;
                Some(shortcut)
            }
        };
        let children = if item.children.is_empty() {
            Vec::new()
        } else {
            normalize_menu_items(item.children, depth + 1, total_items)?
        };
        normalized.push(MenuItem {
            title: item.title,
            enabled: item.enabled,
            shortcut,
            children,
        });
    }
    Ok(normalized)
}

fn check_snapshot_string(
    field: &'static str,
    value: &str,
    limit: usize,
) -> Result<(), SnapshotError> {
    if value.len() > limit {
        return Err(SnapshotError::StringTooLong { field, limit });
    }
    if value.chars().any(char::is_control) {
        return Err(SnapshotError::ControlCharacter { field });
    }
    Ok(())
}

fn check_window_string(
    id: u32,
    field: &'static str,
    value: &str,
    limit: usize,
) -> Result<(), SnapshotError> {
    if value.len() > limit {
        return Err(SnapshotError::WindowStringTooLong { id, field, limit });
    }
    if value.chars().any(char::is_control) {
        return Err(SnapshotError::WindowControlCharacter { id, field });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
