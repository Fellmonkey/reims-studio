//! Rounded-corner coverage masks.
//!
//! Supports plain circular corners and a continuous (squircle-style) corner
//! curve modelled as three cubic Bezier segments, with 4x subpixel coverage
//! integration along the boundary.

use super::{CornerClip, CornerStyle};

/// Normalized extent of the continuous corner curve (`R = 1.0`), reaching from
/// `(1.52866483, 0)` to `(0, 1.52866483)`.
const CONTINUOUS_EXTENT: f64 = 1.528_664_83;

/// Cubic Bezier segments `(x0, y0, x1, y1, x2, y2, x3, y3)` of the continuous
/// corner curve, ordered from the horizontal tangent to the vertical tangent.
const CONTINUOUS_SEGMENTS: [[f64; 8]; 3] = [
    [
        1.528_664_83,
        0.0,
        1.088_493_23,
        0.0,
        0.868_406_89,
        0.0,
        0.631_493_99,
        0.074_911,
    ],
    [
        0.631_493_99,
        0.074_911,
        0.372_823_92,
        0.169_060_13,
        0.169_060_13,
        0.372_823_92,
        0.074_911,
        0.631_493_99,
    ],
    [
        0.074_911,
        0.631_493_99,
        0.0,
        0.868_406_89,
        0.0,
        1.088_493_23,
        0.0,
        1.528_664_83,
    ],
];

fn eval_cubic(a: f64, b: f64, c: f64, d: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
}

/// Returns the normalized horizontal boundary `x` of the continuous corner
/// curve at normalized vertical coordinate `y_norm`.
fn continuous_corner_x(y_norm: f64) -> f64 {
    if y_norm <= 0.0 {
        return CONTINUOUS_EXTENT;
    }
    if y_norm >= CONTINUOUS_EXTENT {
        return 0.0;
    }
    for seg in &CONTINUOUS_SEGMENTS {
        let (x0, y0, x1, y1, x2, y2, x3, y3) = (
            seg[0], seg[1], seg[2], seg[3], seg[4], seg[5], seg[6], seg[7],
        );
        if y_norm >= y0 && y_norm <= y3 {
            let mut lo = 0.0;
            let mut hi = 1.0;
            for _ in 0..18 {
                let mid = 0.5 * (lo + hi);
                if eval_cubic(y0, y1, y2, y3, mid) < y_norm {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            return eval_cubic(x0, x1, x2, x3, 0.5 * (lo + hi));
        }
    }
    0.0
}

/// Boundary coordinate (in pixels from the corner) at `u` pixels along the
/// adjacent side of the corner, for the given clamped `radius`.
fn boundary_at(u: f64, radius: f64, style: CornerStyle) -> f64 {
    if radius <= 0.0 {
        return 0.0;
    }
    match style {
        CornerStyle::Continuous => radius * continuous_corner_x(u / radius),
        CornerStyle::Circular => {
            let v = (radius - u).clamp(0.0, radius);
            radius - (radius * radius - v * v).max(0.0).sqrt()
        }
    }
}

/// Clamps the requested radius to what fits the given dimensions.
fn clamped_radius(width: u32, height: u32, radius_px: u16, style: CornerStyle) -> f64 {
    let min_side = f64::from(width.min(height));
    let half = min_side / 2.0;
    let radius = f64::from(radius_px);
    match style {
        CornerStyle::Continuous => radius.clamp(0.0, half / CONTINUOUS_EXTENT),
        CornerStyle::Circular => radius.clamp(0.0, half),
    }
}

fn corner_byte(coverage: f64) -> u8 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "coverage is clamped to 0.0..=1.0 and scaled into the u8 range"
    )]
    {
        (coverage.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
    }
}

