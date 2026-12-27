//! Pure Wayland presentation helpers: window identity, hit zones, scroll
//! accumulation, evdev key mapping, buffer layout and cursor conversion.

use reims_stream::input::HostKey;
use reims_stream::layout::{PlacementGeometry, SurfacePlacement, WindowRole};
use reims_stream::rfb::CursorImage;
use reims_stream::types::{MAC_DESKTOP_SURFACE_ID, MENUBAR_SURFACE_ID, Rect, SurfaceId};

/// Maximum surface framebuffer width, mirroring the guest framebuffer limit.
pub const MAX_SURFACE_WIDTH: u32 = 5120;
/// Maximum surface framebuffer height, mirroring the guest framebuffer limit.
pub const MAX_SURFACE_HEIGHT: u32 = 2160;
/// Maximum bytes of one surface shadow buffer.
pub const MAX_SURFACE_BYTES: usize = 5120 * 2160 * 4;
/// Height of the title strip used for moving a window, in logical pixels.
pub const TITLE_STRIP_HEIGHT: i32 = 28;
/// Width of the interactive resize border, in logical pixels.
pub const RESIZE_BORDER: i32 = 6;
/// Left inset of the title drag strip covering the guest window buttons.
pub const TRAFFIC_LIGHT_INSET: i32 = 80;
/// Maximum title length in characters.
pub const MAX_TITLE_CHARS: usize = 512;
/// Wayland wheel units per notch (`axis_value120`).
pub const WHEEL_120_UNIT: i32 = 120;
/// Continuous scroll pixels that add up to one notch.
pub const AXIS_PIXELS_PER_NOTCH: f64 = 24.0;
/// Largest cursor image dimension accepted from the guest.
pub const MAX_CURSOR_DIM: u32 = 512;

/// Clamps a host scale to a usable positive range.
#[must_use]
pub fn sanitize_host_scale(host_scale: f32) -> f32 {
    if host_scale.is_finite() && host_scale > 0.0 {
        host_scale.clamp(0.25, 8.0)
    } else {
        1.0
    }
}

/// Chooses the initial window title for a surface: `"Mac mode"` for the
/// synthetic desktop, the application name when known, and the product name
/// otherwise.
#[must_use]
pub fn initial_title(surface: SurfaceId, app: &str) -> String {
    if surface == MAC_DESKTOP_SURFACE_ID {
        return String::from("Mac mode");
    }
    let trimmed = app.trim();
    let source = if trimmed.is_empty() {
        "Reims Studio"
    } else {
        trimmed
    };
    source.chars().take(MAX_TITLE_CHARS).collect()
}

/// Keeps only characters valid in a desktop file id (ASCII alphanumerics,
/// `.`, `-` and `_`), replacing any other run with a single `-`.
#[must_use]
pub fn sanitize_app_id_part(raw: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(ch);
        } else {
            pending_dash = true;
        }
        if out.len() >= 128 {
            break;
        }
    }
    out
}

/// Builds the Wayland `app_id` for a surface.
///
/// Per-application windows use `reims-<sanitized bundle>` (the base name of
/// `reims-<sanitized bundle>.desktop`); windows without a bundle fall back to
/// `reims-app-<sanitized app>` and finally `reims-app`. Synthetic surfaces use
/// `reims-mac-mode` and `reims-menubar`.
#[must_use]
pub fn app_id_for(surface: SurfaceId, bundle: &str, app: &str) -> String {
    if surface == MAC_DESKTOP_SURFACE_ID {
        return String::from("reims-mac-mode");
    }
    if surface == MENUBAR_SURFACE_ID {
        return String::from("reims-menubar");
    }
    let bundle_part = sanitize_app_id_part(bundle);
    if !bundle_part.is_empty() {
        return format!("reims-{bundle_part}");
    }
    let app_part = sanitize_app_id_part(app);
    if !app_part.is_empty() {
        return format!("reims-app-{app_part}");
    }
    String::from("reims-app")
}

