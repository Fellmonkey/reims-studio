//! Pure conversion of guest cursor images into host bitmap layouts.

use reims_stream::rfb::CursorImage;

/// Alpha value at or above which a cursor pixel is fully opaque in the mask.
pub const CURSOR_MASK_ALPHA: u8 = 128;

/// Validates a cursor image and returns its dimensions in pixels.
///
/// Returns `None` for an empty image, a pixel buffer whose length does not
/// match the dimensions, or a hotspot outside the image.
#[must_use]
pub fn cursor_dimensions(image: &CursorImage) -> Option<(u32, u32)> {
    let width = u32::from(image.width);
    let height = u32::from(image.height);
    if width == 0 || height == 0 {
        return None;
    }
    if u32::from(image.hotspot_x) >= width || u32::from(image.hotspot_y) >= height {
        return None;
    }
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if image.pixels.len() != expected {
        return None;
    }
    Some((width, height))
}

/// Converts straight RGBA cursor pixels into the BGRA byte order expected by
/// a 32-bit top-down device-independent bitmap.
///
/// Returns `None` when the cursor image is invalid.
#[must_use]
pub fn cursor_color_bgra(image: &CursorImage) -> Option<Vec<u8>> {
    cursor_dimensions(image)?;
    let mut out = Vec::with_capacity(image.pixels.len());
    let (pixels, _) = image.pixels.as_chunks::<4>();
    for pixel in pixels {
        out.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
    }
    Some(out)
}

/// Builds the 1-bit monochrome mask bitmap bytes for a cursor: one bit per
/// pixel, most-significant bit first, each row padded to a 16-bit boundary.
/// A bit is set when the pixel's alpha is at least [`CURSOR_MASK_ALPHA`].
///
/// Returns `None` when the image length does not match the dimensions.
#[must_use]
pub fn cursor_mask_bits(image: &CursorImage) -> Option<Vec<u8>> {
    let width = u32::from(image.width);
    let height = u32::from(image.height);
    if width == 0 || height == 0 {
        return None;
    }
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    if image.pixels.len() != pixel_count.checked_mul(4)? {
        return None;
    }
    let row_bytes = ((width as usize).div_ceil(16)).checked_mul(2)?;
    let mut out = vec![0_u8; row_bytes.checked_mul(height as usize)?];
    for y in 0..height as usize {
        for x in 0..width as usize {
            let alpha = image.pixels[(y * width as usize + x) * 4 + 3];
            if alpha >= CURSOR_MASK_ALPHA {
                out[y * row_bytes + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    Some(out)
}
