//! Pure host mappings used by the presentation backends: virtual keys to
//! host keys, logical-to-physical window geometry, drag rect clipping and
//! window identity strings.

use std::path::Path;

use reims_stream::input::HostKey;
use reims_stream::types::{MAC_DESKTOP_SURFACE_ID, Rect, SurfaceId};

/// Windows `WHEEL_DELTA` in wheel-delta units.
pub const WHEEL_DELTA: i32 = 120;

const HOST_LETTERS: [HostKey; 26] = [
    HostKey::A,
    HostKey::B,
    HostKey::C,
    HostKey::D,
    HostKey::E,
    HostKey::F,
    HostKey::G,
    HostKey::H,
    HostKey::I,
    HostKey::J,
    HostKey::K,
    HostKey::L,
    HostKey::M,
    HostKey::N,
    HostKey::O,
    HostKey::P,
    HostKey::Q,
    HostKey::R,
    HostKey::S,
    HostKey::T,
    HostKey::U,
    HostKey::V,
    HostKey::W,
    HostKey::X,
    HostKey::Y,
    HostKey::Z,
];

const HOST_DIGITS: [HostKey; 10] = [
    HostKey::Digit0,
    HostKey::Digit1,
    HostKey::Digit2,
    HostKey::Digit3,
    HostKey::Digit4,
    HostKey::Digit5,
    HostKey::Digit6,
    HostKey::Digit7,
    HostKey::Digit8,
    HostKey::Digit9,
];

const HOST_FUNCTION_KEYS: [HostKey; 20] = [
    HostKey::F1,
    HostKey::F2,
    HostKey::F3,
    HostKey::F4,
    HostKey::F5,
    HostKey::F6,
    HostKey::F7,
    HostKey::F8,
    HostKey::F9,
    HostKey::F10,
    HostKey::F11,
    HostKey::F12,
    HostKey::F13,
    HostKey::F14,
    HostKey::F15,
    HostKey::F16,
    HostKey::F17,
    HostKey::F18,
    HostKey::F19,
    HostKey::F20,
];

const HOST_NUMPAD_DIGITS: [HostKey; 10] = [
    HostKey::Numpad0,
    HostKey::Numpad1,
    HostKey::Numpad2,
    HostKey::Numpad3,
    HostKey::Numpad4,
    HostKey::Numpad5,
    HostKey::Numpad6,
    HostKey::Numpad7,
    HostKey::Numpad8,
    HostKey::Numpad9,
];

