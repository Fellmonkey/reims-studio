//! Traffic-light button geometry and guest-pixel detection.
//!
//! The three window buttons of an application window sit in the top-left
//! corner, but their exact offsets vary between window styles and titlebar
//! heights. [`detect_traffic_lights`] finds the saturated red, yellow and green
//! button circles in the top-left strip of a window's framebuffer region so
//! the host backend can hit-test and click the actual buttons instead of
//! relying on one fixed layout.

use crate::damage::DamageRegion;
use crate::types::{FrameBuffer, Rect};

/// Maximum width of the scanned top-left strip in guest points.
pub const TITLEBAR_SCAN_WIDTH_PT: u32 = 110;
/// Maximum height of the scanned top-left strip in guest points.
pub const TITLEBAR_SCAN_HEIGHT_PT: u32 = 48;

/// Minimum number of sampled points in one detected button cluster.
const MIN_COMPONENT_AREA: usize = 24;
/// Smallest accepted button cluster side in guest points.
const MIN_COMPONENT_SIDE_PT: i32 = 6;
/// Largest accepted button cluster side in guest points.
const MAX_COMPONENT_SIDE_PT: i32 = 24;
/// Largest accepted width/height ratio for a circular button cluster.
const MAX_ASPECT_RATIO: f64 = 1.7;
/// Smallest accepted filled fraction of a cluster's bounding box.
const MIN_FILL_RATIO: f64 = 0.45;
/// Largest accepted filled fraction (a circle is about 0.79).
const MAX_FILL_RATIO: f64 = 0.95;
/// Smallest accepted horizontal distance between adjacent button centers.
const MIN_SPACING_PT: f64 = 12.0;
/// Largest accepted horizontal distance between adjacent button centers.
const MAX_SPACING_PT: f64 = 40.0;
/// Largest accepted difference between the two button spacings.
const MAX_SPACING_DELTA_PT: f64 = 6.0;
/// Largest accepted vertical difference between button centers.
const MAX_ROW_DELTA_PT: f64 = 6.0;

/// Centers of the close, minimize and zoom buttons in guest window-local
/// points, relative to the surface's visible rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrafficLights {
    /// Close button center.
    pub close: (f64, f64),
    /// Minimize button center.
    pub minimize: (f64, f64),
    /// Zoom button center.
    pub zoom: (f64, f64),
}

impl TrafficLights {
    /// Default layout measured on standard windows: 14 pt circles at 23 pt
    /// spacing.
    pub const STANDARD: Self = Self {
        close: (15.5, 15.5),
        minimize: (38.5, 15.5),
        zoom: (61.5, 15.5),
    };
}

impl Default for TrafficLights {
    fn default() -> Self {
        Self::STANDARD
    }
}

/// Framebuffer rectangle covered by the top-left button strip of `visible`
/// (guest points) inside `fb_rect` (master pixels).
///
/// Returns `None` when either rectangle is empty.
#[must_use]
pub fn titlebar_scan_rect(visible: Rect, fb_rect: Rect) -> Option<Rect> {
    if visible.w <= 0 || visible.h <= 0 || fb_rect.w <= 0 || fb_rect.h <= 0 {
        return None;
    }
    let strip_w = visible.w.min(i32::try_from(TITLEBAR_SCAN_WIDTH_PT).ok()?);
    let strip_h = visible.h.min(i32::try_from(TITLEBAR_SCAN_HEIGHT_PT).ok()?);
    let scale_x = f64::from(fb_rect.w) / f64::from(visible.w);
    let scale_y = f64::from(fb_rect.h) / f64::from(visible.h);
    let width = round_i32(f64::from(strip_w) * scale_x).clamp(1, fb_rect.w);
    let height = round_i32(f64::from(strip_h) * scale_y).clamp(1, fb_rect.h);
    Some(Rect::new(fb_rect.x, fb_rect.y, width, height))
}

