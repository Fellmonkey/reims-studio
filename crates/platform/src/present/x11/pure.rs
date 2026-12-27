//! Pure X11 helpers: keysym translation, cursor bitmaps, URI-list parsing and
//! XDND wire decoding.
//!
//! This module has no dependency on the X11 client library, so its unit tests
//! run on every host.

use std::path::PathBuf;

use reims_stream::input::{HostKey, PointerButton};
use reims_stream::rfb::CursorImage;
use reims_stream::types::{MAC_DESKTOP_SURFACE_ID, Rect, SurfaceId};

/// Alpha value at or above which a cursor pixel is part of the cursor mask.
pub const CURSOR_ALPHA_THRESHOLD: u8 = 128;
/// Largest cursor side accepted for the core X11 cursor representation.
pub const CURSOR_MAX_SIDE: u16 = 256;
/// Maximum number of paths accepted from one `text/uri-list` payload.
pub const MAX_URI_PATHS: usize = 64;
/// Maximum encoded byte length of a single URI-list line.
pub const MAX_URI_LINE_BYTES: usize = 4096;
/// Protocol version advertised in `XdndAware` and used by the drag source.
pub const XDND_VERSION: u8 = 5;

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

/// Maps an X11 keysym to the platform-neutral host key.
///
/// Both unshifted and shifted symbol keysyms map to the same physical key.
/// Returns `None` for keysyms the host-key model does not carry.
#[must_use]
pub fn keysym_to_host_key(keysym: u32) -> Option<HostKey> {
    if (0x61..=0x7A).contains(&keysym) {
        return index_letter(keysym - 0x61);
    }
    if (0x41..=0x5A).contains(&keysym) {
        return index_letter(keysym - 0x41);
    }
    if (0x30..=0x39).contains(&keysym) {
        return HOST_DIGITS
            .get(usize::try_from(keysym - 0x30).ok()?)
            .copied();
    }
    if (0xFFBE..=0xFFD1).contains(&keysym) {
        return HOST_FUNCTION_KEYS
            .get(usize::try_from(keysym - 0xFFBE).ok()?)
            .copied();
    }
    if (0xFFB0..=0xFFB9).contains(&keysym) {
        let digit = keysym - 0xFFB0;
        return numpad_digit(digit);
    }
    Some(match keysym {
        0x20 => HostKey::Space,
        0xFF08 => HostKey::Backspace,
        0xFF09 => HostKey::Tab,
        0xFF0D => HostKey::Enter,
        0xFF1B => HostKey::Escape,
        0xFF63 => HostKey::Insert,
        0xFFFF => HostKey::Delete,
        0xFF50 => HostKey::Home,
        0xFF57 => HostKey::End,
        0xFF55 => HostKey::PageUp,
        0xFF56 => HostKey::PageDown,
        0xFF51 => HostKey::ArrowLeft,
        0xFF52 => HostKey::ArrowUp,
        0xFF53 => HostKey::ArrowRight,
        0xFF54 => HostKey::ArrowDown,
        0xFFE1 => HostKey::ShiftLeft,
        0xFFE2 => HostKey::ShiftRight,
        0xFFE3 => HostKey::ControlLeft,
        0xFFE4 => HostKey::ControlRight,
        0xFFE5 => HostKey::CapsLock,
        0xFFE7 | 0xFFE8 | 0xFFEB | 0xFFEC | 0xFFED | 0xFFEE => {
            if matches!(keysym, 0xFFE8 | 0xFFEC | 0xFFEE) {
                HostKey::MetaRight
            } else {
                HostKey::MetaLeft
            }
        }
        0xFFE9 => HostKey::AltLeft,
        0xFFEA | 0xFE03 | 0xFF7E => HostKey::AltRight,
        0xFF13 => HostKey::Pause,
        0xFF14 => HostKey::ScrollLock,
        0xFF7F => HostKey::NumLock,
        0xFF61 | 0xFF15 => HostKey::PrintScreen,
        0xFFAA => HostKey::NumpadMultiply,
        0xFFAB => HostKey::NumpadAdd,
        0xFFAD => HostKey::NumpadSubtract,
        0xFFAE | 0xFF9F | 0xFFAC => HostKey::NumpadDecimal,
        0xFFAF => HostKey::NumpadDivide,
        0xFF8D => HostKey::NumpadEnter,
        0xFF95 => HostKey::Numpad7,
        0xFF96 => HostKey::Numpad4,
        0xFF97 => HostKey::Numpad8,
        0xFF98 => HostKey::Numpad6,
        0xFF99 => HostKey::Numpad2,
        0xFF9A => HostKey::Numpad9,
        0xFF9B => HostKey::Numpad3,
        0xFF9C => HostKey::Numpad1,
        0xFF9D => HostKey::Numpad5,
        0xFF9E => HostKey::Numpad0,
        0x2D => HostKey::Minus,
        0x3D => HostKey::Equal,
        0x5B => HostKey::BracketLeft,
        0x5D => HostKey::BracketRight,
        0x5C => HostKey::Backslash,
        0x3B => HostKey::Semicolon,
        0x27 => HostKey::Quote,
        0x60 => HostKey::Backquote,
        0x2C => HostKey::Comma,
        0x2E => HostKey::Period,
        0x2F => HostKey::Slash,
        0x3C => HostKey::Comma,
        0x3E => HostKey::Period,
        0x7C => HostKey::Backslash,
        0x3F => HostKey::Slash,
        0x21 => HostKey::Digit1,
        0x40 => HostKey::Digit2,
        0x23 => HostKey::Digit3,
        0x24 => HostKey::Digit4,
        0x25 => HostKey::Digit5,
        0x5E => HostKey::Digit6,
        0x26 => HostKey::Digit7,
        0x2A => HostKey::Digit8,
        0x28 => HostKey::Digit9,
        0x29 => HostKey::Digit0,
        0x5F => HostKey::Minus,
        0x2B => HostKey::Equal,
        0x7B => HostKey::BracketLeft,
        0x7D => HostKey::BracketRight,
        0x3A => HostKey::Semicolon,
        0x22 => HostKey::Quote,
        0x7E => HostKey::Backquote,
        _ => return None,
    })
}