/// Clamps a logical surface size to compositor-suggested bounds, keeping each
/// dimension at least one pixel.
#[must_use]
pub fn clamp_to_bounds(size: (u32, u32), bounds: Option<(u32, u32)>) -> (u32, u32) {
    match bounds {
        Some((max_width, max_height)) if max_width > 0 && max_height > 0 => {
            (size.0.min(max_width).max(1), size.1.min(max_height).max(1))
        }
        _ => (size.0.max(1), size.1.max(1)),
    }
}

/// Logical size of a placement in host pixels.
#[must_use]
pub fn logical_size_for(placement: &SurfacePlacement, host_scale: f32) -> (u32, u32) {
    let scale = sanitize_host_scale(host_scale);
    match placement.geometry {
        PlacementGeometry::Managed { size_points, .. }
            if size_points.w > 0 && size_points.h > 0 =>
        {
            (
                scaled_dimension(size_points.w, scale),
                scaled_dimension(size_points.h, scale),
            )
        }
        PlacementGeometry::Mirrored { rect } if rect.w > 0 && rect.h > 0 => (
            u32::try_from(rect.w).unwrap_or(1),
            u32::try_from(rect.h).unwrap_or(1),
        ),
        _ => {
            let width = u32::try_from(placement.fb_rect.w).unwrap_or(1).max(1);
            let height = u32::try_from(placement.fb_rect.h).unwrap_or(1).max(1);
            (width, height)
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the scaled value is finite and clamped to 1..=32768 before the integer conversion"
)]
fn scaled_dimension(points: u32, scale: f32) -> u32 {
    let value = (f64::from(points) * f64::from(scale)).round();
    value.clamp(1.0, 32768.0) as u32
}

/// Interactive hit zones of one surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitZones {
    /// Whether the edges resize the window.
    pub resizable: bool,
    /// Height of the title drag strip in logical pixels (`0` disables it).
    pub drag_strip: i32,
    /// Left inset of the drag strip in logical pixels.
    pub drag_left_inset: i32,
}

/// Corner or edge selected for an interactive resize.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeEdge {
    /// Top edge.
    Top,
    /// Bottom edge.
    Bottom,
    /// Left edge.
    Left,
    /// Right edge.
    Right,
    /// Top-left corner.
    TopLeft,
    /// Top-right corner.
    TopRight,
    /// Bottom-left corner.
    BottomLeft,
    /// Bottom-right corner.
    BottomRight,
}

/// Result of hit-testing a pointer press against a surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// The press belongs to the guest content.
    Content,
    /// The press starts an interactive window move.
    Drag,
    /// The press starts an interactive resize on the given edge.
    Resize(ResizeEdge),
}

/// Returns the interactive hit zones for a window role.
///
/// Application windows resize on all edges and drag on the title strip right
/// of the guest window buttons. Sheets drag on the whole title strip. Menus,
/// popups, the synthetic menu bar and the Mac mode desktop forward every press
/// to the guest.
#[must_use]
pub fn hit_zones_for(role: &WindowRole) -> HitZones {
    match role {
        WindowRole::App => HitZones {
            resizable: true,
            drag_strip: TITLE_STRIP_HEIGHT,
            drag_left_inset: TRAFFIC_LIGHT_INSET,
        },
        WindowRole::Sheet { .. } => HitZones {
            resizable: false,
            drag_strip: TITLE_STRIP_HEIGHT,
            drag_left_inset: 0,
        },
        WindowRole::Popup { .. }
        | WindowRole::MenuBar { .. }
        | WindowRole::Dock
        | WindowRole::Desktop
        | WindowRole::System => HitZones {
            resizable: false,
            drag_strip: 0,
            drag_left_inset: 0,
        },
    }
}

