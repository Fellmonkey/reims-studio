//! Direct blit planning and copying from the master framebuffer to host buffers.
//!
//! A [`BlitOp`] describes row copies from a source frame (the master
//! framebuffer or a cached window frame) into a surface buffer. [`plan_blits`]
//! derives the ops for every visible surface from a [`Layout`], the accumulated
//! damage, optional expose rectangles and optional cache fills; [`copy_blit`]
//! executes one op with full bounds validation and no panics.

mod corners;

pub use corners::{apply_corner_mask, corner_mask};

use std::sync::{Arc, Mutex};

use crate::damage::{DamageRegion, MAX_DAMAGE_RECTS};
use crate::layout::region::{intersect_regions, merge_rects_exact, subtract_rects_exact};
use crate::layout::{Layout, visible_fb_region};
use crate::types::{FrameBuffer, Rect, SurfaceId};

type SharedFrame = Arc<Mutex<FrameBuffer>>;

/// Where a blit reads its pixels from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlitSource {
    /// Master framebuffer from the RFB client.
    Master,
    /// Cached frame of a window surface (only when the engine put it in a
    /// [`FrameSet`]).
    Window(SurfaceId),
}

/// Shape family for rounded window corners.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CornerStyle {
    /// Circular quarter-circle corner.
    Circular,
    /// Continuous (squircle) corner curve used by macOS window corners.
    Continuous,
}

/// Rounded-corner hint attached to a [`BlitOp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CornerClip {
    /// Corner radius in surface pixels; clamped to half the smaller side.
    pub radius_px: u16,
    /// Curve family of the corner.
    pub style: CornerStyle,
}

/// One direct row-copy operation from a source frame into a destination buffer.
///
/// Invariants for a well-formed op:
/// - `src.w > 0`, `src.h > 0`, `src.x >= 0`, `src.y >= 0`;
/// - `rows == src.h` and `row_bytes == src.w * 4`;
/// - `src_offset == src.y * src_stride + src.x * 4`;
/// - the source rectangle lies within the source frame and the destination
///   rectangle (`dst_x`, `dst_y`, `src.w`, `src.h`) lies within the destination
///   buffer (`dst_x * 4 + row_bytes <= dst_stride`, and the last row ends within
///   the destination slice).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlitOp {
    /// Source frame selector.
    pub source: BlitSource,
    /// Byte offset of the first source pixel (`src.x`, `src.y`).
    pub src_offset: usize,
    /// Source row stride in bytes.
    pub src_stride: u32,
    /// Source rectangle in source pixels.
    pub src: Rect,
    /// Destination x in destination-buffer pixels.
    pub dst_x: u32,
    /// Destination y in destination-buffer pixels.
    pub dst_y: u32,
    /// Destination row stride in bytes.
    pub dst_stride: u32,
    /// Number of rows to copy (`== src.h`).
    pub rows: u32,
    /// Bytes per row (`== src.w * 4`).
    pub row_bytes: u32,
    /// Optional rounded-corner hint for the destination rectangle.
    pub corners: Option<CornerClip>,
}

/// Frames available to the present backend for the duration of one present.
#[derive(Debug, Clone)]
pub struct FrameSet {
    master: SharedFrame,
    caches: Vec<(SurfaceId, SharedFrame)>,
}

impl FrameSet {
    /// Creates a frame set from the master frame and cached window frames.
    #[must_use]
    pub fn new(master: SharedFrame, caches: Vec<(SurfaceId, SharedFrame)>) -> Self {
        Self { master, caches }
    }

    /// The master framebuffer frame.
    #[must_use]
    pub fn master(&self) -> &SharedFrame {
        &self.master
    }

    /// Looks up the frame for a blit source. Window caches are matched by
    /// surface id; `None` when the source is not part of this set.
    #[must_use]
    pub fn source(&self, source: BlitSource) -> Option<&SharedFrame> {
        match source {
            BlitSource::Master => Some(&self.master),
            BlitSource::Window(surface) => self
                .caches
                .iter()
                .find(|(cached, _)| *cached == surface)
                .map(|(_, frame)| frame),
        }
    }
}