fn index_letter(index: u32) -> Option<HostKey> {
    HOST_LETTERS.get(usize::try_from(index).ok()?).copied()
}

fn numpad_digit(digit: u32) -> Option<HostKey> {
    Some(match digit {
        0 => HostKey::Numpad0,
        1 => HostKey::Numpad1,
        2 => HostKey::Numpad2,
        3 => HostKey::Numpad3,
        4 => HostKey::Numpad4,
        5 => HostKey::Numpad5,
        6 => HostKey::Numpad6,
        7 => HostKey::Numpad7,
        8 => HostKey::Numpad8,
        9 => HostKey::Numpad9,
        _ => return None,
    })
}

/// Resolves the host key for a keycode and its selected keysym.
///
/// Keypad keysyms change with Num Lock and the ISO 102nd key shares its
/// keysyms with shifted punctuation on US layouts, so those physical keycodes
/// take precedence over the keysym table.
#[must_use]
pub fn host_key_for(keycode: u8, keysym: u32) -> Option<HostKey> {
    if keycode == 94 {
        return Some(HostKey::IntlBackslash);
    }
    keypad_host_key(keycode).or_else(|| keysym_to_host_key(keysym))
}

/// Maps a standard Linux X11 keypad keycode to its keypad host key.
///
/// The keypad keysyms change with Num Lock (digits versus navigation), but the
/// keycode stays in the keypad block, so this keeps keypad digits distinct from
/// the top-row digits.
#[must_use]
pub fn keypad_host_key(keycode: u8) -> Option<HostKey> {
    Some(match keycode {
        63 => HostKey::NumpadMultiply,
        79 => HostKey::Numpad7,
        80 => HostKey::Numpad8,
        81 => HostKey::Numpad9,
        82 => HostKey::NumpadSubtract,
        83 => HostKey::Numpad4,
        84 => HostKey::Numpad5,
        85 => HostKey::Numpad6,
        86 => HostKey::NumpadAdd,
        87 => HostKey::Numpad1,
        88 => HostKey::Numpad2,
        89 => HostKey::Numpad3,
        90 => HostKey::Numpad0,
        91 => HostKey::NumpadDecimal,
        104 => HostKey::NumpadEnter,
        106 => HostKey::NumpadDivide,
        _ => return None,
    })
}

/// Selects the keysym produced by `keycode` in the keyboard mapping table.
///
/// `keysyms` is the flat reply of `GetKeyboardMapping` (`count *
/// keysyms_per_keycode` entries starting at `min_keycode`). Shift selects the
/// shifted column, Mode_switch selects the third group when present, and Caps
/// Lock swaps the case of ASCII letters. Returns `0` when the keycode has no
/// mapping.
#[must_use]
pub fn keycode_keysym(
    keysyms: &[u32],
    keysyms_per_keycode: usize,
    min_keycode: u8,
    keycode: u8,
    shift: bool,
    caps: bool,
    mode_switch: bool,
) -> u32 {
    if keysyms_per_keycode == 0 || keycode < min_keycode {
        return 0;
    }
    let Some(offset) = usize::from(keycode - min_keycode).checked_mul(keysyms_per_keycode) else {
        return 0;
    };
    let Some(row) = keysyms.get(offset..offset.saturating_add(keysyms_per_keycode)) else {
        return 0;
    };
    let group = if mode_switch && row.len() >= 4 && row[2] != 0 {
        2
    } else {
        0
    };
    let shifted_column = group + usize::from(shift);
    let mut sym = row.get(shifted_column).copied().unwrap_or(0);
    if sym == 0 {
        sym = row.get(group).copied().unwrap_or(0);
    }
    if sym == 0 {
        sym = row.first().copied().unwrap_or(0);
    }
    if caps {
        if (0x61..=0x7A).contains(&sym) {
            sym -= 0x20;
        } else if (0x41..=0x5A).contains(&sym) {
            sym += 0x20;
        }
    }
    sym
}

/// Printable character produced by a keysym, when known.
///
/// Covers printable ASCII, Latin-1 (`0x20..=0x7E`, `0xA0..=0xFF`) and Unicode
/// keysyms (`0x0100_0000 + code point`). Control characters and special
/// keysyms (function keys, modifiers, keypad) yield `None`.
#[must_use]
pub fn keysym_text(keysym: u32) -> Option<char> {
    let ch = if (0x20..=0x7E).contains(&keysym) || (0xA0..=0xFF).contains(&keysym) {
        char::from_u32(keysym)?
    } else if keysym >= 0x0100_0000 {
        char::from_u32(keysym - 0x0100_0000)?
    } else {
        return None;
    };
    (!ch.is_control()).then_some(ch)
}

/// Pointer action produced by an X11 button event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerButtonAction {
    /// Primary, secondary or middle button transition.
    Button {
        /// Button that changed.
        button: PointerButton,
        /// `true` for press.
        down: bool,
    },
    /// Wheel notch.
    Wheel {
        /// Horizontal notches, positive right.
        dx: i32,
        /// Vertical notches, positive up.
        dy: i32,
    },
    /// Button the host model does not carry.
    Ignore,
}

/// Maps an X11 button number and press flag to a host pointer action.
///
/// Buttons 1/2/3 are left/middle/right; buttons 4/5 are wheel up/down and
/// buttons 6/7 are wheel left/right. Wheel actions only fire on press.
#[must_use]
pub fn pointer_button_action(button: u8, press: bool) -> PointerButtonAction {
    match button {
        1 => PointerButtonAction::Button {
            button: PointerButton::Left,
            down: press,
        },
        2 => PointerButtonAction::Button {
            button: PointerButton::Middle,
            down: press,
        },
        3 => PointerButtonAction::Button {
            button: PointerButton::Right,
            down: press,
        },
        4 if press => PointerButtonAction::Wheel { dx: 0, dy: 1 },
        5 if press => PointerButtonAction::Wheel { dx: 0, dy: -1 },
        6 if press => PointerButtonAction::Wheel { dx: -1, dy: 0 },
        7 if press => PointerButtonAction::Wheel { dx: 1, dy: 0 },
        _ => PointerButtonAction::Ignore,
    }
}

