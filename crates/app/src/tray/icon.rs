#[cfg(any(windows, target_os = "linux"))]
use std::sync::OnceLock;

#[cfg(any(windows, target_os = "linux"))]
use super::model::TrayVmStatus;

/// Pixel size of the rendered tray icon (square).
#[cfg(any(windows, target_os = "linux"))]
pub(super) const TRAY_ICON_SIZE: u32 = 32;

/// The application icon (also the exe/window icon), decoded for the tray.
#[cfg(any(windows, target_os = "linux"))]
const APP_ICON_PNG: &[u8] = include_bytes!("../../assets/reims-studio.png");

/// Cache of the decoded 32x32 RGBA icon, rendered at most once.
#[cfg(any(windows, target_os = "linux"))]
static TRAY_ICON_RGBA: OnceLock<Option<Vec<u8>>> = OnceLock::new();

/// The tray icon pixels (32x32 RGBA), decoded once and cached.
#[cfg(any(windows, target_os = "linux"))]
pub(super) fn tray_icon_rgba() -> Option<&'static [u8]> {
    TRAY_ICON_RGBA.get_or_init(render_tray_icon_rgba).as_deref()
}

/// Decodes the bundled app icon PNG and downscales it to a 32x32 RGBA bitmap.
#[cfg(any(windows, target_os = "linux"))]
fn render_tray_icon_rgba() -> Option<Vec<u8>> {
    let decoded = image::load_from_memory(APP_ICON_PNG).ok()?;
    let resized = decoded.resize_exact(
        TRAY_ICON_SIZE,
        TRAY_ICON_SIZE,
        image::imageops::FilterType::Triangle,
    );
    Some(resized.to_rgba8().into_raw())
}

/// Status-dot geometry in the 32x32 icon: a circle centred near the
/// bottom-right corner, supersampled 4x4 per pixel (the dot-pixel
/// approach of the Go tray this ports).
#[cfg(any(windows, target_os = "linux"))]
const DOT_CENTER: f32 = 25.5;
/// Outer dot radius in pixels.
#[cfg(any(windows, target_os = "linux"))]
const DOT_RADIUS: f32 = 6.5;
/// Inner (hole) radius of the stopped state's grey ring.
#[cfg(any(windows, target_os = "linux"))]
const DOT_RING_INNER: f32 = 3.5;
/// Green of the running dot.
#[cfg(any(windows, target_os = "linux"))]
const DOT_RUNNING: [u8; 3] = [0x30, 0xD1, 0x58];
/// Orange of the suspended/busy marks.
#[cfg(any(windows, target_os = "linux"))]
const DOT_ORANGE: [u8; 3] = [0xFF, 0x9F, 0x0A];
/// Grey of the stopped ring.
#[cfg(any(windows, target_os = "linux"))]
const DOT_STOPPED: [u8; 3] = [0x8E, 0x8E, 0x93];
/// Red of the attention badge drawn while a launch-app notification awaits
/// the user (the tray backends have no native notification API).
#[cfg(any(windows, target_os = "linux"))]
const DOT_ATTENTION: [u8; 3] = [0xEF, 0x44, 0x44];
/// Centre of the attention badge: top-right corner, clear of the status dot.
#[cfg(any(windows, target_os = "linux"))]
const ATTENTION_CENTER: (f32, f32) = (25.5, 6.5);
/// Radius of the attention badge in pixels.
#[cfg(any(windows, target_os = "linux"))]
const ATTENTION_RADIUS: f32 = 4.5;

/// How much of pixel `(x, y)` the status mark covers, per
/// classification, from 4x4 supersampling: `(filled, ring, hole)`.
/// Running/Busy fill the circle, Suspended fills two pause bars
/// (counted as `filled`), Stopped fills only the ring band and clears
/// the hole. Subsample points are the pixel's 4x4 grid centres.
#[cfg(any(windows, target_os = "linux"))]
fn dot_coverage(x: u32, y: u32, status: TrayVmStatus) -> (f32, f32, f32) {
    let mut filled = 0_u32;
    let mut ring = 0_u32;
    let mut hole = 0_u32;
    for sub_y in 0..4_u32 {
        for sub_x in 0..4_u32 {
            #[expect(
                clippy::cast_precision_loss,
                reason = "pixel coordinates and quarter offsets are tiny integers exactly representable in f32"
            )]
            let (px, py) = (
                x as f32 + (sub_x as f32 + 0.5) / 4.0,
                y as f32 + (sub_y as f32 + 0.5) / 4.0,
            );
            let inside = match status {
                TrayVmStatus::Running | TrayVmStatus::Busy => {
                    let dx = px - DOT_CENTER;
                    let dy = py - DOT_CENTER;
                    dx * dx + dy * dy <= DOT_RADIUS * DOT_RADIUS
                }
                TrayVmStatus::Suspended => {
                    // Two pause bars inside the dot's bounding square.
                    (21.0..24.0).contains(&px) || (27.0..30.0).contains(&px)
                }
                TrayVmStatus::Stopped => false,
            };
            if inside {
                filled += 1;
                continue;
            }
            if status == TrayVmStatus::Stopped {
                let dx = px - DOT_CENTER;
                let dy = py - DOT_CENTER;
                let dist_sq = dx * dx + dy * dy;
                if dist_sq <= DOT_RING_INNER * DOT_RING_INNER {
                    hole += 1;
                } else if dist_sq <= DOT_RADIUS * DOT_RADIUS {
                    ring += 1;
                }
            }
        }
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "counts are 0..=16, exactly representable in f32"
    )]
    (filled as f32 / 16.0, ring as f32 / 16.0, hole as f32 / 16.0)
}