/// Blit plan for one visible surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceBlits {
    /// Target surface.
    pub surface: SurfaceId,
    /// Ops sorted by destination `(y, x)`; coverage is bounded by damage,
    /// expose, cache fills and the surface's visible region. Master ops cover
    /// only visible pixels; cache-fill ops cover only occluded pixels.
    pub ops: Vec<BlitOp>,
    /// `true` when the surface was exposed and `ops` cover its whole buffer
    /// with a complete valid frame: the backend may clear the background
    /// before applying `ops`. Partial exposes keep `clears` false so existing
    /// pixels are not replaced with black holes.
    pub clears: bool,
}

/// Plans blits for all visible surfaces of `layout`.
///
/// For every placement (and the Mac desktop surface, when present) whose
/// destination buffer exists and is non-empty:
/// - Master ops cover `(damage ∪ expose rects) ∩ visible_fb_region(surface)`,
///   clipped to the surface framebuffer rectangle, the master framebuffer
///   bounds and the destination surface size. Source rectangles are in master
///   coordinates; destination coordinates are local to the surface buffer
///   (`master - fb_rect.origin`).
/// - Cache-fill ops copy from [`BlitSource::Window`] for each cache-fill
///   region clipped to the same bounds, minus master-covered pixels and minus
///   the surface's currently visible region: cache fills cover only occluded
///   (non-visible) pixels, while the master frame always wins on visible
///   pixels. Cache ops are disjoint from master ops and from each other.
/// - `clears` is `true` only when the surface appears in `expose` and the
///   resulting ops cover the whole destination buffer (a complete valid
///   frame); incomplete exposes leave it `false`.
///
/// At most [`MAX_DAMAGE_RECTS`] ops are emitted per surface; cache fills are
/// dropped first when the budget is exhausted. Master ops are pairwise disjoint
/// when they fit the budget and may overlap each other (same source, idempotent
/// copy) otherwise. Ops are sorted by `(dst_y, dst_x)` and surfaces by surface
/// id ascending. Surfaces without any op and without `clears` are omitted.
/// `dst_size_of` returning `None` skips the surface.
#[must_use]
pub fn plan_blits(
    layout: &Layout,
    damage: &DamageRegion,
    master_dims: (u16, u16),
    dst_size_of: &dyn Fn(SurfaceId) -> Option<(u32, u32)>,
    expose: &[(SurfaceId, Rect)],
    cache_fills: &[(SurfaceId, &DamageRegion)],
) -> Vec<SurfaceBlits> {
    let context = PlanContext {
        layout,
        damage,
        master_dims,
        expose,
        cache_fills,
    };
    let mut surfaces: Vec<(SurfaceId, Rect)> = layout
        .placements
        .iter()
        .map(|placement| (placement.surface, placement.fb_rect))
        .collect();
    if let Some(mac) = &layout.mac_desktop {
        surfaces.push((mac.surface, mac.fb_rect));
    }
    surfaces.sort_by_key(|(surface, _)| *surface);
    surfaces.dedup_by_key(|(surface, _)| *surface);
    let mut plan = Vec::new();
    for (surface, fb_rect) in surfaces {
        let Some(dst_size) = dst_size_of(surface) else {
            continue;
        };
        if let Some(blits) = context.plan_surface(surface, fb_rect, dst_size) {
            plan.push(blits);
        }
    }
    plan
}

struct PlanContext<'a, 'b> {
    layout: &'a Layout,
    damage: &'a DamageRegion,
    master_dims: (u16, u16),
    expose: &'a [(SurfaceId, Rect)],
    cache_fills: &'a [(SurfaceId, &'b DamageRegion)],
}