/// Hit-tests a pointer press in surface-local logical coordinates.
#[must_use]
pub fn hit_test(x: f64, y: f64, width: u32, height: u32, zones: HitZones) -> Hit {
    if width == 0 || height == 0 || !x.is_finite() || !y.is_finite() {
        return Hit::Content;
    }
    let w = f64::from(width);
    let h = f64::from(height);
    if x < 0.0 || y < 0.0 || x >= w || y >= h {
        return Hit::Content;
    }
    if zones.resizable {
        let width_i = i32::try_from(width).unwrap_or(i32::MAX);
        let height_i = i32::try_from(height).unwrap_or(i32::MAX);
        let border = f64::from(RESIZE_BORDER.min(width_i).min(height_i));
        let left = x < border;
        let right = x >= w - border;
        let top = y < border;
        let bottom = y >= h - border;
        let edge = match (left, right, top, bottom) {
            (true, _, true, _) => Some(ResizeEdge::TopLeft),
            (_, true, true, _) => Some(ResizeEdge::TopRight),
            (true, _, _, true) => Some(ResizeEdge::BottomLeft),
            (_, true, _, true) => Some(ResizeEdge::BottomRight),
            (true, _, _, _) => Some(ResizeEdge::Left),
            (_, true, _, _) => Some(ResizeEdge::Right),
            (_, _, true, _) => Some(ResizeEdge::Top),
            (_, _, _, true) => Some(ResizeEdge::Bottom),
            _ => None,
        };
        if let Some(edge) = edge {
            return Hit::Resize(edge);
        }
    }
    if zones.drag_strip > 0 && y < f64::from(zones.drag_strip) {
        let half = i32::try_from(width / 2).unwrap_or(i32::MAX);
        let inset = zones.drag_left_inset.max(0).min(half);
        if x >= f64::from(inset) {
            return Hit::Drag;
        }
    }
    Hit::Content
}

/// Accumulates Wayland scroll deltas for one axis into whole notches.
///
/// The accumulated value is the Wayland sign convention (positive means down
/// for a vertical axis or right for a horizontal axis); callers flip the
/// vertical sign for [`reims_stream::input::HostInputEvent::Wheel`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ScrollAccumulator {
    remainder: f64,
}

impl ScrollAccumulator {
    /// Creates a zeroed accumulator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one axis event and returns the whole notches completed now.
    ///
    /// High-resolution `value120` units win when present, then discrete steps,
    /// then continuous pixel deltas measured at [`AXIS_PIXELS_PER_NOTCH`].
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the accumulated notch count is clamped to the i32 range before the conversion"
    )]
    pub fn push(&mut self, value120: i32, discrete: i32, absolute: f64) -> i32 {
        let delta = if value120 != 0 {
            f64::from(value120) / f64::from(WHEEL_120_UNIT)
        } else if discrete != 0 {
            f64::from(discrete)
        } else if absolute.is_finite() && absolute != 0.0 {
            absolute / AXIS_PIXELS_PER_NOTCH
        } else {
            return 0;
        };
        let total = self.remainder + delta;
        let whole = total.trunc();
        self.remainder = total - whole;
        let whole = whole.clamp(f64::from(i32::MIN), f64::from(i32::MAX));
        whole as i32
    }
}

/// Extracts a single printable character from a keyboard event's UTF-8 text.
#[must_use]
pub fn text_from_utf8(utf8: Option<&str>) -> Option<char> {
    let mut chars = utf8?.chars();
    let first = chars.next()?;
    if chars.next().is_some() || first.is_control() {
        return None;
    }
    Some(first)
}

