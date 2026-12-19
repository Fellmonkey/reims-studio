//! Pixel probes over captured RGBA frames: the cheap, OCR-free screen
//! reading the recovery-only runner drives from.
//!
//! Thresholds ported from the Reims-Go reference
//! (`internal/macos/autoinstall/vision/probes.go`) and adapted to whole-frame
//! fractions over normalized regions of interest (fractions of width/height,
//! never absolute pixels), so a boot screen reads the same at 1080p and at
//! the preview's downscaled width. These thresholds are *not* validated
//! against live Tahoe frames yet — treat a miss as PausedForUser (the
//! runner's answer to an unrecognised screen), never as a blind click.

use crate::screen::RgbaFrame;

/// What a frame most likely shows, at the granularity the runner needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameClass {
    /// No visible content (transport blank, e.g. mid-reboot).
    Blank,
    /// The Apple-logo boot screen with its progress bar.
    AppleProgress,
    /// A mostly light window (Recovery language chooser, installer UI,
    /// Setup Assistant) or a dark window carrying accent-blue
    /// selection (the Tahoe language chooser) — indistinguishable
    /// without OCR (phase 2) at the granularity the runner needs.
    LightWindow,
    /// Anything else: a screen this build does not claim to read.
    Unknown,
}

/// Per-channel ceiling that still counts as "dark" (boot screens are pure
/// black apart from the logo and bar).
const DARK_MAX: u8 = 32;
/// Per-channel floor that counts as "light" (window whites are ~235+).
const LIGHT_MIN: u8 = 200;
/// Fraction of the frame that must be dark before it can be the boot screen.
const APPLE_DARK_FRACTION: f64 = 0.85;
/// Light fraction inside the centre region that proves the Apple logo.
const APPLE_CENTER_LIGHT_FRACTION: f64 = 0.001;
/// Light fraction inside the progress-bar band that proves the bar.
const APPLE_BAR_LIGHT_FRACTION: f64 = 0.003;
/// Light fraction above which a frame is a light window.
const LIGHT_WINDOW_FRACTION: f64 = 0.40;
/// Accent-blue fraction that marks a windowed screen: the Tahoe
/// Recovery language chooser is a near-black card (it satisfies the
/// Apple dark-fraction rule) whose selected row and globe are accent
/// blue — measured 0.21% of a live frame, against 0% on the Apple
/// boot screen. Checked before the Apple test.
const ACCENT_WINDOW_FRACTION: f64 = 0.0008;
/// Centre region of interest (logo sits in the middle of the boot screen).
const CENTER_ROI: (f64, f64, f64, f64) = (0.35, 0.35, 0.65, 0.65);
/// Progress-bar band (below centre, spanning the middle of the width).
const BAR_ROI: (f64, f64, f64, f64) = (0.25, 0.55, 0.75, 0.75);

#[inline]
fn is_dark(pixel: &[u8; 4]) -> bool {
    pixel[0] <= DARK_MAX && pixel[1] <= DARK_MAX && pixel[2] <= DARK_MAX
}

#[inline]
fn is_light(pixel: &[u8; 4]) -> bool {
    pixel[0] >= LIGHT_MIN && pixel[1] >= LIGHT_MIN && pixel[2] >= LIGHT_MIN
}

/// The accent-blue of a macOS primary button (`#007AFF`), with a tolerance
/// for anti-aliased edges and capture scaling.
#[inline]
fn is_accent_blue(pixel: &[u8; 4]) -> bool {
    pixel[0] <= 64 && (82..=162).contains(&pixel[1]) && pixel[2] >= 215
}

/// Pixel `(x, y)` as its RGBA quadruple; `None` outside the frame or past
/// the pixel buffer. Callers keep `x < width`, `y < height`.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "phase 2 click targeting: only the accent-blue centroid below walks pixels this way, and the MVP runner never clicks blind; expect unfulfilled on MSRV 1.95 where this lint does not fire yet"
    )
)]
fn pixel_at(frame: &RgbaFrame, x: u32, y: u32) -> Option<&[u8; 4]> {
    let index = (usize::try_from(y).ok()? * usize::try_from(frame.width).ok()?)
        .checked_add(usize::try_from(x).ok()?)?;
    frame.pixels.as_chunks::<4>().0.get(index)
}

/// Pixel bounds `(x0, x1, y0, y1)` of a normalized region, clamped so the
/// region is non-empty on a non-degenerate frame (callers check the frame
/// extent first).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "region bounds are clamped into the frame extent (0..=extent, non-negative)"
)]
fn roi_bounds(frame: &RgbaFrame, roi: (f64, f64, f64, f64)) -> (u32, u32, u32, u32) {
    let to_px = |fraction: f64, extent: u32| (fraction.clamp(0.0, 1.0) * f64::from(extent)) as u32;
    let x0 = to_px(roi.0, frame.width).min(frame.width - 1);
    let x1 = to_px(roi.2, frame.width).clamp(x0 + 1, frame.width);
    let y0 = to_px(roi.1, frame.height).min(frame.height - 1);
    let y1 = to_px(roi.3, frame.height).clamp(y0 + 1, frame.height);
    (x0, x1, y0, y1)
}