impl PlanContext<'_, '_> {
    fn plan_surface(
        &self,
        surface: SurfaceId,
        fb_rect: Rect,
        dst_size: (u32, u32),
    ) -> Option<SurfaceBlits> {
        let (dst_w, dst_h) = dst_size;
        if dst_w == 0 || dst_h == 0 || fb_rect.is_empty() {
            return None;
        }
        let dst_stride = dst_w.checked_mul(4)?;
        let master_bounds = Rect::new(
            0,
            0,
            i32::from(self.master_dims.0),
            i32::from(self.master_dims.1),
        );
        let master_stride = u32::from(self.master_dims.0).checked_mul(4)?;
        let dst_bounds = Rect::new(
            fb_rect.x,
            fb_rect.y,
            i32::try_from(dst_w).unwrap_or(i32::MAX),
            i32::try_from(dst_h).unwrap_or(i32::MAX),
        );
        let allowed = fb_rect.intersection(master_bounds).intersection(dst_bounds);
        if allowed.is_empty() {
            return None;
        }
        let visible = visible_fb_region(self.layout, surface);
        let visible_allowed = visible.clipped(allowed);

        let mut clears_requested = false;
        let mut exposed = DamageRegion::empty();
        for &(exposed_surface, rect) in self.expose {
            if exposed_surface == surface {
                clears_requested = true;
                exposed.add(rect);
            }
        }
        let master_source = self.damage.union(&exposed);
        let master_region = intersect_regions(&master_source, &visible_allowed, MAX_DAMAGE_RECTS);
        let (disjoint, complete) = disjoint_bounded(master_region.rects(), MAX_DAMAGE_RECTS);
        let master_rects = if complete {
            disjoint
        } else {
            master_region.rects().to_vec()
        };
        let mut ops = Vec::with_capacity(MAX_DAMAGE_RECTS);
        let mut master_covered = Vec::with_capacity(master_rects.len());
        for rect in master_rects {
            if let Some(op) = make_master_op(rect, fb_rect, master_stride, dst_stride) {
                master_covered.push(rect);
                ops.push(op);
            }
        }

        let budget = MAX_DAMAGE_RECTS.saturating_sub(ops.len());
        if budget > 0 {
            let mut pieces: Vec<Rect> = Vec::new();
            for &(fill_surface, region) in self.cache_fills {
                if fill_surface != surface {
                    continue;
                }
                for &rect in region.rects() {
                    let clipped = rect.intersection(allowed);
                    if !clipped.is_empty() {
                        pieces.push(clipped);
                    }
                }
            }
            if !pieces.is_empty() {
                merge_rects_exact(&mut pieces, MAX_DAMAGE_RECTS);
                let mut covered = DamageRegion::empty();
                for &rect in &master_covered {
                    covered.add(rect);
                }
                for &cut in covered.rects() {
                    if pieces.is_empty() {
                        break;
                    }
                    subtract_rects_exact(&mut pieces, cut, MAX_DAMAGE_RECTS);
                }
                // Cache fills may only paint pixels that are currently hidden
                // behind another surface. Visible pixels always come from the
                // master frame (damage or expose), never from stale cache data.
                for &cut in visible_allowed.rects() {
                    if pieces.is_empty() {
                        break;
                    }
                    subtract_rects_exact(&mut pieces, cut, MAX_DAMAGE_RECTS);
                }
                // Excess cache pieces are dropped deterministically (under-fill
                // is safe); the result stays pairwise disjoint.
                let (emitted, _) = disjoint_bounded(&pieces, budget);
                for rect in emitted {
                    if let Some(op) = make_window_op(surface, rect, fb_rect, dst_stride) {
                        ops.push(op);
                    }
                }
            }
        }

        let clears = clears_requested && ops_cover_surface(&ops, fb_rect, dst_size);
        if ops.is_empty() && !clears {
            return None;
        }
        sort_ops(&mut ops);
        Some(SurfaceBlits {
            surface,
            ops,
            clears,
        })
    }
}

/// Whether `ops` cover the entire destination buffer (a complete valid frame
/// for `fb_rect`).
fn ops_cover_surface(ops: &[BlitOp], fb_rect: Rect, dst_size: (u32, u32)) -> bool {
    let (Ok(width), Ok(height)) = (u32::try_from(fb_rect.w), u32::try_from(fb_rect.h)) else {
        return false;
    };
    if width == 0 || height == 0 || width != dst_size.0 || height != dst_size.1 {
        return false;
    }
    let bounds = Rect::new(0, 0, fb_rect.w, fb_rect.h);
    let mut rects = Vec::with_capacity(ops.len());
    for op in ops {
        let (Ok(px), Ok(py)) = (i32::try_from(op.dst_x), i32::try_from(op.dst_y)) else {
            return false;
        };
        let (Ok(pw), Ok(rows)) = (i32::try_from(op.row_bytes / 4), i32::try_from(op.rows)) else {
            return false;
        };
        let rect = Rect::new(px, py, pw, rows).intersection(bounds);
        if !rect.is_empty() {
            rects.push(rect);
        }
    }
    covered_area(&rects, bounds) == bounds.area()
}