/// Computes an 8-bit coverage mask (`width * height` bytes, row-major) for a
/// surface with rounded corners.
///
/// `255` means fully inside the window, `0` fully outside, intermediate values
/// are anti-aliased edge coverage. All four corners use `clip.style`:
/// [`CornerStyle::Continuous`] is the continuous (squircle-style) corner curve,
/// [`CornerStyle::Circular`] is a plain quarter circle. Radius is clamped to
/// the dimension limits; a radius below one pixel leaves the mask fully opaque.
/// Returns an empty vector for zero dimensions or on size overflow.
#[must_use]
pub fn corner_mask(width: u32, height: u32, clip: CornerClip) -> Vec<u8> {
    let Some(total) = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
    else {
        return Vec::new();
    };
    let mut mask = vec![255_u8; total];
    if width == 0 || height == 0 || clip.radius_px == 0 {
        return mask;
    }
    let radius = clamped_radius(width, height, clip.radius_px, clip.style);
    if radius < 1.0 {
        return mask;
    }
    let half = width.min(height) / 2;
    let raw_extent = match clip.style {
        CornerStyle::Continuous => radius * CONTINUOUS_EXTENT,
        CornerStyle::Circular => radius,
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "value is non-negative and clamped to the u32 range before conversion"
    )]
    let extent_u32 = (raw_extent.ceil().clamp(0.0, f64::from(u32::MAX)) as u32).min(half);
    let extent = usize::try_from(extent_u32).unwrap_or(0);
    if extent == 0 {
        return mask;
    }
    let mut bound = Vec::with_capacity(extent * 4);
    for index in 0..extent * 4 {
        let index_f = match u32::try_from(index) {
            Ok(value) => f64::from(value),
            Err(_) => 0.0,
        };
        let sub = (index_f + 0.5) / 4.0;
        bound.push(boundary_at(sub, radius, clip.style));
    }
    let Ok(width_usize) = usize::try_from(width) else {
        return mask;
    };
    let Ok(height_usize) = usize::try_from(height) else {
        return mask;
    };
    for y in 0..extent {
        for x in 0..extent {
            let (index, other) = if y <= x { (x, y) } else { (y, x) };
            let base = index * 4;
            let other_f = match u32::try_from(other) {
                Ok(value) => f64::from(value),
                Err(_) => 0.0,
            };
            let mut sum = 0.0;
            for k in 0..4 {
                let b = bound.get(base + k).copied().unwrap_or(0.0);
                sum += (other_f + 1.0 - b).clamp(0.0, 1.0);
            }
            let value = corner_byte(sum * 0.25);
            if value == 255 {
                continue;
            }
            let xs = [x, width_usize.saturating_sub(1 + x)];
            let ys = [y, height_usize.saturating_sub(1 + y)];
            for &py in &ys {
                for &px in &xs {
                    if let Some(slot) = mask.get_mut(py * width_usize + px) {
                        *slot = value;
                    }
                }
            }
        }
    }
    mask
}

/// Applies a rounded-corner mask to a tightly packed BGRX pixel buffer
/// (`pixels.len() >= width * height * 4`, stride `width * 4`).
///
/// Fully covered pixels are unchanged; partially covered pixels have all four
/// channels scaled by their coverage (premultiplied); pixels outside the
/// rounded corner become zero. Does nothing when the buffer is too small or the
/// dimensions are degenerate.
pub fn apply_corner_mask(pixels: &mut [u8], width: u32, height: u32, clip: CornerClip) {
    let Some(pixel_count) = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
    else {
        return;
    };
    let Some(byte_len) = pixel_count.checked_mul(4) else {
        return;
    };
    if byte_len > pixels.len() || pixel_count == 0 {
        return;
    }
    let mask = corner_mask(width, height, clip);
    if mask.len() != pixel_count {
        return;
    }
    for (index, &coverage) in mask.iter().enumerate() {
        if coverage == 255 {
            continue;
        }
        let base = index * 4;
        let Some(pixel) = pixels.get_mut(base..base + 4) else {
            continue;
        };
        if coverage == 0 {
            pixel.fill(0);
            continue;
        }
        for byte in pixel.iter_mut() {
            *byte = scale_byte(*byte, coverage);
        }
    }
}

fn scale_byte(value: u8, coverage: u8) -> u8 {
    let scaled = (u16::from(value) * u16::from(coverage) + 127) / 255;
    #[expect(clippy::cast_possible_truncation, reason = "value is at most 255")]
    {
        scaled as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_radius_is_fully_opaque() {
        let clip = CornerClip {
            radius_px: 0,
            style: CornerStyle::Continuous,
        };
        let mask = corner_mask(8, 6, clip);
        assert_eq!(mask.len(), 48);
        assert!(mask.iter().all(|&v| v == 255));
    }

    #[test]
    fn corners_are_transparent_and_center_opaque() {
        for style in [CornerStyle::Circular, CornerStyle::Continuous] {
            let clip = CornerClip {
                radius_px: 8,
                style,
            };
            let mask = corner_mask(40, 40, clip);
            assert_eq!(mask[0], 0);
            assert_eq!(mask[39], 0);
            assert_eq!(mask[39 * 40], 0);
            assert_eq!(mask[39 * 40 + 39], 0);
            assert_eq!(mask[20 * 40 + 20], 255);
            for y in 0..40 {
                for x in 0..40 {
                    assert_eq!(mask[y * 40 + x], mask[y * 40 + (39 - x)]);
                    assert_eq!(mask[y * 40 + x], mask[(39 - y) * 40 + x]);
                }
            }
        }
    }

    #[test]
    fn continuous_and_circular_differ() {
        let circular = corner_mask(
            32,
            32,
            CornerClip {
                radius_px: 10,
                style: CornerStyle::Circular,
            },
        );
        let continuous = corner_mask(
            32,
            32,
            CornerClip {
                radius_px: 10,
                style: CornerStyle::Continuous,
            },
        );
        assert_ne!(circular, continuous);
    }

    #[test]
    fn apply_mask_scales_and_zeroes() {
        let clip = CornerClip {
            radius_px: 8,
            style: CornerStyle::Circular,
        };
        let mut pixels = vec![200_u8; 16 * 16 * 4];
        apply_corner_mask(&mut pixels, 16, 16, clip);
        assert_eq!(&pixels[0..4], &[0, 0, 0, 0]);
        assert_eq!(&pixels[(8 * 16 + 8) * 4..(8 * 16 + 8) * 4 + 4], &[200; 4]);
    }
}