/// Core X11 cursor bitmaps and colors derived from a guest cursor image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct X11CursorBitmap {
    /// One-bit source bitmap, rows padded to whole bytes, MSB first.
    pub source: Vec<u8>,
    /// One-bit mask bitmap, rows padded to whole bytes, MSB first.
    pub mask: Vec<u8>,
    /// Cursor width in pixels.
    pub width: u16,
    /// Cursor height in pixels.
    pub height: u16,
    /// Clamped hotspot x.
    pub hotspot_x: u16,
    /// Clamped hotspot y.
    pub hotspot_y: u16,
    /// Foreground color (16-bit RGB channels).
    pub fore: (u16, u16, u16),
    /// Background color (16-bit RGB channels).
    pub back: (u16, u16, u16),
}

/// Converts a guest RGBA cursor image into core X11 source and mask bitmaps.
///
/// Pixels with alpha at or above [`CURSOR_ALPHA_THRESHOLD`] are opaque; within
/// them brighter pixels become foreground and darker pixels background, using
/// the average opaque color as foreground and black or white as background.
/// The hotspot is clamped into the image. Returns `None` for an invalid image
/// or one larger than [`CURSOR_MAX_SIDE`].
#[must_use]
pub fn x11_cursor_bitmap(image: &CursorImage) -> Option<X11CursorBitmap> {
    let width = image.width;
    let height = image.height;
    if width == 0 || height == 0 || width > CURSOR_MAX_SIDE || height > CURSOR_MAX_SIDE {
        return None;
    }
    let pixel_count = usize::from(width).checked_mul(usize::from(height))?;
    if image.pixels.len() != pixel_count.checked_mul(4)? {
        return None;
    }
    let row_bytes = usize::from(width).div_ceil(8);
    let mut source = vec![0_u8; row_bytes.checked_mul(usize::from(height))?];
    let mut mask = vec![0_u8; row_bytes.checked_mul(usize::from(height))?];
    let mut sum = (0_u64, 0_u64, 0_u64);
    let mut opaque = 0_u64;
    for y in 0..usize::from(height) {
        for x in 0..usize::from(width) {
            let base = (y * usize::from(width) + x) * 4;
            let pixel = &image.pixels[base..base + 4];
            if pixel[3] < CURSOR_ALPHA_THRESHOLD {
                continue;
            }
            sum.0 += u64::from(pixel[0]);
            sum.1 += u64::from(pixel[1]);
            sum.2 += u64::from(pixel[2]);
            opaque += 1;
            if let Some(byte) = mask.get_mut(y * row_bytes + x / 8) {
                *byte |= 0x80 >> (x % 8);
            }
            let luminance =
                299 * u64::from(pixel[0]) + 587 * u64::from(pixel[1]) + 114 * u64::from(pixel[2]);
            if luminance >= 128_000
                && let Some(byte) = source.get_mut(y * row_bytes + x / 8)
            {
                *byte |= 0x80 >> (x % 8);
            }
        }
    }
    let average = (
        sum.0
            .checked_div(opaque)
            .and_then(|value| u8::try_from(value).ok())
            .unwrap_or(255),
        sum.1
            .checked_div(opaque)
            .and_then(|value| u8::try_from(value).ok())
            .unwrap_or(255),
        sum.2
            .checked_div(opaque)
            .and_then(|value| u8::try_from(value).ok())
            .unwrap_or(255),
    );
    let average_luminance =
        299 * u32::from(average.0) + 587 * u32::from(average.1) + 114 * u32::from(average.2);
    let fore = (
        u16::from(average.0) * 257,
        u16::from(average.1) * 257,
        u16::from(average.2) * 257,
    );
    let back = if average_luminance >= 128_000 {
        (0, 0, 0)
    } else {
        (65_535, 65_535, 65_535)
    };
    Some(X11CursorBitmap {
        source,
        mask,
        width,
        height,
        hotspot_x: image.hotspot_x.min(width - 1),
        hotspot_y: image.hotspot_y.min(height - 1),
        fore,
        back,
    })
}

/// Server bitmap layout from the X11 connection setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct X11BitmapFormat {
    /// `true` when the leftmost pixel is the least significant bit of a unit.
    pub bit_order_lsb: bool,
    /// `true` when multi-byte bitmap units use little-endian byte order.
    pub image_byte_order_lsb: bool,
    /// Scanline unit in bits (8, 16 or 32).
    pub scanline_unit: u8,
    /// Scanline padding in bits (8, 16 or 32).
    pub scanline_pad: u8,
}

impl X11BitmapFormat {
    /// MSB-first, byte-aligned layout used by [`x11_cursor_bitmap`].
    #[cfg(test)]
    pub const PACKED_MSB: Self = Self {
        bit_order_lsb: false,
        image_byte_order_lsb: true,
        scanline_unit: 8,
        scanline_pad: 8,
    };
}