/// Exact union area of `rects` inside `bounds` by coordinate compression.
fn covered_area(rects: &[Rect], bounds: Rect) -> i64 {
    if bounds.is_empty() || rects.is_empty() {
        return 0;
    }
    let mut xs = vec![bounds.x, bounds.right()];
    let mut ys = vec![bounds.y, bounds.bottom()];
    for rect in rects {
        let clipped = rect.intersection(bounds);
        if clipped.is_empty() {
            continue;
        }
        xs.push(clipped.x);
        xs.push(clipped.right());
        ys.push(clipped.y);
        ys.push(clipped.bottom());
    }
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();
    let mut area = 0_i64;
    for pair_x in xs.windows(2) {
        let (x0, x1) = (pair_x[0], pair_x[1]);
        if x1 <= x0 {
            continue;
        }
        for pair_y in ys.windows(2) {
            let (y0, y1) = (pair_y[0], pair_y[1]);
            if y1 <= y0 {
                continue;
            }
            let covered = rects.iter().any(|rect| {
                rect.x <= x0 && x1 <= rect.right() && rect.y <= y0 && y1 <= rect.bottom()
            });
            if covered {
                area = area.saturating_add(i64::from(x1 - x0).saturating_mul(i64::from(y1 - y0)));
            }
        }
    }
    area
}

fn make_master_op(
    rect: Rect,
    fb_rect: Rect,
    master_stride: u32,
    dst_stride: u32,
) -> Option<BlitOp> {
    let dst_x = u32::try_from(i64::from(rect.x) - i64::from(fb_rect.x)).ok()?;
    let dst_y = u32::try_from(i64::from(rect.y) - i64::from(fb_rect.y)).ok()?;
    let src_x = u32::try_from(rect.x).ok()?;
    let src_y = u32::try_from(rect.y).ok()?;
    let width = u32::try_from(rect.w).ok()?;
    let height = u32::try_from(rect.h).ok()?;
    let row_bytes = width.checked_mul(4)?;
    if u64::from(src_x)
        .checked_mul(4)?
        .checked_add(u64::from(row_bytes))?
        > u64::from(master_stride)
    {
        return None;
    }
    if u64::from(dst_x)
        .checked_mul(4)?
        .checked_add(u64::from(row_bytes))?
        > u64::from(dst_stride)
    {
        return None;
    }
    let src_offset = u64::from(src_y)
        .checked_mul(u64::from(master_stride))?
        .checked_add(u64::from(src_x).checked_mul(4)?)?;
    Some(BlitOp {
        source: BlitSource::Master,
        src_offset: usize::try_from(src_offset).ok()?,
        src_stride: master_stride,
        src: rect,
        dst_x,
        dst_y,
        dst_stride,
        rows: height,
        row_bytes,
        corners: None,
    })
}

fn make_window_op(
    surface: SurfaceId,
    rect: Rect,
    fb_rect: Rect,
    dst_stride: u32,
) -> Option<BlitOp> {
    let local_x = u32::try_from(i64::from(rect.x) - i64::from(fb_rect.x)).ok()?;
    let local_y = u32::try_from(i64::from(rect.y) - i64::from(fb_rect.y)).ok()?;
    let frame_width = u32::try_from(fb_rect.w).ok()?;
    let frame_height = u32::try_from(fb_rect.h).ok()?;
    let width = u32::try_from(rect.w).ok()?;
    let height = u32::try_from(rect.h).ok()?;
    let row_bytes = width.checked_mul(4)?;
    let src_stride = frame_width.checked_mul(4)?;
    if local_x.checked_add(width)? > frame_width || local_y.checked_add(height)? > frame_height {
        return None;
    }
    if local_x.checked_mul(4)?.checked_add(row_bytes)? > src_stride {
        return None;
    }
    if local_x.checked_mul(4)?.checked_add(row_bytes)? > dst_stride {
        return None;
    }
    let src_offset = u64::from(local_y)
        .checked_mul(u64::from(src_stride))?
        .checked_add(u64::from(local_x).checked_mul(4)?)?;
    Some(BlitOp {
        source: BlitSource::Window(surface),
        src_offset: usize::try_from(src_offset).ok()?,
        src_stride,
        src: Rect::new(
            i32::try_from(local_x).ok()?,
            i32::try_from(local_y).ok()?,
            rect.w,
            rect.h,
        ),
        dst_x: local_x,
        dst_y: local_y,
        dst_stride,
        rows: height,
        row_bytes,
        corners: None,
    })
}