/// Rounds and clamps a blended channel into a byte.
#[cfg(any(windows, target_os = "linux"))]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "value is rounded and clamped into 0..=255 immediately before the conversion"
)]
fn blend_byte(value: f32) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
}

/// Source-over blend of a solid `color` at `coverage` (0..=1) onto a
/// non-premultiplied RGBA `pixel`, in place.
#[cfg(any(windows, target_os = "linux"))]
fn blend_dot(pixel: &mut [u8], color: [u8; 3], coverage: f32) {
    if coverage <= 0.0 {
        return;
    }
    let (base_a, base_r, base_g, base_b) = (
        f32::from(pixel[3]) / 255.0,
        f32::from(pixel[0]),
        f32::from(pixel[1]),
        f32::from(pixel[2]),
    );
    let out_a = coverage + base_a * (1.0 - coverage);
    if out_a <= 0.0 {
        pixel.copy_from_slice(&[color[0], color[1], color[2], 0]);
        return;
    }
    let blend = |base: f32, over: u8| {
        let over = f32::from(over);
        (over * coverage + base * base_a * (1.0 - coverage)) / out_a
    };
    pixel[0] = blend_byte(blend(base_r, color[0]));
    pixel[1] = blend_byte(blend(base_g, color[1]));
    pixel[2] = blend_byte(blend(base_b, color[2]));
    pixel[3] = blend_byte(out_a * 255.0);
}

/// Composites the status mark for `status` and, when `attention` is set,
/// the attention badge (a solid red dot in the top-right corner) onto a
/// copy of the base 32x32 icon. A base of the wrong length is returned
/// unchanged (the caller only ever passes [`render_tray_icon_rgba`]'s
/// output).
#[cfg(any(windows, target_os = "linux"))]
pub(super) fn apply_status_overlay(base: &[u8], status: TrayVmStatus, attention: bool) -> Vec<u8> {
    let mut pixels = base.to_vec();
    let expected = (TRAY_ICON_SIZE * TRAY_ICON_SIZE * 4) as usize;
    if pixels.len() != expected {
        return pixels;
    }
    let size = TRAY_ICON_SIZE;
    for y in 0..size {
        for x in 0..size {
            let (filled, ring, hole) = dot_coverage(x, y, status);
            if filled <= 0.0 && ring <= 0.0 && hole <= 0.0 {
                continue;
            }
            let start = ((y * size + x) * 4) as usize;
            let pixel = &mut pixels[start..start + 4];
            match status {
                TrayVmStatus::Running => blend_dot(pixel, DOT_RUNNING, filled),
                TrayVmStatus::Busy | TrayVmStatus::Suspended => {
                    blend_dot(pixel, DOT_ORANGE, filled);
                }
                TrayVmStatus::Stopped => {
                    blend_dot(pixel, DOT_STOPPED, ring);
                    // Clear the ring's hole so the centre reads as an
                    // empty ring even over opaque icon artwork.
                    let cleared = f32::from(pixel[3]) * (1.0 - hole);
                    pixel[3] = blend_byte(cleared);
                    if pixel[3] == 0 {
                        pixel[0] = 0;
                        pixel[1] = 0;
                        pixel[2] = 0;
                    }
                }
            }
        }
    }
    if attention {
        for y in 0..size {
            for x in 0..size {
                let mut inside = 0_u32;
                for sub_y in 0..4_u32 {
                    for sub_x in 0..4_u32 {
                        #[expect(
                            clippy::cast_precision_loss,
                            reason = "pixel coordinates and quarter offsets are tiny integers exactly representable in f32"
                        )]
                        let (px, py) = (
                            x as f32 + (sub_x as f32 + 0.5) / 4.0,
                            y as f32 + (sub_y as f32 + 0.5) / 4.0,
                        );
                        let dx = px - ATTENTION_CENTER.0;
                        let dy = py - ATTENTION_CENTER.1;
                        if dx * dx + dy * dy <= ATTENTION_RADIUS * ATTENTION_RADIUS {
                            inside += 1;
                        }
                    }
                }
                if inside == 0 {
                    continue;
                }
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "subsample counts are 0..=16, exactly representable in f32"
                )]
                let coverage = inside as f32 / 16.0;
                let start = ((y * size + x) * 4) as usize;
                blend_dot(&mut pixels[start..start + 4], DOT_ATTENTION, coverage);
            }
        }
    }
    pixels
}

/// Cache of the composited icons: four statuses without and four with the
/// attention badge, each rendered at most once from the cached base.
#[cfg(any(windows, target_os = "linux"))]
static TRAY_STATUS_ICONS: OnceLock<[Option<Vec<u8>>; 8]> = OnceLock::new();

/// The tray icon pixels for `status` (base icon plus status dot) and the
/// optional attention badge, cached per combination.
#[cfg(any(windows, target_os = "linux"))]
pub(super) fn tray_icon_rgba_for_status(
    status: TrayVmStatus,
    attention: bool,
) -> Option<&'static [u8]> {
    let cache = TRAY_STATUS_ICONS.get_or_init(|| {
        let statuses = [
            TrayVmStatus::Stopped,
            TrayVmStatus::Running,
            TrayVmStatus::Suspended,
            TrayVmStatus::Busy,
        ];
        std::array::from_fn(|index| {
            tray_icon_rgba().map(|base| apply_status_overlay(base, statuses[index % 4], index >= 4))
        })
    });
    let base = match status {
        TrayVmStatus::Stopped => 0,
        TrayVmStatus::Running => 1,
        TrayVmStatus::Suspended => 2,
        TrayVmStatus::Busy => 3,
    };
    cache[base + if attention { 4 } else { 0 }].as_deref()
}