/// Fraction of the frame painted in accent blue (`#007AFF`): complete
/// pixel quadruples inside the declared extent over that same extent,
/// counted in one pass.
#[must_use]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "phase 2 click targeting: the accent-button probes below are for a future OCR/vision click; the MVP runner never clicks blind; expect unfulfilled on MSRV 1.95 where this lint does not fire yet"
    )
)]
#[expect(
    clippy::cast_precision_loss,
    reason = "pixel counters fit the f64 mantissa exactly (frames are at most a few megapixels, far below 2^53)"
)]
pub(crate) fn accent_blue_fraction(frame: &RgbaFrame) -> f64 {
    if frame.width == 0 || frame.height == 0 {
        return 0.0;
    }
    let pixels = frame.pixels.as_chunks::<4>().0;
    let extent = usize::try_from(frame.width)
        .unwrap_or(usize::MAX)
        .saturating_mul(usize::try_from(frame.height).unwrap_or(usize::MAX));
    let limit = pixels.len().min(extent);
    if limit == 0 {
        return 0.0;
    }
    let hits = pixels[..limit]
        .iter()
        .filter(|pixel| is_accent_blue(pixel))
        .count();
    hits as f64 / limit as f64
}

/// The centroid of the accent-blue pixels as normalized coordinates
/// (`0..1` across width/height), when at least `min_fraction` of the frame
/// is accent blue — e.g. a primary button's centre for a click in phase 2.
#[must_use]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "phase 2 click targeting: the accent-button centroid is for a future OCR/vision click; the MVP runner never clicks blind"
    )
)]
#[expect(
    clippy::cast_precision_loss,
    reason = "pixel-coordinate sums over at most a few megapixels fit the f64 mantissa exactly (far below 2^53)"
)]
pub(crate) fn accent_blue_center(frame: &RgbaFrame, min_fraction: f64) -> Option<(f64, f64)> {
    if frame.width == 0 || frame.height == 0 || accent_blue_fraction(frame) < min_fraction {
        return None;
    }
    let (mut sum_x, mut sum_y, mut count) = (0u64, 0u64, 0u64);
    for y in 0..frame.height {
        for x in 0..frame.width {
            if pixel_at(frame, x, y).is_some_and(is_accent_blue) {
                sum_x += u64::from(x);
                sum_y += u64::from(y);
                count += 1;
            }
        }
    }
    if count == 0 {
        return None;
    }
    Some((
        sum_x as f64 / count as f64 / f64::from(frame.width),
        sum_y as f64 / count as f64 / f64::from(frame.height),
    ))
}

/// Mean absolute per-channel difference between two frames, `0..=255`.
/// Frames of different sizes are maximally different by definition.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "per-channel sums over at most a few megapixels * 255 fit the f64 mantissa exactly (far below 2^53)"
)]
pub(crate) fn frame_diff(left: &RgbaFrame, right: &RgbaFrame) -> f64 {
    if left.width != right.width
        || left.height != right.height
        || left.pixels.len() != right.pixels.len()
        || left.pixels.is_empty()
    {
        return f64::from(u8::MAX);
    }
    let mut total = 0u64;
    let mut samples = 0u64;
    for (a, b) in left
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(right.pixels.as_chunks::<4>().0)
    {
        for channel in 0..3 {
            total += u64::from(a[channel].abs_diff(b[channel]));
            samples += 1;
        }
    }
    if samples == 0 {
        0.0
    } else {
        total as f64 / samples as f64
    }
}