fn sort_ops(ops: &mut [BlitOp]) {
    ops.sort_by_key(|op| {
        let source = match op.source {
            BlitSource::Master => (0_u8, 0_u64),
            BlitSource::Window(surface) => (1_u8, surface),
        };
        (
            op.dst_y,
            op.dst_x,
            op.row_bytes,
            op.rows,
            op.src.x,
            op.src.y,
            source,
        )
    });
}

/// Splits `rect` around `cut`, returning the uncovered pieces in a
/// deterministic order.
fn split_rect(rect: Rect, cut: Rect) -> Vec<Rect> {
    let overlap = rect.intersection(cut);
    if overlap.is_empty() {
        return vec![rect];
    }
    let mut pieces = Vec::with_capacity(4);
    if overlap.y > rect.y {
        pieces.push(Rect::new(rect.x, rect.y, rect.w, overlap.y - rect.y));
    }
    if overlap.bottom() < rect.bottom() {
        pieces.push(Rect::new(
            rect.x,
            overlap.bottom(),
            rect.w,
            rect.bottom() - overlap.bottom(),
        ));
    }
    if overlap.x > rect.x {
        pieces.push(Rect::new(rect.x, overlap.y, overlap.x - rect.x, overlap.h));
    }
    if overlap.right() < rect.right() {
        pieces.push(Rect::new(
            overlap.right(),
            overlap.y,
            rect.right() - overlap.right(),
            overlap.h,
        ));
    }
    pieces
}

/// Turns `rects` into pairwise-disjoint rectangles in order, stopping once
/// `limit` pieces are produced. The second value is `true` when the result
/// covers every input pixel.
fn disjoint_bounded(rects: &[Rect], limit: usize) -> (Vec<Rect>, bool) {
    let mut emitted: Vec<Rect> = Vec::new();
    for &rect in rects {
        if rect.is_empty() {
            continue;
        }
        let mut remaining = vec![rect];
        for &previous in &emitted {
            if remaining.is_empty() {
                break;
            }
            let mut next = Vec::new();
            for piece in remaining {
                next.extend(split_rect(piece, previous));
            }
            remaining = next;
        }
        for piece in remaining {
            if piece.is_empty() {
                continue;
            }
            if emitted.len() >= limit {
                return (emitted, false);
            }
            emitted.push(piece);
        }
    }
    (emitted, true)
}

/// Bounding box of the damage region in master coordinates, or `None` when the
/// region is empty.
#[must_use]
pub fn damage_bounds(region: &DamageRegion) -> Option<Rect> {
    let mut bounds: Option<Rect> = None;
    for &rect in region.rects() {
        bounds = Some(match bounds {
            Some(current) => current.union_bounds(rect),
            None => rect,
        });
    }
    bounds
}

/// Checks that `op` is structurally valid and within the source and destination
/// slices, without copying anything.
///
/// Present backends can call this before [`copy_blit`] to validate a plan in
/// release builds.
#[must_use]
pub fn blit_in_bounds(op: &BlitOp, source_len: usize, dest_len: usize) -> bool {
    checked_blit_geometry(op, source_len, dest_len).is_some()
}

/// Copies one blit operation from `source` into `dest`.
///
/// The operation is validated first: if any structural invariant is violated or
/// any source/destination range (including stride arithmetic) would fall outside
/// the slices, the call returns without modifying `dest` and never panics. When
/// `op.corners` is set, the copied destination rectangle is masked: pixels
/// outside the rounded corner become zero and partially covered edge pixels are
/// scaled by their coverage.
pub fn copy_blit(op: &BlitOp, source: &[u8], dest: &mut [u8]) {
    let Some(geometry) = checked_blit_geometry(op, source.len(), dest.len()) else {
        return;
    };
    for row in 0..geometry.rows {
        let (Some(src_row_offset), Some(dst_row_offset)) = (
            row.checked_mul(geometry.src_stride),
            row.checked_mul(geometry.dst_stride),
        ) else {
            return;
        };
        let (Some(src_start), Some(dst_start)) = (
            geometry.src_start.checked_add(src_row_offset),
            geometry.dst_start.checked_add(dst_row_offset),
        ) else {
            return;
        };
        let (Some(src_end), Some(dst_end)) = (
            src_start.checked_add(geometry.row_bytes),
            dst_start.checked_add(geometry.row_bytes),
        ) else {
            return;
        };
        let (Some(src_row), Some(dst_row)) = (
            source.get(src_start..src_end),
            dest.get_mut(dst_start..dst_end),
        ) else {
            return;
        };
        dst_row.copy_from_slice(src_row);
    }
    if let Some(corners) = op.corners {
        mask_destination_rect(dest, op, geometry, corners);
    }
}