/// Re-packs MSB-first, 8-bit-aligned rows into the server's bitmap layout.
///
/// `rows_msb` holds `ceil(width / 8) * height` bytes with the leftmost pixel
/// in the most significant bit of each byte. Returns `None` for unsupported
/// unit/pad values, empty dimensions or a short input buffer.
#[must_use]
pub fn reformat_bitmap(
    rows_msb: &[u8],
    width: u16,
    height: u16,
    format: X11BitmapFormat,
) -> Option<Vec<u8>> {
    let unit = usize::from(format.scanline_unit);
    let pad = usize::from(format.scanline_pad);
    if width == 0 || height == 0 || !matches!(unit, 8 | 16 | 32) || !matches!(pad, 8 | 16 | 32) {
        return None;
    }
    if pad < unit || pad % unit != 0 {
        return None;
    }
    let width_usize = usize::from(width);
    let height_usize = usize::from(height);
    let source_stride = width_usize.div_ceil(8);
    if rows_msb.len() < source_stride.checked_mul(height_usize)? {
        return None;
    }
    let padded_bits = width_usize.div_ceil(pad).checked_mul(pad)?;
    let dest_stride = padded_bits / 8;
    let unit_bytes = unit / 8;
    let mut out = vec![0_u8; dest_stride.checked_mul(height_usize)?];
    for y in 0..height_usize {
        for x in 0..width_usize {
            let source = rows_msb[y * source_stride + x / 8];
            if source & (0x80 >> (x % 8)) == 0 {
                continue;
            }
            let unit_index = x / unit;
            let within = x % unit;
            let bit_in_unit = if format.bit_order_lsb {
                within
            } else {
                unit - 1 - within
            };
            let byte_in_value = bit_in_unit / 8;
            let wire_byte = if format.image_byte_order_lsb {
                byte_in_value
            } else {
                unit_bytes - 1 - byte_in_value
            };
            let offset = y * dest_stride + unit_index * unit_bytes + wire_byte;
            let slot = out.get_mut(offset)?;
            *slot |= 1_u8 << (bit_in_unit % 8);
        }
    }
    Some(out)
}

/// Nearest-neighbor scales a BGRX/BGRA pixel buffer.
///
/// Returns `None` for zero dimensions, a source slice shorter than the source
/// dimensions, or a destination larger than 256 MiB.
#[must_use]
pub fn scale_bgra_nearest(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Option<Vec<u8>> {
    let src_stride = usize::try_from(src_w).ok()?.checked_mul(4)?;
    let src_len = src_stride.checked_mul(usize::try_from(src_h).ok()?)?;
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 || src.len() < src_len {
        return None;
    }
    let dst_len = usize::try_from(dst_w)
        .ok()?
        .checked_mul(4)?
        .checked_mul(usize::try_from(dst_h).ok()?)?;
    if dst_len > 256 * 1024 * 1024 {
        return None;
    }
    let mut out = vec![0_u8; dst_len];
    let dst_stride = usize::try_from(dst_w).ok()?.checked_mul(4)?;
    for y in 0..usize::try_from(dst_h).ok()? {
        let sy = y.checked_mul(usize::try_from(src_h).ok()?)? / usize::try_from(dst_h).ok()?;
        for x in 0..usize::try_from(dst_w).ok()? {
            let sx = x.checked_mul(usize::try_from(src_w).ok()?)? / usize::try_from(dst_w).ok()?;
            let src_at = sy
                .checked_mul(src_stride)?
                .checked_add(sx.checked_mul(4)?)?;
            let dst_at = y.checked_mul(dst_stride)?.checked_add(x.checked_mul(4)?)?;
            out.get_mut(dst_at..dst_at + 4)?
                .copy_from_slice(src.get(src_at..src_at + 4)?);
        }
    }
    Some(out)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Percent-decodes one URI path into UTF-8.
///
/// Invalid escapes, NUL bytes, non-UTF-8 results and paths not starting with
/// `/` yield `None`.
#[must_use]
pub fn percent_decode_path(encoded: &str) -> Option<String> {
    let bytes = encoded.as_bytes();
    if bytes.len() > MAX_URI_LINE_BYTES {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = hex_value(*bytes.get(index + 1)?)?;
            let low = hex_value(*bytes.get(index + 2)?)?;
            let decoded = (high << 4) | low;
            if decoded == 0 {
                return None;
            }
            out.push(decoded);
            index += 3;
        } else {
            if bytes[index] == 0 {
                return None;
            }
            out.push(bytes[index]);
            index += 1;
        }
    }
    let text = String::from_utf8(out).ok()?;
    text.starts_with('/').then_some(text)
}

/// Parses a `text/uri-list` payload into local host paths.
///
/// Comment lines (`#`) and blank lines are skipped, only `file://` URIs with
/// an empty or `localhost` authority are accepted, percent escapes are decoded
/// and at most [`MAX_URI_PATHS`] paths are returned. Invalid lines are dropped.
#[must_use]
pub fn parse_uri_list(data: &[u8]) -> Vec<String> {
    let mut paths = Vec::new();
    for raw_line in data.split(|byte| matches!(byte, b'\r' | b'\n')) {
        if paths.len() >= MAX_URI_PATHS {
            break;
        }
        let line = match std::str::from_utf8(raw_line) {
            Ok(line) => line.trim(),
            Err(_) => continue,
        };
        if line.is_empty() || line.starts_with('#') || line.len() > MAX_URI_LINE_BYTES {
            continue;
        }
        let Some(rest) = line
            .get(..7)
            .filter(|scheme| scheme.eq_ignore_ascii_case("file://"))
            .and_then(|_| line.get(7..))
        else {
            continue;
        };
        let (authority, path) = match rest.find('/') {
            Some(slash) => (&rest[..slash], &rest[slash..]),
            None => continue,
        };
        if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
            continue;
        }
        if let Some(decoded) = percent_decode_path(path) {
            paths.push(decoded);
        }
    }
    paths
}

fn encode_uri_byte(byte: u8, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out.push('%');
    out.push(char::from(HEX[usize::from(byte >> 4)]));
    out.push(char::from(HEX[usize::from(byte & 0x0F)]));
}

fn encode_path(path: &str) -> Option<String> {
    if !path.starts_with('/') || path.len() > MAX_URI_LINE_BYTES {
        return None;
    }
    let mut line = String::from("file://");
    for byte in path.bytes() {
        let unreserved =
            byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~');
        if unreserved {
            line.push(char::from(byte));
        } else {
            encode_uri_byte(byte, &mut line);
        }
    }
    (line.len() <= MAX_URI_LINE_BYTES).then_some(line)
}