/// Maps a Linux evdev key code (as delivered by `wl_keyboard.key`) to a host
/// key by physical US position.
#[must_use]
pub fn host_key_from_evdev(code: u32) -> Option<HostKey> {
    let key = match code {
        1 => HostKey::Escape,
        2 => HostKey::Digit1,
        3 => HostKey::Digit2,
        4 => HostKey::Digit3,
        5 => HostKey::Digit4,
        6 => HostKey::Digit5,
        7 => HostKey::Digit6,
        8 => HostKey::Digit7,
        9 => HostKey::Digit8,
        10 => HostKey::Digit9,
        11 => HostKey::Digit0,
        12 => HostKey::Minus,
        13 => HostKey::Equal,
        14 => HostKey::Backspace,
        15 => HostKey::Tab,
        16 => HostKey::Q,
        17 => HostKey::W,
        18 => HostKey::E,
        19 => HostKey::R,
        20 => HostKey::T,
        21 => HostKey::Y,
        22 => HostKey::U,
        23 => HostKey::I,
        24 => HostKey::O,
        25 => HostKey::P,
        26 => HostKey::BracketLeft,
        27 => HostKey::BracketRight,
        28 => HostKey::Enter,
        29 => HostKey::ControlLeft,
        30 => HostKey::A,
        31 => HostKey::S,
        32 => HostKey::D,
        33 => HostKey::F,
        34 => HostKey::G,
        35 => HostKey::H,
        36 => HostKey::J,
        37 => HostKey::K,
        38 => HostKey::L,
        39 => HostKey::Semicolon,
        40 => HostKey::Quote,
        41 => HostKey::Backquote,
        42 => HostKey::ShiftLeft,
        43 => HostKey::Backslash,
        44 => HostKey::Z,
        45 => HostKey::X,
        46 => HostKey::C,
        47 => HostKey::V,
        48 => HostKey::B,
        49 => HostKey::N,
        50 => HostKey::M,
        51 => HostKey::Comma,
        52 => HostKey::Period,
        53 => HostKey::Slash,
        54 => HostKey::ShiftRight,
        55 => HostKey::NumpadMultiply,
        56 => HostKey::AltLeft,
        57 => HostKey::Space,
        58 => HostKey::CapsLock,
        59 => HostKey::F1,
        60 => HostKey::F2,
        61 => HostKey::F3,
        62 => HostKey::F4,
        63 => HostKey::F5,
        64 => HostKey::F6,
        65 => HostKey::F7,
        66 => HostKey::F8,
        67 => HostKey::F9,
        68 => HostKey::F10,
        69 => HostKey::NumLock,
        70 => HostKey::ScrollLock,
        71 => HostKey::Numpad7,
        72 => HostKey::Numpad8,
        73 => HostKey::Numpad9,
        74 => HostKey::NumpadSubtract,
        75 => HostKey::Numpad4,
        76 => HostKey::Numpad5,
        77 => HostKey::Numpad6,
        78 => HostKey::NumpadAdd,
        79 => HostKey::Numpad1,
        80 => HostKey::Numpad2,
        81 => HostKey::Numpad3,
        82 => HostKey::Numpad0,
        83 => HostKey::NumpadDecimal,
        86 => HostKey::IntlBackslash,
        87 => HostKey::F11,
        88 => HostKey::F12,
        96 => HostKey::NumpadEnter,
        97 => HostKey::ControlRight,
        98 => HostKey::NumpadDivide,
        99 => HostKey::PrintScreen,
        100 => HostKey::AltRight,
        102 => HostKey::Home,
        103 => HostKey::ArrowUp,
        104 => HostKey::PageUp,
        105 => HostKey::ArrowLeft,
        106 => HostKey::ArrowRight,
        107 => HostKey::End,
        108 => HostKey::ArrowDown,
        109 => HostKey::PageDown,
        110 => HostKey::Insert,
        111 => HostKey::Delete,
        119 => HostKey::Pause,
        125 => HostKey::MetaLeft,
        126 => HostKey::MetaRight,
        183 => HostKey::F13,
        184 => HostKey::F14,
        185 => HostKey::F15,
        186 => HostKey::F16,
        187 => HostKey::F17,
        188 => HostKey::F18,
        189 => HostKey::F19,
        190 => HostKey::F20,
        _ => return None,
    };
    Some(key)
}

/// Layout of one surface framebuffer buffer (XRGB8888, tightly packed rows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferLayout {
    /// Buffer width in pixels.
    pub width: u32,
    /// Buffer height in pixels.
    pub height: u32,
    /// Bytes per row (`width * 4`).
    pub stride: u32,
    /// Bytes of one buffer (`stride * height`).
    pub len: usize,
}

/// Validates surface dimensions and computes the buffer layout, rejecting
/// zero, oversized or overflowing sizes.
#[must_use]
pub fn buffer_layout(width: u32, height: u32) -> Option<BufferLayout> {
    if width == 0 || height == 0 || width > MAX_SURFACE_WIDTH || height > MAX_SURFACE_HEIGHT {
        return None;
    }
    let stride = width.checked_mul(4)?;
    let len = usize::try_from(stride)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    if len > MAX_SURFACE_BYTES {
        return None;
    }
    let pool_len = len.checked_mul(2)?;
    i32::try_from(pool_len).ok()?;
    i32::try_from(stride).ok()?;
    i32::try_from(len).ok()?;
    Some(BufferLayout {
        width,
        height,
        stride,
        len,
    })
}