struct BlitGeometry {
    src_start: usize,
    dst_start: usize,
    src_stride: usize,
    dst_stride: usize,
    row_bytes: usize,
    rows: usize,
}

fn checked_blit_geometry(op: &BlitOp, source_len: usize, dest_len: usize) -> Option<BlitGeometry> {
    let src = op.src;
    if src.w <= 0 || src.h <= 0 || src.x < 0 || src.y < 0 {
        return None;
    }
    if op.rows == 0 || op.row_bytes == 0 {
        return None;
    }
    let width = u32::try_from(src.w).ok()?;
    let height = u32::try_from(src.h).ok()?;
    if op.rows != height || op.row_bytes != width.checked_mul(4)? {
        return None;
    }
    let src_stride = usize::try_from(op.src_stride).ok()?;
    let dst_stride = usize::try_from(op.dst_stride).ok()?;
    let height_usize = usize::try_from(height).ok()?;
    let src_x = usize::try_from(src.x).ok()?;
    let src_y = usize::try_from(src.y).ok()?;
    let row_bytes = usize::try_from(op.row_bytes).ok()?;
    let rows = usize::try_from(op.rows).ok()?;

    // Structural invariants: offsets match the rectangle and strides are wide
    // enough for a whole row at the rectangle's column.
    let expected_offset = src_y
        .checked_mul(src_stride)?
        .checked_add(src_x.checked_mul(4)?)?;
    if op.src_offset != expected_offset {
        return None;
    }
    let src_col = src_x.checked_mul(4)?;
    if src_col.checked_add(row_bytes)? > src_stride {
        return None;
    }
    let dst_x = usize::try_from(op.dst_x).ok()?;
    let dst_y = usize::try_from(op.dst_y).ok()?;
    let dst_col = dst_x.checked_mul(4)?;
    if dst_col.checked_add(row_bytes)? > dst_stride {
        return None;
    }

    // Slice bounds for the full rectangle.
    let src_end = rows
        .checked_sub(1)?
        .checked_mul(src_stride)?
        .checked_add(op.src_offset)?
        .checked_add(row_bytes)?;
    if src_end > source_len {
        return None;
    }
    let dst_start = dst_y.checked_mul(dst_stride)?.checked_add(dst_col)?;
    let dst_end = rows
        .checked_sub(1)?
        .checked_mul(dst_stride)?
        .checked_add(dst_start)?
        .checked_add(row_bytes)?;
    if dst_end > dest_len {
        return None;
    }
    Some(BlitGeometry {
        src_start: op.src_offset,
        dst_start,
        src_stride,
        dst_stride,
        row_bytes,
        rows: height_usize,
    })
}

fn mask_destination_rect(
    dest: &mut [u8],
    op: &BlitOp,
    geometry: BlitGeometry,
    corners: CornerClip,
) {
    let (Ok(width), Ok(height)) = (u32::try_from(op.src.w), u32::try_from(op.src.h)) else {
        return;
    };
    let mask = corner_mask(width, height, corners);
    if mask.len() != geometry.rows.saturating_mul(geometry.row_bytes / 4) {
        return;
    }
    let row_pixels = geometry.row_bytes / 4;
    for row in 0..geometry.rows {
        let Some(dst_start) = geometry
            .dst_start
            .checked_add(row.saturating_mul(geometry.dst_stride))
        else {
            return;
        };
        for column in 0..row_pixels {
            let Some(&coverage) = mask.get(row * row_pixels + column) else {
                return;
            };
            if coverage == 255 {
                continue;
            }
            let Some(base) = dst_start.checked_add(column * 4) else {
                return;
            };
            let Some(pixel) = dest.get_mut(base..base + 4) else {
                return;
            };
            if coverage == 0 {
                pixel.fill(0);
            } else {
                for byte in pixel.iter_mut() {
                    *byte = scale_coverage(*byte, coverage);
                }
            }
        }
    }
}

fn scale_coverage(value: u8, coverage: u8) -> u8 {
    let scaled = (u16::from(value) * u16::from(coverage) + 127) / 255;
    #[expect(clippy::cast_possible_truncation, reason = "value is at most 255")]
    {
        scaled as u8
    }
}