/// Maps a Windows virtual-key code and its extended-key flag to a host key.
///
/// `shift_side` is the left/right shift virtual key resolved from the scan
/// code (only consulted for `VK_SHIFT`). Returns `None` for keys the host-key
/// model does not carry.
#[must_use]
pub fn host_key_from_vk(vk: u16, extended: bool, shift_side: Option<u16>) -> Option<HostKey> {
    if (0x41..=0x5A).contains(&vk) {
        return HOST_LETTERS.get(usize::from(vk - 0x41)).copied();
    }
    if (0x30..=0x39).contains(&vk) {
        return HOST_DIGITS.get(usize::from(vk - 0x30)).copied();
    }
    if (0x70..=0x83).contains(&vk) {
        return HOST_FUNCTION_KEYS.get(usize::from(vk - 0x70)).copied();
    }
    if (0x60..=0x69).contains(&vk) {
        return HOST_NUMPAD_DIGITS.get(usize::from(vk - 0x60)).copied();
    }
    let key = match vk {
        0x08 => HostKey::Backspace,
        0x09 => HostKey::Tab,
        0x0C => HostKey::Numpad5,
        0x0D if extended => HostKey::NumpadEnter,
        0x0D => HostKey::Enter,
        0x10 => match shift_side {
            Some(0xA1) => HostKey::ShiftRight,
            _ => HostKey::ShiftLeft,
        },
        0x11 if extended => HostKey::ControlRight,
        0x11 => HostKey::ControlLeft,
        0x12 if extended => HostKey::AltRight,
        0x12 => HostKey::AltLeft,
        0x13 => HostKey::Pause,
        0x14 => HostKey::CapsLock,
        0x1B => HostKey::Escape,
        0x20 => HostKey::Space,
        // Navigation codes without the extended flag are the keypad keys
        // with Num Lock off.
        0x21 if extended => HostKey::PageUp,
        0x21 => HostKey::Numpad9,
        0x22 if extended => HostKey::PageDown,
        0x22 => HostKey::Numpad3,
        0x23 if extended => HostKey::End,
        0x23 => HostKey::Numpad1,
        0x24 if extended => HostKey::Home,
        0x24 => HostKey::Numpad7,
        0x25 if extended => HostKey::ArrowLeft,
        0x25 => HostKey::Numpad4,
        0x26 if extended => HostKey::ArrowUp,
        0x26 => HostKey::Numpad8,
        0x27 if extended => HostKey::ArrowRight,
        0x27 => HostKey::Numpad6,
        0x28 if extended => HostKey::ArrowDown,
        0x28 => HostKey::Numpad2,
        0x2D if extended => HostKey::Insert,
        0x2D => HostKey::Numpad0,
        0x2E if extended => HostKey::Delete,
        0x2E => HostKey::NumpadDecimal,
        0x5B => HostKey::MetaLeft,
        0x5C => HostKey::MetaRight,
        0x6A => HostKey::NumpadMultiply,
        0x6B => HostKey::NumpadAdd,
        0x6D => HostKey::NumpadSubtract,
        0x6E => HostKey::NumpadDecimal,
        0x6F => HostKey::NumpadDivide,
        0x90 => HostKey::NumLock,
        0x91 => HostKey::ScrollLock,
        0xA0 => HostKey::ShiftLeft,
        0xA1 => HostKey::ShiftRight,
        0xA2 => HostKey::ControlLeft,
        0xA3 => HostKey::ControlRight,
        0xA4 => HostKey::AltLeft,
        0xA5 => HostKey::AltRight,
        0xBA => HostKey::Semicolon,
        0xBB => HostKey::Equal,
        0xBC => HostKey::Comma,
        0xBD => HostKey::Minus,
        0xBE => HostKey::Period,
        0xBF => HostKey::Slash,
        0xC0 => HostKey::Backquote,
        0xDB => HostKey::BracketLeft,
        0xDC => HostKey::Backslash,
        0xDD => HostKey::BracketRight,
        0xDE => HostKey::Quote,
        0xE2 => HostKey::IntlBackslash,
        0x2C => HostKey::PrintScreen,
        _ => return None,
    };
    Some(key)
}

/// Builds the per-window AppUserModelID for `bundle`.
#[must_use]
pub fn app_user_model_id(bundle: &str) -> String {
    format!("ReimsStudio.App.{bundle}")
}

/// Builds the relaunch command that reopens `bundle` through `exe`.
#[must_use]
pub fn relaunch_command(exe: &Path, bundle: &str) -> String {
    format!("\"{}\" --launch-app {bundle}", exe.display())
}

/// Chooses the initial host window title for a placement: `"Mac mode"` for
/// the synthetic desktop surface, the application name when known, and the
/// product name otherwise.
#[must_use]
pub fn initial_title(surface: SurfaceId, app: &str) -> String {
    if surface == MAC_DESKTOP_SURFACE_ID {
        return String::from("Mac mode");
    }
    let trimmed = app.trim();
    if trimmed.is_empty() {
        String::from("Reims Studio")
    } else {
        trimmed.to_owned()
    }
}

/// Returns a finite host scale clamped to a sane range (`1.0` when invalid).
#[must_use]
pub fn sanitize_scale(host_scale: f32) -> f32 {
    if host_scale.is_finite() && host_scale > 0.0 {
        host_scale.clamp(0.25, 8.0)
    } else {
        1.0
    }
}

/// Rounding scale conversion from logical pixels to physical pixels.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the value is clamped to the i32 range before the conversion"
)]
pub fn logical_to_physical(value: i32, scale: f32) -> i32 {
    let scaled = (f64::from(value) * f64::from(scale)).round();
    scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// Rounding scale conversion from physical pixels back to logical pixels.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the value is clamped to the i32 range before the conversion"
)]
pub fn physical_to_logical(value: i32, scale: f32) -> i32 {
    let scale = f64::from(if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    });
    let scaled = (f64::from(value) / scale).round();
    scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// Converts a logical rectangle to physical pixels using `scale`.
