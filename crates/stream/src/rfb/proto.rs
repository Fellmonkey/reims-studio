//! Wire constants and pure encoders/decoders for the RFB client.

use super::{CursorImage, ENCODINGS, PIXEL_FORMAT_BGRX};

/// Client protocol version reply (also the accepted minimum server banner).
pub(super) const VERSION_REPLY: &[u8; 12] = b"RFB 003.008\n";

/// Hard cap for buffered security failure/reason strings.
pub(super) const HARD_MAX_SECURITY_REASON: u32 = 4096;
/// Hard cap for the server desktop name.
pub(super) const HARD_MAX_SERVER_NAME: usize = 4096;
/// Hard cap for rectangles per `FramebufferUpdate`.
pub(super) const HARD_MAX_RECTS_PER_UPDATE: u16 = 16384;
/// Hard cap for cursor width and height.
pub(super) const HARD_MAX_CURSOR_DIM: u16 = 512;
/// Hard cap for buffered `ServerCutText` payload.
pub(super) const HARD_MAX_CUT_TEXT_BYTES: usize = 65536;
/// Maximum entries in `SetColourMapEntries`.
pub(super) const MAX_COLOURMAP_ENTRIES: u16 = 256;
/// Maximum screens in an `ExtendedDesktopSize` payload.
pub(super) const MAX_EXT_SCREENS: u8 = 8;
/// Size of the `ExtendedDesktopSize` screen payload after the screen count
/// byte: three padding bytes plus up to eight 16-byte screen records.
pub(super) const MAX_EXT_PAYLOAD: usize = 3 + 8 * 16;

/// Returns `true` when the banner is `RFB 003.xxx\n` with `xxx >= 8`.
pub(super) fn validate_banner(banner: &[u8; 12]) -> bool {
    if &banner[0..4] != b"RFB "
        || &banner[4..7] != b"003"
        || banner[7] != b'.'
        || banner[11] != b'\n'
    {
        return false;
    }
    let digits = [banner[8], banner[9], banner[10]];
    if !digits.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let minor = u32::from(digits[0] - b'0') * 100
        + u32::from(digits[1] - b'0') * 10
        + u32::from(digits[2] - b'0');
    minor >= 8
}

/// Encodes the 20-byte `SetPixelFormat` message (type 0).
pub(super) fn set_pixel_format() -> [u8; 20] {
    let mut out = [0u8; 20];
    out[4..].copy_from_slice(&PIXEL_FORMAT_BGRX);
    out
}

/// Encodes the 24-byte `SetEncodings` message (type 2).
pub(super) fn set_encodings() -> [u8; 24] {
    let mut out = [0u8; 24];
    out[0] = 2;
    out[3] = 5;
    for (slot, encoding) in out[4..].as_chunks_mut::<4>().0.iter_mut().zip(ENCODINGS) {
        slot.copy_from_slice(&encoding.to_be_bytes());
    }
    out
}

/// Decodes a RichCursor payload (`BGRX` pixels followed by a 1-bit mask) to
/// straight RGBA8888.
pub(super) fn decode_rich_cursor(
    width: u16,
    height: u16,
    hotspot_x: u16,
    hotspot_y: u16,
    data: &[u8],
) -> CursorImage {
    let pixel_bytes = usize::from(width) * usize::from(height) * 4;
    let mask_stride = usize::from(width.div_ceil(8));
    let width_usize = usize::from(width);
    let (pixels, mask) = data.split_at(data.len().min(pixel_bytes));
    let mut out = Vec::with_capacity(pixel_bytes);
    for (index, bgrx) in pixels.as_chunks::<4>().0.iter().enumerate() {
        let x = index % width_usize;
        let y = index / width_usize;
        let mask_byte = mask.get(y * mask_stride + x / 8).copied().unwrap_or(0);
        let opaque = mask_byte & (0x80_u8 >> (x % 8)) != 0;
        let alpha = if opaque { 255 } else { 0 };
        out.extend_from_slice(&[bgrx[2], bgrx[1], bgrx[0], alpha]);
    }
    CursorImage {
        width,
        height,
        hotspot_x,
        hotspot_y,
        pixels: out,
    }
}

/// Decodes an AlphaCursor payload (`B, G, R, A` bytes) to straight RGBA8888.
pub(super) fn decode_alpha_cursor(
    width: u16,
    height: u16,
    hotspot_x: u16,
    hotspot_y: u16,
    data: &[u8],
) -> CursorImage {
    let mut out = Vec::with_capacity(data.len());
    for bgra in data.as_chunks::<4>().0.iter() {
        out.extend_from_slice(&[bgra[2], bgra[1], bgra[0], bgra[3]]);
    }
    CursorImage {
        width,
        height,
        hotspot_x,
        hotspot_y,
        pixels: out,
    }
}