/// Encodes host paths into a `text/uri-list` payload.
///
/// Returns `None` when the list is empty, longer than [`MAX_URI_PATHS`], or
/// contains a path that is not absolute UTF-8.
#[must_use]
pub fn encode_uri_list(paths: &[PathBuf]) -> Option<Vec<u8>> {
    if paths.is_empty() || paths.len() > MAX_URI_PATHS {
        return None;
    }
    let mut out = String::new();
    for path in paths {
        let text = path.to_str()?;
        let line = encode_path(text)?;
        out.push_str(&line);
        out.push_str("\r\n");
    }
    Some(out.into_bytes())
}

/// Decodes XDND `XdndEnter` client-message words (the five `data.l` values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XdndEnterInfo {
    /// Source window id (`data[0]`).
    pub source: u32,
    /// Protocol version from the high byte of `data[1]`.
    pub version: u8,
    /// Whether the source has more types in `XdndTypeList`.
    pub more_types: bool,
    /// First three offered types.
    pub types: [u32; 3],
}

/// Parses the five `data.l` words of an `XdndEnter` message.
#[must_use]
pub fn parse_xdnd_enter(data: [u32; 5]) -> XdndEnterInfo {
    let version = u8::try_from(data[1] >> 24).unwrap_or(0);
    XdndEnterInfo {
        source: data[0],
        version,
        more_types: data[1] & 1 != 0,
        types: [data[2], data[3], data[4]],
    }
}

/// Returns whether one of the inline offered types equals `uri_list`.
#[must_use]
pub fn xdnd_enter_offers(info: &XdndEnterInfo, uri_list: u32) -> bool {
    info.types.contains(&uri_list)
}

/// Returns whether an `XdndTypeList` property value contains `uri_list`.
#[must_use]
pub fn xdnd_type_list_offers(types: &[u32], uri_list: u32) -> bool {
    types.contains(&uri_list)
}

/// Decoded XDND `XdndPosition` fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XdndPositionInfo {
    /// Source window id.
    pub source: u32,
    /// Pointer x in root coordinates.
    pub root_x: i16,
    /// Pointer y in root coordinates.
    pub root_y: i16,
    /// Request timestamp.
    pub time: u32,
    /// Requested action atom.
    pub action: u32,
}

/// Decodes a signed 16-bit coordinate pair packed as `(x << 16) | y`.
#[must_use]
pub fn unpack_xy(packed: u32) -> (i16, i16) {
    let high = (packed >> 16) & 0xFFFF;
    let low = packed & 0xFFFF;
    (signed_word(high), signed_word(low))
}

fn signed_word(value: u32) -> i16 {
    u16::try_from(value & 0xFFFF).unwrap_or(0).cast_signed()
}

/// Packs two signed 16-bit coordinates as `(x << 16) | y`.
#[must_use]
pub fn pack_xy(x: i16, y: i16) -> u32 {
    (u32::from(x.cast_unsigned()) << 16) | u32::from(y.cast_unsigned())
}

/// Parses the five `data.l` words of an `XdndPosition` message.
#[must_use]
pub fn parse_xdnd_position(data: [u32; 5]) -> XdndPositionInfo {
    let (root_x, root_y) = unpack_xy(data[2]);
    XdndPositionInfo {
        source: data[0],
        root_x,
        root_y,
        time: data[3],
        action: data[4],
    }
}

/// Parses the five `data.l` words of an `XdndDrop` message.
#[must_use]
pub fn parse_xdnd_drop(data: [u32; 5]) -> (u32, u32) {
    (data[0], data[2])
}

/// Decoded XDND `XdndStatus` fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XdndStatusInfo {
    /// Target window id that answered.
    pub target: u32,
    /// Whether the target accepts the drop.
    pub accept: bool,
    /// Whether the target wants positions inside its rectangle.
    pub want_position: bool,
    /// Rectangle origin/dimensions in root coordinates.
    pub rect: (i16, i16, i16, i16),
    /// Action accepted by the target.
    pub action: u32,
}

/// Parses the five `data.l` words of an `XdndStatus` message.
#[must_use]
pub fn parse_xdnd_status(data: [u32; 5]) -> XdndStatusInfo {
    let (x, y) = unpack_xy(data[2]);
    let (w, h) = unpack_xy(data[3]);
    XdndStatusInfo {
        target: data[0],
        accept: data[1] & 1 != 0,
        want_position: data[1] & 2 != 0,
        rect: (x, y, w, h),
        action: data[4],
    }
}

/// Decoded XDND `XdndFinished` fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XdndFinishedInfo {
    /// Target window id that finished.
    pub target: u32,
    /// Whether the target accepted and performed the action.
    pub accepted: bool,
    /// Action performed by the target.
    pub action: u32,
}

/// Parses the five `data.l` words of an `XdndFinished` message.
#[must_use]
pub fn parse_xdnd_finished(data: [u32; 5]) -> XdndFinishedInfo {
    XdndFinishedInfo {
        target: data[0],
        accepted: data[1] & 1 != 0,
        action: data[2],
    }
}

/// Decodes a 32-bit X property value buffer using native byte order.
#[must_use]
pub fn property_u32_values(bytes: &[u8], count: u32) -> Vec<u32> {
    let count = usize::try_from(count).unwrap_or(0).min(bytes.len() / 4);
    let (chunks, _) = bytes.as_chunks::<4>();
    chunks
        .iter()
        .take(count)
        .map(|chunk| u32::from_ne_bytes(*chunk))
        .collect()
}

/// Returns a finite host scale clamped to `0.25..=8.0` (`1.0` when invalid).
#[must_use]
pub fn sanitize_scale(host_scale: f32) -> f32 {
    if host_scale.is_finite() && host_scale > 0.0 {
        host_scale.clamp(0.25, 8.0)
    } else {
        1.0
    }
}