///
/// Edges are converted independently so the width and height always match
/// the physical extents of the logical rectangle.
#[must_use]
pub fn logical_rect_to_physical(rect: Rect, scale: f32) -> Rect {
    let x0 = logical_to_physical(rect.x, scale);
    let y0 = logical_to_physical(rect.y, scale);
    let x1 = logical_to_physical(rect.right(), scale);
    let y1 = logical_to_physical(rect.bottom(), scale);
    Rect::from_corners(x0, y0, x1, y1)
}

/// DPI value matching a host scale (`96` at `1.0`).
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the sanitized scale is clamped to 0.25..=8.0, so the rounded product fits 48..=768"
)]
pub fn dpi_for_scale(scale: f32) -> u32 {
    let dpi = (f64::from(sanitize_scale(scale)) * 96.0).round();
    dpi.clamp(48.0, 768.0) as u32
}

/// Maps a damage rectangle in DIB pixels to a client rectangle in physical
/// pixels, rounding outward so no scaled pixel edge is skipped, and clamps it
/// to the client area.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "client coordinates are small positive numbers clamped to u32 before this helper"
)]
pub fn dib_rect_to_client(
    rect: Rect,
    dib_w: u32,
    dib_h: u32,
    client_w: u32,
    client_h: u32,
) -> Option<Rect> {
    if rect.is_empty() || dib_w == 0 || dib_h == 0 || client_w == 0 || client_h == 0 {
        return None;
    }
    let sx = f64::from(client_w) / f64::from(dib_w);
    let sy = f64::from(client_h) / f64::from(dib_h);
    let x0 = (f64::from(rect.x) * sx).floor();
    let y0 = (f64::from(rect.y) * sy).floor();
    let x1 = (f64::from(rect.right()) * sx).ceil();
    let y1 = (f64::from(rect.bottom()) * sy).ceil();
    let x0 = x0.clamp(0.0, f64::from(client_w));
    let y0 = y0.clamp(0.0, f64::from(client_h));
    let x1 = x1.clamp(0.0, f64::from(client_w));
    let y1 = y1.clamp(0.0, f64::from(client_h));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let x = x0 as i32;
    let y = y0 as i32;
    let w = (x1 as i32) - x;
    let h = (y1 as i32) - y;
    (w > 0 && h > 0).then(|| Rect::new(x, y, w, h))
}

/// Splits the low and high signed 16-bit words of a Win32 mouse-message
/// `lParam`.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "the masks select 16 bits; reinterpreting them as signed 16-bit coordinates is intentional"
)]
pub fn split_lparam(lparam: isize) -> (i32, i32) {
    let low = (lparam & 0xFFFF) as u16 as i16;
    let high = ((lparam >> 16) & 0xFFFF) as u16 as i16;
    (i32::from(low), i32::from(high))
}

/// Accumulates a wheel delta and returns whole notches, keeping the
/// sub-notch remainder for the next event.
#[must_use]
pub fn wheel_notches(delta: i32, remainder: &mut i32) -> i32 {
    let total = remainder.saturating_add(delta);
    let notches = total / WHEEL_DELTA;
    *remainder = total % WHEEL_DELTA;
    notches
}

/// Extracts the signed high 16-bit word of a message word parameter.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "the masks select 16 bits and the signed reinterpretation of a 16-bit word is intentional"
)]
pub fn high_word_i16(value: usize) -> i32 {
    let bits = ((value >> 16) & 0xFFFF) as u16;
    i32::from(bits as i16)
}

/// Extracts the unsigned low 16-bit word of a message parameter.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the mask selects the low 16 bits, which always fit u16"
)]
pub fn low_word(value: usize) -> u32 {
    u32::from((value & 0xFFFF) as u16)
}

/// Maps a client pixel to guest window-local points using the visible guest
/// rectangle (the ratio of guest points to the framebuffer/client extent).
#[must_use]
pub fn client_to_guest_local(
    client_x: f64,
    client_y: f64,
    client_size: (u32, u32),
    visible: Rect,
) -> (f64, f64) {
    let (w, h) = client_size;
    let local_x = if w == 0 {
        0.0
    } else {
        client_x * f64::from(visible.w) / f64::from(w)
    };
    let local_y = if h == 0 {
        0.0
    } else {
        client_y * f64::from(visible.h) / f64::from(h)
    };
    (local_x, local_y)
}