/// Clips a destination blit rectangle to the buffer bounds.
#[must_use]
pub fn dirty_rect(
    dst_x: u32,
    dst_y: u32,
    width: u32,
    height: u32,
    buffer_w: u32,
    buffer_h: u32,
) -> Option<Rect> {
    let x1 = u64::from(dst_x).saturating_add(u64::from(width));
    let y1 = u64::from(dst_y).saturating_add(u64::from(height));
    let x1 = x1.min(u64::from(buffer_w));
    let y1 = y1.min(u64::from(buffer_h));
    let x0 = u64::from(dst_x).min(x1);
    let y0 = u64::from(dst_y).min(y1);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let x = i32::try_from(x0).ok()?;
    let y = i32::try_from(y0).ok()?;
    let w = i32::try_from(x1 - x0).ok()?;
    let h = i32::try_from(y1 - y0).ok()?;
    Some(Rect::new(x, y, w, h))
}

/// Premultiplied ARGB cursor pixels ready for a `wl_shm` ARGB8888 buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorArgb {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Hotspot x inside the image.
    pub hotspot_x: u32,
    /// Hotspot y inside the image.
    pub hotspot_y: u32,
    /// Premultiplied bytes in `[B, G, R, A]` order, `width * height * 4` long.
    pub bytes: Vec<u8>,
}

/// Validates a guest cursor image and converts its straight RGBA pixels into
/// premultiplied ARGB8888 bytes for a Wayland cursor surface.
#[must_use]
pub fn cursor_argb(image: &CursorImage) -> Option<CursorArgb> {
    let width = u32::from(image.width);
    let height = u32::from(image.height);
    if width == 0 || height == 0 || width > MAX_CURSOR_DIM || height > MAX_CURSOR_DIM {
        return None;
    }
    let hotspot_x = u32::from(image.hotspot_x);
    let hotspot_y = u32::from(image.hotspot_y);
    if hotspot_x >= width || hotspot_y >= height {
        return None;
    }
    let expected = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)?;
    if image.pixels.len() != expected {
        return None;
    }
    let mut bytes = Vec::with_capacity(expected);
    let (pixels, _) = image.pixels.as_chunks::<4>();
    for pixel in pixels {
        let alpha = u32::from(pixel[3]);
        let red = premultiply(pixel[0], alpha);
        let green = premultiply(pixel[1], alpha);
        let blue = premultiply(pixel[2], alpha);
        bytes.extend_from_slice(&[blue, green, red, pixel[3]]);
    }
    Some(CursorArgb {
        width,
        height,
        hotspot_x,
        hotspot_y,
        bytes,
    })
}

fn premultiply(channel: u8, alpha: u32) -> u8 {
    let value = (u32::from(channel) * alpha + 127) / 255;
    u8::try_from(value).unwrap_or(u8::MAX)
}

const FALLBACK_ARROW: [&str; 16] = [
    "#...............",
    "##..............",
    "#W#.............",
    "#WW#............",
    "#WWW#...........",
    "#WWWW#..........",
    "#WWWWW#.........",
    "#WWWWWW#........",
    "#WWWWWWW#.......",
    "#WWWWWWWW#......",
    "#WWWWW#####.....",
    "#WW#WW#.........",
    "#W#.#WW#........",
    "##..#WW#........",
    "#....#WW#.......",
    ".....#WW#.......",
];

/// Builds the fallback arrow cursor used when the compositor has no cursor
/// shape protocol and the guest reset the cursor to the host default.
#[must_use]
pub fn fallback_arrow_cursor() -> CursorArgb {
    let width = 16_u32;
    let height = 16_u32;
    let capacity = usize::try_from(width.saturating_mul(height).saturating_mul(4)).unwrap_or(0);
    let mut bytes = Vec::with_capacity(capacity);
    for row in FALLBACK_ARROW {
        for ch in row.chars() {
            match ch {
                '#' => bytes.extend_from_slice(&[0, 0, 0, 255]),
                'W' => bytes.extend_from_slice(&[255, 255, 255, 255]),
                _ => bytes.extend_from_slice(&[0, 0, 0, 0]),
            }
        }
    }
    CursorArgb {
        width,
        height,
        hotspot_x: 0,
        hotspot_y: 0,
        bytes,
    }
}