/// Classifies one frame for the runner. Blank reuses the preview's own
/// definition (`RgbaFrame::is_blank`), so what the preview hides is what
/// the runner calls Blank. Every other counter (dark/light over the
/// frame, light inside the centre and progress-bar regions) is gathered
/// in a single pass over the pixel quadruples, over the same
/// [`roi_bounds`] regions and fraction thresholds the per-region probes
/// used before.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "pixel counters fit the f64 mantissa exactly (frames are at most a few megapixels, far below 2^53)"
)]
pub(crate) fn classify(frame: &RgbaFrame) -> FrameClass {
    if frame.is_blank() {
        return FrameClass::Blank;
    }
    let Some(width) = usize::try_from(frame.width).ok().filter(|width| *width > 0) else {
        return FrameClass::Unknown;
    };
    let (cx0, cx1, cy0, cy1) = roi_bounds(frame, CENTER_ROI);
    let (bx0, bx1, by0, by1) = roi_bounds(frame, BAR_ROI);
    let to_usize = |value: u32| usize::try_from(value).unwrap_or(usize::MAX);
    let (cx0, cx1, cy0, cy1) = (to_usize(cx0), to_usize(cx1), to_usize(cy0), to_usize(cy1));
    let (bx0, bx1, by0, by1) = (to_usize(bx0), to_usize(bx1), to_usize(by0), to_usize(by1));

    // Only complete quadruples inside the declared extent count — the same
    // set `pixel_at` can return for in-bounds coordinates.
    let pixels = frame.pixels.as_chunks::<4>().0;
    let extent = width.saturating_mul(usize::try_from(frame.height).unwrap_or(usize::MAX));
    let limit = pixels.len().min(extent);
    let (mut total, mut dark, mut light, mut accent) = (0u64, 0u64, 0u64, 0u64);
    let (mut center_total, mut center_light) = (0u64, 0u64);
    let (mut bar_total, mut bar_light) = (0u64, 0u64);
    for (index, pixel) in pixels.iter().take(limit).enumerate() {
        let (x, y) = (index % width, index / width);
        let pixel_light = is_light(pixel);
        total += 1;
        if is_dark(pixel) {
            dark += 1;
        }
        if pixel_light {
            light += 1;
        }
        if is_accent_blue(pixel) {
            accent += 1;
        }
        if (cx0..cx1).contains(&x) && (cy0..cy1).contains(&y) {
            center_total += 1;
            if pixel_light {
                center_light += 1;
            }
        }
        if (bx0..bx1).contains(&x) && (by0..by1).contains(&y) {
            bar_total += 1;
            if pixel_light {
                bar_light += 1;
            }
        }
    }
    let fraction = |hits: u64, count: u64| {
        if count == 0 {
            0.0
        } else {
            hits as f64 / count as f64
        }
    };
    if fraction(accent, total) >= ACCENT_WINDOW_FRACTION {
        return FrameClass::LightWindow;
    }
    let is_apple = fraction(dark, total) > APPLE_DARK_FRACTION
        && (fraction(center_light, center_total) > APPLE_CENTER_LIGHT_FRACTION
            || fraction(bar_light, bar_total) > APPLE_BAR_LIGHT_FRACTION);
    if is_apple {
        FrameClass::AppleProgress
    } else if fraction(light, total) > LIGHT_WINDOW_FRACTION {
        FrameClass::LightWindow
    } else {
        FrameClass::Unknown
    }
}

/// Fraction of `pixels` in `roi` matching `pred`, over the same
/// in-extent quadruple set [`classify`] counts.
#[expect(
    clippy::cast_precision_loss,
    reason = "pixel counters fit the f64 mantissa exactly (frames are at most a few megapixels, far below 2^53)"
)]
fn roi_fraction(
    frame: &RgbaFrame,
    roi: (f64, f64, f64, f64),
    pred: &dyn Fn(&[u8; 4]) -> bool,
) -> f64 {
    if frame.width == 0 || frame.height == 0 {
        return 0.0;
    }
    let (x0, x1, y0, y1) = roi_bounds(frame, roi);
    let width = usize::try_from(frame.width).unwrap_or(usize::MAX);
    let pixels = frame.pixels.as_chunks::<4>().0;
    let extent = width.saturating_mul(usize::try_from(frame.height).unwrap_or(usize::MAX));
    let limit = pixels.len().min(extent);
    let (mut total, mut hits) = (0u64, 0u64);
    for (index, pixel) in pixels.iter().take(limit).enumerate() {
        let (x, y) = (index % width, index / width);
        if (usize::try_from(x0).unwrap_or(usize::MAX)..usize::try_from(x1).unwrap_or(usize::MAX))
            .contains(&x)
            && (usize::try_from(y0).unwrap_or(usize::MAX)
                ..usize::try_from(y1).unwrap_or(usize::MAX))
                .contains(&y)
        {
            total += 1;
            if pred(pixel) {
                hits += 1;
            }
        }
    }
    if total == 0 {
        0.0
    } else {
        hits as f64 / total as f64
    }
}

/// The macOS Setup Assistant chrome, distinguished from the
/// installer UI (the screen the runner must not mistake for it):
/// a saturated blue gradient fills the corners while a white card
/// dominates the centre. The installer's own windows are light
/// edge-to-edge with no blue corners.
#[must_use]
pub(crate) fn looks_like_setup_assistant(frame: &RgbaFrame) -> bool {
    const CORNERS: [(f64, f64, f64, f64); 4] = [
        (0.0, 0.0, 0.14, 0.14),
        (0.86, 0.0, 1.0, 0.14),
        (0.0, 0.86, 0.14, 1.0),
        (0.86, 0.86, 1.0, 1.0),
    ];
    const CENTER: (f64, f64, f64, f64) = (0.30, 0.25, 0.70, 0.75);
    let is_blue = |pixel: &[u8; 4]| {
        u16::from(pixel[2]) >= 100
            && u16::from(pixel[2]) >= u16::from(pixel[0]) + 40
            && u16::from(pixel[2]) >= u16::from(pixel[1]) + 15
    };
    let corner_blue: f64 = CORNERS
        .iter()
        .map(|roi| roi_fraction(frame, *roi, &is_blue))
        .sum::<f64>()
        / 4.0;
    corner_blue >= 0.5 && roi_fraction(frame, CENTER, &is_light) >= 0.35
}