/// Detects the three saturated button circles inside the top-left strip of a
/// window rendered in `master`.
///
/// `visible` is the window rectangle in guest points, `fb_rect` its master
/// framebuffer rectangle and `visible_region` the part of the window that is
/// not covered by another window (master coordinates). Returns `None` when
/// the strip is clipped, not fully visible or has no valid red/yellow/green
/// cluster (for example inactive gray buttons), so the caller can keep its
/// last known geometry or fall back to [`TrafficLights::STANDARD`].
#[must_use]
pub fn detect_traffic_lights(
    master: &FrameBuffer,
    visible: Rect,
    fb_rect: Rect,
    visible_region: &DamageRegion,
) -> Option<TrafficLights> {
    let scan = titlebar_scan_rect(visible, fb_rect)?;
    let master_bounds = Rect::new(0, 0, i32::from(master.width), i32::from(master.height));
    if scan.intersection(master_bounds) != scan || !region_covers_rect(visible_region, scan) {
        return None;
    }
    let cols = usize::try_from(visible.w.min(i32::try_from(TITLEBAR_SCAN_WIDTH_PT).ok()?)).ok()?;
    let rows = usize::try_from(visible.h.min(i32::try_from(TITLEBAR_SCAN_HEIGHT_PT).ok()?)).ok()?;
    if cols == 0 || rows == 0 {
        return None;
    }
    let fx = f64::from(fb_rect.w) / f64::from(visible.w);
    let fy = f64::from(fb_rect.h) / f64::from(visible.h);
    let master_stride = usize::try_from(master.stride()).ok()?;
    let pixels = master.pixels();
    let mut grid = vec![None; cols * rows];
    for row in 0..rows {
        let row_f = f64::from(u32::try_from(row).ok()?);
        let py = fb_rect.y + floor_i32((row_f + 0.5) * fy).clamp(0, fb_rect.h.saturating_sub(1));
        let Ok(py) = usize::try_from(py) else {
            return None;
        };
        for col in 0..cols {
            let col_f = f64::from(u32::try_from(col).ok()?);
            let px =
                fb_rect.x + floor_i32((col_f + 0.5) * fx).clamp(0, fb_rect.w.saturating_sub(1));
            let Ok(px) = usize::try_from(px) else {
                return None;
            };
            let offset = py
                .checked_mul(master_stride)?
                .checked_add(px.checked_mul(4)?)?;
            let pixel = pixels.get(offset..offset + 4)?;
            grid[row * cols + col] = classify_pixel(pixel[0], pixel[1], pixel[2]);
        }
    }
    let mut best: [Option<Cluster>; 3] = [None; 3];
    let mut visited = vec![false; cols * rows];
    let mut stack = Vec::new();
    for start in 0..grid.len() {
        let Some(color) = grid[start] else {
            continue;
        };
        if visited[start] {
            continue;
        }
        stack.clear();
        stack.push(start);
        visited[start] = true;
        let mut area = 0_usize;
        let mut min_x = i32::MAX;
        let mut max_x = i32::MIN;
        let mut min_y = i32::MAX;
        let mut max_y = i32::MIN;
        while let Some(index) = stack.pop() {
            let x = index % cols;
            let y = index / cols;
            area += 1;
            let xi = i32::try_from(x).ok()?;
            let yi = i32::try_from(y).ok()?;
            min_x = min_x.min(xi);
            max_x = max_x.max(xi);
            min_y = min_y.min(yi);
            max_y = max_y.max(yi);
            let neighbors = [
                (x.wrapping_sub(1), y, x > 0),
                (x + 1, y, x + 1 < cols),
                (x, y.wrapping_sub(1), y > 0),
                (x, y + 1, y + 1 < rows),
            ];
            for (nx, ny, inside) in neighbors {
                if !inside {
                    continue;
                }
                let next = ny * cols + nx;
                if visited[next] || grid[next] != Some(color) {
                    continue;
                }
                visited[next] = true;
                stack.push(next);
            }
        }
        let width = max_x.saturating_sub(min_x).saturating_add(1);
        let height = max_y.saturating_sub(min_y).saturating_add(1);
        if area < MIN_COMPONENT_AREA
            || width < MIN_COMPONENT_SIDE_PT
            || height < MIN_COMPONENT_SIDE_PT
            || width > MAX_COMPONENT_SIDE_PT
            || height > MAX_COMPONENT_SIDE_PT
        {
            continue;
        }
        let long = f64::from(width.max(height));
        let short = f64::from(width.min(height));
        if long / short > MAX_ASPECT_RATIO {
            continue;
        }
        let area_u32 = u32::try_from(area).ok()?;
        let fill = f64::from(area_u32) / f64::from(width.saturating_mul(height));
        if !(MIN_FILL_RATIO..=MAX_FILL_RATIO).contains(&fill) {
            continue;
        }
        let center = (
            f64::from(min_x.saturating_add(max_x).saturating_add(1)) * 0.5,
            f64::from(min_y.saturating_add(max_y).saturating_add(1)) * 0.5,
        );
        let slot = color.slot();
        if best[slot].is_none_or(|current| area > current.area) {
            best[slot] = Some(Cluster { center, area });
        }
    }
    let close = best[ButtonColor::Red.slot()]?.center;
    let minimize = best[ButtonColor::Yellow.slot()]?.center;
    let zoom = best[ButtonColor::Green.slot()]?.center;
    let row_max = close.1.max(minimize.1).max(zoom.1);
    let row_min = close.1.min(minimize.1).min(zoom.1);
    if row_max - row_min > MAX_ROW_DELTA_PT {
        return None;
    }
    let first = minimize.0 - close.0;
    let second = zoom.0 - minimize.0;
    if !(MIN_SPACING_PT..=MAX_SPACING_PT).contains(&first)
        || !(MIN_SPACING_PT..=MAX_SPACING_PT).contains(&second)
        || (first - second).abs() > MAX_SPACING_DELTA_PT
    {
        return None;
    }
    Some(TrafficLights {
        close,
        minimize,
        zoom,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ButtonColor {
    Red,
    Yellow,
    Green,
}

impl ButtonColor {
    const fn slot(self) -> usize {
        match self {
            Self::Red => 0,
            Self::Yellow => 1,
            Self::Green => 2,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Cluster {
    center: (f64, f64),
    area: usize,
}

fn classify_pixel(blue: u8, green: u8, red: u8) -> Option<ButtonColor> {
    let (r, g, b) = (u16::from(red), u16::from(green), u16::from(blue));
    if r >= 150 && r >= g.saturating_add(90) && r >= b.saturating_add(90) {
        Some(ButtonColor::Red)
    } else if r >= 150 && g >= 110 && r >= b.saturating_add(80) && g >= b.saturating_add(40) {
        Some(ButtonColor::Yellow)
    } else if g >= 120 && g >= r.saturating_add(60) && g >= b.saturating_add(60) {
        Some(ButtonColor::Green)
    } else {
        None
    }
}

/// Returns `true` when `region` covers every pixel of `rect`.
fn region_covers_rect(region: &DamageRegion, rect: Rect) -> bool {
    if rect.is_empty() {
        return false;
    }
    let mut remaining = DamageRegion::from_rect(rect);
    for &cut in region.rects() {
        if remaining.is_empty() {
            break;
        }
        remaining = remaining.subtract(cut);
    }
    remaining.is_empty()
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "value is clamped to the i32 range before rounding to an integer"
)]
fn round_i32(value: f64) -> i32 {
    value
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX))
        .round() as i32
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "value is clamped to the i32 range before flooring to an integer"
)]
fn floor_i32(value: f64) -> i32 {
    value
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX))
        .floor() as i32
}