/// Converts logical pixels to physical pixels with rounding.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the scaled value is clamped to the i32 range before conversion"
)]
pub fn logical_to_physical(value: i32, scale: f32) -> i32 {
    let scaled = (f64::from(value) * f64::from(scale)).round();
    scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// Converts physical pixels to logical pixels with rounding.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the scaled value is clamped to the i32 range before conversion"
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

/// Converts a logical rectangle to physical pixels, converting edges
/// independently so the extents match the logical rectangle.
#[must_use]
pub fn logical_rect_to_physical(rect: Rect, scale: f32) -> Rect {
    let x0 = logical_to_physical(rect.x, scale);
    let y0 = logical_to_physical(rect.y, scale);
    let x1 = logical_to_physical(rect.right(), scale);
    let y1 = logical_to_physical(rect.bottom(), scale);
    Rect::from_corners(x0, y0, x1, y1)
}

/// Chooses the initial window title: `"Mac mode"` for the synthetic desktop
/// surface, the application name when known and the product name otherwise.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_helpers_convert_between_logical_and_physical() {
        assert_eq!(sanitize_scale(0.0), 1.0);
        assert_eq!(sanitize_scale(f32::NAN), 1.0);
        assert_eq!(sanitize_scale(1.5), 1.5);
        assert_eq!(logical_to_physical(100, 1.5), 150);
        assert_eq!(physical_to_logical(150, 1.5), 100);
        assert_eq!(
            logical_rect_to_physical(Rect::new(10, 20, 100, 50), 1.5),
            Rect::new(15, 30, 150, 75)
        );
        assert_eq!(initial_title(MAC_DESKTOP_SURFACE_ID, "Finder"), "Mac mode");
        assert_eq!(initial_title(42, "Safari"), "Safari");
        assert_eq!(initial_title(42, "  "), "Reims Studio");
    }

    fn cursor(width: u16, height: u16, hotspot: (u16, u16), pixels: Vec<u8>) -> CursorImage {
        CursorImage {
            width,
            height,
            hotspot_x: hotspot.0,
            hotspot_y: hotspot.1,
            pixels,
        }
    }

    #[test]
    fn keysyms_map_letters_digits_symbols_and_shifted_symbols() {
        assert_eq!(keysym_to_host_key(0x61), Some(HostKey::A));
        assert_eq!(keysym_to_host_key(0x7A), Some(HostKey::Z));
        assert_eq!(keysym_to_host_key(0x41), Some(HostKey::A));
        assert_eq!(keysym_to_host_key(0x30), Some(HostKey::Digit0));
        assert_eq!(keysym_to_host_key(0x39), Some(HostKey::Digit9));
        assert_eq!(keysym_to_host_key(0x21), Some(HostKey::Digit1));
        assert_eq!(keysym_to_host_key(0x3F), Some(HostKey::Slash));
        assert_eq!(keysym_to_host_key(0x3A), Some(HostKey::Semicolon));
        assert_eq!(keysym_to_host_key(0x7B), Some(HostKey::BracketLeft));
        assert_eq!(keysym_to_host_key(0x3C), Some(HostKey::Comma));
        assert_eq!(keysym_to_host_key(0x7C), Some(HostKey::Backslash));
        assert_eq!(host_key_for(94, 0x3C), Some(HostKey::IntlBackslash));
        assert_eq!(host_key_for(38, 0x61), Some(HostKey::A));
        assert_eq!(host_key_for(90, 0x30), Some(HostKey::Numpad0));
        assert_eq!(keysym_to_host_key(0x20), Some(HostKey::Space));
        assert_eq!(keysym_to_host_key(0x01), None);
    }

    #[test]
    fn keysyms_map_function_navigation_modifiers_and_keypad() {
        assert_eq!(keysym_to_host_key(0xFFBE), Some(HostKey::F1));
        assert_eq!(keysym_to_host_key(0xFFD1), Some(HostKey::F20));
        assert_eq!(keysym_to_host_key(0xFFD2), None);
        assert_eq!(keysym_to_host_key(0xFF51), Some(HostKey::ArrowLeft));
        assert_eq!(keysym_to_host_key(0xFF56), Some(HostKey::PageDown));
        assert_eq!(keysym_to_host_key(0xFF63), Some(HostKey::Insert));
        assert_eq!(keysym_to_host_key(0xFF08), Some(HostKey::Backspace));
        assert_eq!(keysym_to_host_key(0xFF0D), Some(HostKey::Enter));
        assert_eq!(keysym_to_host_key(0xFFE1), Some(HostKey::ShiftLeft));
        assert_eq!(keysym_to_host_key(0xFFE2), Some(HostKey::ShiftRight));
        assert_eq!(keysym_to_host_key(0xFFE3), Some(HostKey::ControlLeft));
        assert_eq!(keysym_to_host_key(0xFFE4), Some(HostKey::ControlRight));
        assert_eq!(keysym_to_host_key(0xFFE9), Some(HostKey::AltLeft));
        assert_eq!(keysym_to_host_key(0xFFEA), Some(HostKey::AltRight));
        assert_eq!(keysym_to_host_key(0xFE03), Some(HostKey::AltRight));
        assert_eq!(keysym_to_host_key(0xFFEB), Some(HostKey::MetaLeft));
        assert_eq!(keysym_to_host_key(0xFFEC), Some(HostKey::MetaRight));
        assert_eq!(keysym_to_host_key(0xFFB7), Some(HostKey::Numpad7));
        assert_eq!(keysym_to_host_key(0xFFAB), Some(HostKey::NumpadAdd));
        assert_eq!(keysym_to_host_key(0xFF8D), Some(HostKey::NumpadEnter));
        assert_eq!(keysym_to_host_key(0xFF9F), Some(HostKey::NumpadDecimal));
    }

    #[test]
    fn keypad_keycodes_override_top_row_digits() {
        assert_eq!(keypad_host_key(79), Some(HostKey::Numpad7));
        assert_eq!(keypad_host_key(90), Some(HostKey::Numpad0));
        assert_eq!(keypad_host_key(104), Some(HostKey::NumpadEnter));
        assert_eq!(keypad_host_key(38), None);
    }

    #[test]
    fn keycode_keysym_selects_shift_mode_switch_and_caps_columns() {
        // a A a A, then 1 ! onesuperior exclamdown
        let table = [0x61, 0x41, 0x61, 0x41, 0x31, 0x21, 0x31, 0x21];
        assert_eq!(keycode_keysym(&table, 4, 38, 38, false, false, false), 0x61);
        assert_eq!(keycode_keysym(&table, 4, 38, 38, true, false, false), 0x41);
        assert_eq!(keycode_keysym(&table, 4, 38, 38, false, true, false), 0x41);
        assert_eq!(keycode_keysym(&table, 4, 38, 38, true, true, false), 0x61);
        assert_eq!(keycode_keysym(&table, 4, 38, 38, false, false, true), 0x61);
        assert_eq!(keycode_keysym(&table, 4, 38, 39, true, false, false), 0x21);
        assert_eq!(keycode_keysym(&table, 4, 38, 39, false, true, false), 0x31);
        assert_eq!(keycode_keysym(&table, 4, 38, 40, false, false, false), 0);
        assert_eq!(keycode_keysym(&table, 4, 38, 37, false, false, false), 0);
    }

    #[test]
    fn keysym_text_accepts_printable_ascii_latin1_and_unicode_only() {
        assert_eq!(keysym_text(0x61), Some('a'));
        assert_eq!(keysym_text(0x21), Some('!'));
        assert_eq!(keysym_text(0x0D), None);
        assert_eq!(keysym_text(0xE9), Some('é'));
        assert_eq!(keysym_text(0x0100_0041), Some('A'));
        assert_eq!(keysym_text(0x0100_0009), None);
        assert_eq!(keysym_text(0xFFE1), None);
        assert_eq!(keysym_text(0xFF1B), None);
        assert_eq!(keysym_text(0xFFB1), None);
    }

    #[test]
    fn pointer_buttons_map_to_clicks_and_wheel_notches() {
        assert_eq!(
            pointer_button_action(1, true),
            PointerButtonAction::Button {
                button: PointerButton::Left,
                down: true
            }
        );
        assert_eq!(
            pointer_button_action(2, false),
            PointerButtonAction::Button {
                button: PointerButton::Middle,
                down: false
            }
        );
        assert_eq!(
            pointer_button_action(3, true),
            PointerButtonAction::Button {
                button: PointerButton::Right,
                down: true
            }
        );
        assert_eq!(
            pointer_button_action(4, true),
            PointerButtonAction::Wheel { dx: 0, dy: 1 }
        );
        assert_eq!(
            pointer_button_action(5, true),
            PointerButtonAction::Wheel { dx: 0, dy: -1 }
        );
        assert_eq!(
            pointer_button_action(6, true),
            PointerButtonAction::Wheel { dx: -1, dy: 0 }
        );
        assert_eq!(
            pointer_button_action(7, true),
            PointerButtonAction::Wheel { dx: 1, dy: 0 }
        );
        assert_eq!(pointer_button_action(4, false), PointerButtonAction::Ignore);
        assert_eq!(pointer_button_action(8, true), PointerButtonAction::Ignore);
    }

    #[test]
    fn cursor_bitmap_packs_msb_first_rows_and_clamps_hotspot() {
        let image = cursor(
            2,
            2,
            (9, 9),
            vec![
                255, 255, 255, 255, // opaque bright
                0, 0, 0, 255, // opaque dark
                10, 10, 10, 127, // transparent
                200, 200, 200, 128, // opaque bright at threshold
            ],
        );
        let bitmap = x11_cursor_bitmap(&image).expect("bitmap");
        assert_eq!((bitmap.width, bitmap.height), (2, 2));
        assert_eq!((bitmap.hotspot_x, bitmap.hotspot_y), (1, 1));
        // Row stride is one byte for a 2-pixel-wide cursor.
        assert_eq!(bitmap.mask, vec![0b1100_0000, 0b0100_0000]);
        assert_eq!(bitmap.source, vec![0b1000_0000, 0b0100_0000]);
        // Average of the three opaque pixels is (455 / 3) = 151 per channel.
        assert_eq!(bitmap.fore, (151 * 257, 151 * 257, 151 * 257));
        assert_eq!(bitmap.back, (0, 0, 0));
    }

    #[test]
    fn cursor_bitmap_pads_wide_rows_and_rejects_invalid_images() {
        let mut pixels = Vec::new();
        for _ in 0..9 {
            pixels.extend_from_slice(&[0, 0, 0, 255]);
        }
        let wide = cursor(9, 1, (0, 0), pixels);
        let bitmap = x11_cursor_bitmap(&wide).expect("bitmap");
        assert_eq!(bitmap.mask, vec![0xFF, 0x80]);
        assert_eq!(bitmap.source, vec![0x00, 0x00]);
        assert_eq!(bitmap.back, (65_535, 65_535, 65_535));
        assert!(x11_cursor_bitmap(&cursor(2, 2, (0, 0), vec![0; 15])).is_none());
        assert!(x11_cursor_bitmap(&cursor(0, 2, (0, 0), Vec::new())).is_none());
        assert!(x11_cursor_bitmap(&cursor(300, 1, (0, 0), vec![0; 300 * 4])).is_none());
    }

    #[test]
    fn bitmap_reformat_handles_server_bit_and_byte_orders() {
        // Two pixels: left set, right clear. Packed MSB rows are [0b1000_0000].
        let rows = [0b1000_0000_u8];
        let packed = reformat_bitmap(&rows, 2, 1, X11BitmapFormat::PACKED_MSB).expect("packed");
        assert_eq!(packed, vec![0b1000_0000]);
        // Typical server: 32-bit LSB-first units and bits, padded to 32 bits.
        let server = X11BitmapFormat {
            bit_order_lsb: true,
            image_byte_order_lsb: true,
            scanline_unit: 32,
            scanline_pad: 32,
        };
        let reformatted = reformat_bitmap(&rows, 2, 1, server).expect("server");
        assert_eq!(reformatted, vec![0b0000_0001, 0, 0, 0]);
        // Nine pixels span two 32-bit units and pad to eight bytes.
        let mut wide = vec![0_u8; 2];
        wide[0] = 0b1000_0000;
        wide[1] = 0b1000_0000;
        let out = reformat_bitmap(&wide, 9, 1, server).expect("wide");
        assert_eq!(out.len(), 4);
        assert_eq!(out[0], 1);
        assert_eq!(out[1], 1);
        // MSB bit order inside a 16-bit little-endian unit reverses bytes.
        let msb_unit = X11BitmapFormat {
            bit_order_lsb: false,
            image_byte_order_lsb: true,
            scanline_unit: 16,
            scanline_pad: 16,
        };
        let out = reformat_bitmap(&rows, 2, 1, msb_unit).expect("msb unit");
        assert_eq!(out, vec![0, 0b1000_0000]);
        assert!(reformat_bitmap(&rows, 0, 1, server).is_none());
        assert!(reformat_bitmap(&rows, 9, 1, server).is_none());
        assert!(
            reformat_bitmap(
                &wide,
                1,
                1,
                X11BitmapFormat {
                    scanline_unit: 24,
                    ..server
                }
            )
            .is_none()
        );
    }

    #[test]
    fn nearest_scale_doubles_and_validates() {
        let src = vec![1, 2, 3, 4, 5, 6, 7, 8];
        let scaled = scale_bgra_nearest(&src, 2, 1, 4, 2).expect("scaled");
        assert_eq!(scaled.len(), 32);
        assert_eq!(&scaled[0..4], &[1, 2, 3, 4]);
        assert_eq!(&scaled[4..8], &[1, 2, 3, 4]);
        assert_eq!(&scaled[8..12], &[5, 6, 7, 8]);
        assert_eq!(&scaled[16..20], &[1, 2, 3, 4]);
        assert!(scale_bgra_nearest(&src, 0, 1, 2, 2).is_none());
        assert!(scale_bgra_nearest(&src[..4], 2, 1, 2, 2).is_none());
    }

    #[test]
    fn uri_list_parses_local_files_comments_and_percent_escapes() {
        let payload = b"# comment\r\nfile:///tmp/a%20b.txt\r\nfile://localhost/tmp/caf%C3%A9\r\nfile://example.com/tmp/no\r\nfile:///tmp/bad%ZZ\r\nfile:///relative%2F..%2Fok\r\n\r\n";
        let paths = parse_uri_list(payload);
        assert_eq!(
            paths,
            vec![
                String::from("/tmp/a b.txt"),
                String::from("/tmp/café"),
                String::from("/relative/../ok"),
            ]
        );
    }

    #[test]
    fn uri_list_caps_paths_and_rejects_non_paths() {
        let mut payload = String::new();
        for index in 0..70 {
            payload.push_str(&format!("file:///tmp/file{index}\n"));
        }
        assert_eq!(parse_uri_list(payload.as_bytes()).len(), MAX_URI_PATHS);
        assert!(parse_uri_list(b"http://example.com/a\nfile:///tmp/x\0y\n").is_empty());
    }

    #[test]
    fn uri_encoding_round_trips_through_parser() {
        let line = encode_path("/tmp/hello world#1.txt").expect("line");
        assert_eq!(line, "file:///tmp/hello%20world%231.txt");
        assert_eq!(
            parse_uri_list(format!("{line}\r\n").as_bytes()),
            vec![String::from("/tmp/hello world#1.txt")]
        );
        assert!(encode_path("relative/path").is_none());
        let list = encode_uri_list(&[PathBuf::from("/a b"), PathBuf::from("/c")]).expect("list");
        assert_eq!(
            parse_uri_list(&list),
            vec![String::from("/a b"), String::from("/c")]
        );
        assert!(encode_uri_list(&[]).is_none());
    }

    #[test]
    fn xdnd_messages_decode_versions_types_positions_and_status() {
        let enter = parse_xdnd_enter([11, (u32::from(XDND_VERSION) << 24) | 1, 100, 101, 102]);
        assert_eq!(enter.source, 11);
        assert_eq!(enter.version, 5);
        assert!(enter.more_types);
        assert_eq!(enter.types, [100, 101, 102]);
        assert!(xdnd_enter_offers(&enter, 101));
        assert!(!xdnd_enter_offers(&enter, 103));
        assert!(xdnd_type_list_offers(&[7, 101], 101));

        let packed = pack_xy(-12, 34);
        let position = parse_xdnd_position([11, 0, packed, 0xABCD, 55]);
        assert_eq!(position.source, 11);
        assert_eq!((position.root_x, position.root_y), (-12, 34));
        assert_eq!(position.time, 0xABCD);
        assert_eq!(position.action, 55);
        assert_eq!(unpack_xy(pack_xy(32767, -32768)), (32767, -32768));

        assert_eq!(parse_xdnd_drop([11, 0, 77, 0, 0]), (11, 77));
        let status = parse_xdnd_status([22, 3, pack_xy(1, 2), pack_xy(30, 40), 55]);
        assert_eq!(status.target, 22);
        assert!(status.accept);
        assert!(status.want_position);
        assert_eq!(status.rect, (1, 2, 30, 40));
        assert_eq!(status.action, 55);
        let finished = parse_xdnd_finished([22, 1, 55, 0, 0]);
        assert_eq!(finished.target, 22);
        assert!(finished.accepted);
        assert_eq!(finished.action, 55);
    }

    #[test]
    fn property_words_decode_native_u32_values() {
        let mut bytes = Vec::new();
        for value in [1_u32, 2, 0xABCD] {
            bytes.extend_from_slice(&value.to_ne_bytes());
        }
        assert_eq!(property_u32_values(&bytes, 2), vec![1, 2]);
        assert_eq!(property_u32_values(&bytes, 9), vec![1, 2, 0xABCD]);
        assert_eq!(property_u32_values(&bytes[..2], 4), Vec::<u32>::new());
    }
}