/// The OpenCore boot picker: a near-black screen carrying a row of
/// bright entry icons in the centre band and no progress bar (which
/// separates it from the Apple boot screen, whose bar band lights
/// up). The runner's provision step watches for exactly this shape
/// after a restart before pressing keys at it.
#[must_use]
pub(crate) fn looks_like_oc_picker(frame: &RgbaFrame) -> bool {
    const FULL: (f64, f64, f64, f64) = (0.0, 0.0, 1.0, 1.0);
    const CENTER_BAND: (f64, f64, f64, f64) = (0.25, 0.35, 0.75, 0.65);
    let dark = roi_fraction(frame, FULL, &is_dark);
    let center_non_dark = 1.0 - roi_fraction(frame, CENTER_BAND, &is_dark);
    let bar_light = roi_fraction(frame, BAR_ROI, &is_light);
    // The boot progress bar alone fills roughly a tenth of its band;
    // picker icons may touch the band's top edge but never fill it.
    dark >= 0.70 && center_non_dark >= 0.02 && bar_light < 0.05
}

/// The Recovery language chooser specifically: a dark card carrying
/// accent-blue selection (the same probe [`classify`] uses), which
/// separates it from the Recovery utilities window that follows it
/// (pressing Enter there would activate the preselected utility).
#[must_use]
pub(crate) fn is_language_chooser(frame: &RgbaFrame) -> bool {
    const FULL: (f64, f64, f64, f64) = (0.0, 0.0, 1.0, 1.0);
    accent_blue_fraction(frame) >= ACCENT_WINDOW_FRACTION
        && roi_fraction(frame, FULL, &is_dark) >= 0.5
}

/// Rec. 601 integer luma of one pixel (exact in `u32`, back to `u8`).
#[inline]
fn luma(pixel: &[u8; 4]) -> u8 {
    let weighted =
        u32::from(pixel[0]) * 299 + u32::from(pixel[1]) * 587 + u32::from(pixel[2]) * 114;
    u8::try_from(weighted / 1000).unwrap_or(u8::MAX)
}

/// Longest run of adjacent columns inside the normalized region `x`
/// where the luminance step between rows `y` and `y + 1` clears
/// `threshold`, over every row pair in the normalized band `y`; returned
/// as a fraction of the full frame width.
///
/// A window border, the menu bar's lower edge and a Dock's top edge all
/// read as one such run; a smooth wallpaper gradient almost never does.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "pixel counters fit the f64 mantissa exactly (frames are at most a few megapixels, far below 2^53)"
)]
fn longest_horizontal_edge_run(
    frame: &RgbaFrame,
    y: (f64, f64),
    x: (f64, f64),
    threshold: u8,
) -> f64 {
    if frame.width == 0 || frame.height == 0 {
        return 0.0;
    }
    let width = usize::try_from(frame.width).unwrap_or(usize::MAX);
    let (x0, x1, y0, y1) = roi_bounds(frame, (x.0, y.0, x.1, y.1));
    let (x0, x1) = (
        usize::try_from(x0).unwrap_or(usize::MAX),
        usize::try_from(x1).unwrap_or(usize::MAX),
    );
    let (y0, y1) = (
        usize::try_from(y0).unwrap_or(usize::MAX),
        usize::try_from(y1).unwrap_or(usize::MAX),
    );
    let pixels = frame.pixels.as_chunks::<4>().0;
    let extent = width.saturating_mul(usize::try_from(frame.height).unwrap_or(usize::MAX));
    let limit = pixels.len().min(extent);
    let mut best = 0usize;
    for row in y0..y1.saturating_sub(1) {
        let mut run = 0usize;
        for column in x0..x1 {
            let Some(upper) = row
                .checked_mul(width)
                .and_then(|base| base.checked_add(column))
            else {
                continue;
            };
            let Some(lower) = upper.checked_add(width) else {
                continue;
            };
            if lower >= limit {
                break;
            }
            if luma(&pixels[upper]).abs_diff(luma(&pixels[lower])) >= threshold {
                run += 1;
                best = best.max(run);
            } else {
                run = 0;
            }
        }
    }
    best as f64 / width as f64
}

/// The macOS menu bar: a near-full-width horizontal edge near the top of
/// the frame, plus the Apple-menu glyph's light/dark contrast at its left
/// edge (the glyph is dark on a light bar and light on a dark one, so
/// both polarities must show).
#[must_use]
pub(crate) fn looks_like_menu_bar(frame: &RgbaFrame) -> bool {
    /// Rows that can hold the bar's lower edge.
    const BAND: (f64, f64) = (0.012, 0.045);
    /// The bar spans the frame.
    const X: (f64, f64) = (0.0, 1.0);
    /// The bar's lower edge across (almost) the whole width.
    const MIN_RUN: f64 = 0.8;
    /// Luminance step that separates chrome from content.
    const EDGE: u8 = 18;
    /// The Apple menu occupies the strip's left corner.
    const APPLE: (f64, f64, f64, f64) = (0.002, 0.0, 0.022, 0.03);
    /// Either polarity of the glyph against its bar.
    const GLYPH: f64 = 0.02;
    let edge = longest_horizontal_edge_run(frame, BAND, X, EDGE);
    edge >= MIN_RUN
        && roi_fraction(frame, APPLE, &is_dark) >= GLYPH
        && roi_fraction(frame, APPLE, &is_light) >= GLYPH
}

/// The macOS Dock: a horizontal edge in the bottom centre band (the dock's
/// top border against the wallpaper), wide enough to be the icon strip and
/// not a wallpaper detail.
#[must_use]
pub(crate) fn looks_like_dock(frame: &RgbaFrame) -> bool {
    /// Rows that can hold the dock's top edge.
    const BAND: (f64, f64) = (0.85, 0.985);
    /// Where the dock sits horizontally (it is centred and never full-width).
    const X: (f64, f64) = (0.2, 0.8);
    /// A dock is at least this share of the full width wide.
    const MIN_RUN: f64 = 0.25;
    /// The dock border is soft; a lower step than the menu bar's.
    const EDGE: u8 = 12;
    longest_horizontal_edge_run(frame, BAND, X, EDGE) >= MIN_RUN
}

/// The macOS desktop: the menu bar and the Dock are both on screen. This is
/// the only screen the guest-bootstrap typer may drive, and the probe is
/// deliberately conservative (both markers must agree): a false "desktop"
/// is what lets typing land in whatever field actually has focus, while a
/// miss only makes the typer keep waiting.
///
/// Honest limit: these thresholds are first-cut heuristics, not validated
/// against live Tahoe frames. The typer additionally proves every UI step
/// (Spotlight opening, Terminal launching) before it types into it, so a
/// miss here costs a wait, never a misfire.
#[must_use]
pub(crate) fn looks_like_desktop(frame: &RgbaFrame) -> bool {
    looks_like_menu_bar(frame) && looks_like_dock(frame)
}

/// A compact modal card in the upper centre carrying an accent-blue
/// default button over a dimmed (not mostly light) background: the shape
/// of the macOS authorization/password sheet, the login panel and similar
/// prompts. Checked before [`looks_like_desktop`] because the desktop
/// stays visible behind such a sheet.
///
/// Honest limit: light-mode card shapes only; a sheet over a very light
/// wallpaper can slip through, which is why the typer verifies that
/// Spotlight actually opened before typing rather than trusting this.
#[must_use]
pub(crate) fn looks_like_auth_prompt(frame: &RgbaFrame) -> bool {
    /// Where a modal card sits.
    const CARD: (f64, f64, f64, f64) = (0.30, 0.18, 0.70, 0.62);
    /// The whole frame, for the dimmed-background test.
    const FULL: (f64, f64, f64, f64) = (0.0, 0.0, 1.0, 1.0);
    /// The card surface (light, or dark in dark mode).
    const SURFACE: f64 = 0.55;
    /// A default button is small but unmistakably accent blue.
    const ACCENT: f64 = 0.001;
    /// A dialog dims the screen behind it; a light wallpaper does not.
    const DIMMED_MAX_LIGHT: f64 = 0.35;
    let card_light = roi_fraction(frame, CARD, &is_light);
    let card_dark = roi_fraction(frame, CARD, &is_dark);
    card_light.max(card_dark) >= SURFACE
        && roi_fraction(frame, CARD, &is_accent_blue) >= ACCENT
        && roi_fraction(frame, FULL, &is_light) < DIMMED_MAX_LIGHT
}

/// Share of the frame whose pixels changed by at least `step` on any RGB
/// channel between the two frames: a launched app window changes most of
/// the screen, while a closing Spotlight panel or a small dialog changes
/// only its own region. Size mismatches are maximally changed by
/// definition, like [`frame_diff`]'s maximal difference.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "pixel counters fit the f64 mantissa exactly (frames are at most a few megapixels, far below 2^53)"
)]
pub(crate) fn changed_fraction(left: &RgbaFrame, right: &RgbaFrame, step: u8) -> f64 {
    if left.width != right.width
        || left.height != right.height
        || left.pixels.len() != right.pixels.len()
        || left.pixels.is_empty()
    {
        return 1.0;
    }
    let pixels = left.pixels.as_chunks::<4>().0;
    let other = right.pixels.as_chunks::<4>().0;
    let total = pixels.len().min(other.len());
    if total == 0 {
        return 0.0;
    }
    let changed = pixels
        .iter()
        .zip(other)
        .filter(|(left, right)| {
            (0..3).any(|channel| left[channel].abs_diff(right[channel]) >= step)
        })
        .count();
    changed as f64 / total as f64
}

/// Mean absolute per-channel difference between two same-sized frames,
/// restricted to the normalized region `roi`. Size mismatches are
/// maximally different by definition, like [`frame_diff`].
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "per-channel sums over at most a few megapixels * 255 fit the f64 mantissa exactly (far below 2^53)"
)]
pub(crate) fn frame_diff_roi(
    left: &RgbaFrame,
    right: &RgbaFrame,
    roi: (f64, f64, f64, f64),
) -> f64 {
    if left.width != right.width
        || left.height != right.height
        || left.pixels.len() != right.pixels.len()
        || left.pixels.is_empty()
    {
        return f64::from(u8::MAX);
    }
    let Some(width) = usize::try_from(left.width).ok().filter(|width| *width > 0) else {
        return 0.0;
    };
    let (x0, x1, y0, y1) = roi_bounds(left, roi);
    let (x0, x1) = (
        usize::try_from(x0).unwrap_or(usize::MAX),
        usize::try_from(x1).unwrap_or(usize::MAX),
    );
    let (y0, y1) = (
        usize::try_from(y0).unwrap_or(usize::MAX),
        usize::try_from(y1).unwrap_or(usize::MAX),
    );
    let left_pixels = left.pixels.as_chunks::<4>().0;
    let right_pixels = right.pixels.as_chunks::<4>().0;
    let extent = width.saturating_mul(usize::try_from(left.height).unwrap_or(usize::MAX));
    let limit = left_pixels.len().min(right_pixels.len()).min(extent);
    let mut total = 0u64;
    let mut samples = 0u64;
    for row in y0..y1 {
        for column in x0..x1 {
            let Some(index) = row
                .checked_mul(width)
                .and_then(|base| base.checked_add(column))
            else {
                continue;
            };
            if index >= limit {
                continue;
            }
            for channel in 0..3 {
                total +=
                    u64::from(left_pixels[index][channel].abs_diff(right_pixels[index][channel]));
                samples += 1;
            }
        }
    }
    if samples == 0 {
        0.0
    } else {
        total as f64 / samples as f64
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FrameClass, accent_blue_center, accent_blue_fraction, changed_fraction, classify,
        frame_diff, frame_diff_roi, is_language_chooser, looks_like_auth_prompt,
        looks_like_desktop, looks_like_dock, looks_like_menu_bar, looks_like_oc_picker,
        looks_like_setup_assistant,
    };
    use crate::screen::RgbaFrame;

    fn rgb(r: u8, g: u8, b: u8) -> [u8; 4] {
        [r, g, b, 255]
    }

    fn solid(width: u32, height: u32, color: [u8; 4]) -> RgbaFrame {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            pixels.extend_from_slice(&color);
        }
        RgbaFrame {
            width,
            height,
            pixels,
        }
    }

    fn rect(frame: &mut RgbaFrame, x0: u32, y0: u32, x1: u32, y1: u32, color: [u8; 4]) {
        for y in y0..y1 {
            for x in x0..x1 {
                let index = ((y * frame.width + x) * 4) as usize;
                frame.pixels[index..index + 4].copy_from_slice(&color);
            }
        }
    }

    /// Black screen, white logo blob in the centre, white progress bar.
    fn apple_progress() -> RgbaFrame {
        let mut frame = solid(200, 100, [0, 0, 0, 255]);
        rect(&mut frame, 85, 40, 115, 60, [255, 255, 255, 255]);
        rect(&mut frame, 60, 62, 140, 66, [255, 255, 255, 255]);
        frame
    }

    #[test]
    fn dark_screen_with_logo_and_bar_is_apple_progress() {
        // Overwhelmingly dark with the logo and bar lit: the single-pass
        // counters must clear the same thresholds the region probes did.
        let frame = apple_progress();
        assert_eq!(classify(&frame), FrameClass::AppleProgress);
    }

    #[test]
    fn apple_progress_needs_the_dark_screen() {
        // The same logo/bar on a light screen is not the boot screen.
        let mut frame = solid(200, 100, [235, 235, 235, 255]);
        rect(&mut frame, 85, 40, 115, 60, [0, 0, 0, 255]);
        assert_eq!(classify(&frame), FrameClass::LightWindow);
    }

    #[test]
    fn dark_accented_window_is_a_window_not_apple_progress() {
        // The Tahoe language chooser shape: near-black card on black,
        // white text rows, one accent-blue selection row. The dark
        // fraction alone would read as the Apple boot screen; the
        // accent row is what marks it as a window.
        let mut frame = solid(200, 100, [0, 0, 0, 255]);
        rect(&mut frame, 40, 15, 160, 85, [28, 28, 30, 255]);
        rect(&mut frame, 70, 60, 130, 66, [0, 122, 255, 255]);
        rect(&mut frame, 70, 30, 130, 34, [235, 235, 235, 255]);
        assert_eq!(classify(&frame), FrameClass::LightWindow);
        // Without the accent row the same dark card stays unclaimed.
        rect(&mut frame, 70, 60, 130, 66, [235, 235, 235, 255]);
        assert_ne!(classify(&frame), FrameClass::LightWindow);
    }

    #[test]
    fn blank_and_light_frames_classify() {
        assert_eq!(classify(&solid(64, 64, rgb(0, 0, 0))), FrameClass::Blank);
        assert_eq!(classify(&solid(64, 64, rgb(8, 8, 8))), FrameClass::Blank);
        let light = solid(64, 64, rgb(235, 235, 235));
        assert_eq!(classify(&light), FrameClass::LightWindow);
    }

    #[test]
    fn mid_grey_is_unknown() {
        assert_eq!(
            classify(&solid(64, 64, rgb(128, 128, 128))),
            FrameClass::Unknown
        );
    }

    #[test]
    fn accent_blue_fraction_and_center_find_the_button() {
        let mut frame = solid(200, 100, [240, 240, 240, 255]);
        // 40x20 accent rect centred: 800 of 20000 pixels = 4%.
        rect(&mut frame, 80, 40, 120, 60, [0, 122, 255, 255]);
        let fraction = accent_blue_fraction(&frame);
        assert!((fraction - 0.04).abs() < 0.001, "{fraction}");
        let (cx, cy) = accent_blue_center(&frame, 0.01).expect("accent present");
        assert!((cx - 0.5).abs() < 0.02, "{cx}");
        assert!((cy - 0.5).abs() < 0.02, "{cy}");
        // Below the requested share there is nothing to click.
        assert_eq!(accent_blue_center(&frame, 0.5), None);
        assert_eq!(accent_blue_fraction(&solid(10, 10, rgb(0, 0, 0))), 0.0);
    }

    #[test]
    fn frame_diff_measures_mean_channel_change() {
        let black = solid(10, 10, rgb(0, 0, 0));
        assert_eq!(frame_diff(&black, &black), 0.0);
        let white = solid(10, 10, rgb(255, 255, 255));
        assert_eq!(frame_diff(&black, &white), 255.0);
        // Half the pixels changed fully: the mean is half of full scale.
        let mut half = black.clone();
        rect(&mut half, 0, 0, 10, 5, [255, 255, 255, 255]);
        assert!((frame_diff(&black, &half) - 127.5).abs() < 0.01);
        // A size change is maximally different, never a panic.
        assert_eq!(frame_diff(&black, &solid(5, 10, rgb(0, 0, 0))), 255.0);
    }

    #[test]
    fn setup_assistant_probe_needs_blue_corners_and_white_card() {
        // Blue gradient corners + white centre card.
        let mut frame = solid(200, 100, rgb(8, 96, 184));
        rect(&mut frame, 60, 25, 140, 75, rgb(245, 245, 245));
        assert!(looks_like_setup_assistant(&frame));
        // Plain light window (installer UI shape): no blue corners.
        assert!(!looks_like_setup_assistant(&solid(
            200,
            100,
            rgb(240, 240, 240)
        )));
        // Blue field without the card.
        assert!(!looks_like_setup_assistant(&solid(
            200,
            100,
            rgb(8, 96, 184)
        )));
        // Boot screen.
        assert!(!looks_like_setup_assistant(&apple_progress()));
    }

    #[test]
    fn oc_picker_probe_needs_dark_screen_with_centre_icons_and_no_bar() {
        let mut frame = solid(200, 100, rgb(0, 0, 0));
        for x0 in [55, 85, 115, 140] {
            rect(&mut frame, x0, 40, x0 + 14, 52, rgb(200, 200, 200));
        }
        assert!(looks_like_oc_picker(&frame));
        // The Apple boot screen has the progress bar (and a tiny logo).
        assert!(!looks_like_oc_picker(&apple_progress()));
        assert!(!looks_like_oc_picker(&solid(200, 100, rgb(0, 0, 0))));
    }

    #[test]
    fn language_chooser_probe_needs_dark_card_with_accent() {
        let mut frame = solid(200, 100, rgb(10, 10, 10));
        rect(&mut frame, 80, 40, 120, 50, rgb(0, 122, 255));
        assert!(is_language_chooser(&frame));
        assert!(!is_language_chooser(&solid(200, 100, rgb(0, 0, 0))));
        assert!(!is_language_chooser(&solid(200, 100, rgb(240, 240, 240))));
    }

    /// A desktop: slate wallpaper, a light menu bar with the Apple glyph
    /// and menu titles, and a Dock strip carrying icon blocks.
    fn desktop() -> RgbaFrame {
        let mut frame = solid(200, 100, rgb(60, 70, 80));
        rect(&mut frame, 0, 0, 200, 3, rgb(230, 230, 230));
        rect(&mut frame, 1, 0, 4, 3, rgb(20, 20, 20));
        for x0 in [40, 70, 110, 150, 180] {
            rect(&mut frame, x0, 0, x0 + 8, 3, rgb(20, 20, 20));
        }
        rect(&mut frame, 60, 93, 140, 99, rgb(210, 210, 210));
        for (index, x0) in [64, 72, 80, 88, 96, 104, 112, 120, 128]
            .into_iter()
            .enumerate()
        {
            let shade = 40 + u8::try_from(index).expect("small icon index") * 20;
            rect(&mut frame, x0, 94, x0 + 6, 98, rgb(shade, 100, 160));
        }
        frame
    }

    /// A light authorization card with an accent button over a dimmed field.
    fn auth_sheet() -> RgbaFrame {
        let mut frame = solid(200, 100, rgb(30, 30, 32));
        rect(&mut frame, 60, 18, 140, 62, rgb(236, 236, 236));
        rect(&mut frame, 68, 25, 132, 29, rgb(20, 20, 20));
        rect(&mut frame, 68, 36, 132, 42, rgb(255, 255, 255));
        rect(&mut frame, 118, 52, 136, 58, rgb(0, 122, 255));
        frame
    }

    #[test]
    fn desktop_probe_needs_menu_bar_and_dock() {
        assert!(looks_like_menu_bar(&desktop()));
        assert!(looks_like_dock(&desktop()));
        assert!(looks_like_desktop(&desktop()));
        // No chrome: neither marker.
        let plain = solid(200, 100, rgb(60, 70, 80));
        assert!(!looks_like_menu_bar(&plain));
        assert!(!looks_like_dock(&plain));
        assert!(!looks_like_desktop(&plain));
        // Menu bar alone (a Recovery-like window) is not the desktop.
        let mut bar_only = plain.clone();
        rect(&mut bar_only, 0, 0, 200, 3, rgb(230, 230, 230));
        rect(&mut bar_only, 1, 0, 4, 3, rgb(20, 20, 20));
        assert!(looks_like_menu_bar(&bar_only));
        assert!(!looks_like_desktop(&bar_only));
        // Dock alone is not the desktop either.
        let mut dock_only = plain;
        rect(&mut dock_only, 60, 93, 140, 99, rgb(210, 210, 210));
        assert!(looks_like_dock(&dock_only));
        assert!(!looks_like_desktop(&dock_only));
        // The Setup Assistant has neither.
        let mut setup = solid(200, 100, rgb(8, 96, 184));
        rect(&mut setup, 60, 25, 140, 75, rgb(245, 245, 245));
        assert!(!looks_like_desktop(&setup));
    }

    #[test]
    fn auth_prompt_probe_needs_dimmed_card_with_accent() {
        assert!(looks_like_auth_prompt(&auth_sheet()));
        // The same card on a bright field is not read as a modal sheet.
        let mut bright = auth_sheet();
        rect(&mut bright, 0, 0, 200, 100, rgb(245, 245, 245));
        rect(&mut bright, 60, 18, 140, 62, rgb(236, 236, 236));
        rect(&mut bright, 118, 52, 136, 58, rgb(0, 122, 255));
        assert!(!looks_like_auth_prompt(&bright));
        // A dimmed field without the card is not a prompt.
        assert!(!looks_like_auth_prompt(&solid(200, 100, rgb(30, 30, 32))));
        // The desktop (no card in the centre) is not one either.
        assert!(!looks_like_auth_prompt(&desktop()));
    }

    #[test]
    fn changed_fraction_separates_a_window_from_a_panel() {
        let base = desktop();
        // A launched window replaces most of the screen.
        let window = solid(200, 100, rgb(250, 250, 250));
        assert!(changed_fraction(&base, &window, 40) > 0.9);
        // A Spotlight-sized panel over the desktop changes only its region.
        let mut panel = base.clone();
        rect(&mut panel, 40, 8, 160, 45, rgb(180, 190, 200));
        let share = changed_fraction(&base, &panel, 40);
        assert!(share > 0.15 && share < 0.5, "{share}");
        // Identical frames change nothing, and the step threshold decides:
        // the panel's 120-level change counts at 40, not at 200.
        assert_eq!(changed_fraction(&base, &base.clone(), 1), 0.0);
        assert_eq!(changed_fraction(&base, &panel, 200), 0.0);
        // Size mismatches answer maximally changed, never a panic.
        assert_eq!(
            changed_fraction(&base, &solid(5, 10, rgb(0, 0, 0)), 40),
            1.0
        );
    }

    #[test]
    fn frame_diff_roi_restricts_the_comparison() {
        let left = solid(20, 10, rgb(0, 0, 0));
        let mut right = left.clone();
        rect(&mut right, 0, 0, 10, 10, rgb(255, 255, 255));
        // The changed left half measures full scale; the untouched right
        // half measures nothing.
        assert_eq!(frame_diff_roi(&left, &right, (0.0, 0.0, 0.5, 1.0)), 255.0);
        assert_eq!(frame_diff_roi(&left, &right, (0.5, 0.0, 1.0, 1.0)), 0.0);
        // Size mismatches stay maximally different, never a panic.
        assert_eq!(
            frame_diff_roi(&left, &solid(5, 10, rgb(0, 0, 0)), (0.0, 0.0, 1.0, 1.0)),
            255.0
        );
    }
}
