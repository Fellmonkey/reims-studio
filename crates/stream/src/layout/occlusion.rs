//! Occlusion cache: window-owned pixels with `clean` / `pending_clean` semantics.
//!
//! Each cached window keeps two full-size frames: a confirmed `clean` frame that
//! is only ever written on promotion (`confirm`) and handed out by
//! [`OcclusionCache::fill_ops`], and a private working frame that receives
//! pixels on [`OcclusionCache::capture`]. Unconfirmed captures therefore can
//! never contaminate the clean frame, even if they are invalidated later (the
//! stale-pixel failure mode where a frame taken before the window list caught
//! up would otherwise be baked into the covered window).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use super::region::{disjoint_rects, intersect_regions, region_from_rects};
use crate::blit::{BlitOp, BlitSource};
use crate::damage::{DamageRegion, MAX_DAMAGE_RECTS};
use crate::types::{FrameBuffer, MAX_FB_BYTES, Rect, app_surface_id};

/// Maximum pending capture batches kept per window before the oldest is dropped.
const MAX_PENDING_BATCHES: usize = 16;

/// Capacity and timing limits for an [`OcclusionCache`].
///
/// Byte limits are charged against `width * height * 4` per cached window; an
/// entry internally keeps a confirmed frame and a private working frame, so
/// peak heap use is at most twice the charged total.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheLimits {
    /// Maximum number of cached windows (LRU eviction beyond it): default `8`.
    pub max_cached_windows: usize,
    /// Per-window frame-byte ceiling: default `5120 * 2160 * 4`.
    pub max_window_bytes: usize,
    /// Total cached frame bytes across windows: default `128 MiB`.
    pub max_total_bytes: usize,
    /// Settle window after a stack change, in milliseconds: default `250`.
    pub settle_ms: u64,
}

impl Default for CacheLimits {
    fn default() -> Self {
        Self {
            max_cached_windows: 8,
            max_window_bytes: MAX_FB_BYTES,
            max_total_bytes: 128 * 1024 * 1024,
            settle_ms: 250,
        }
    }
}

/// Sampling policy derived from how recently the window stack changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SamplePolicy {
    /// The stack has been stable for at least `settle_ms`: the visible part of
    /// a frame may become clean (through `pending_clean` + confirmation).
    Settled,
    /// The stack changed less than `settle_ms` ago: new pixels go to
    /// `pending_clean` only (an existing `clean` region is preserved).
    PendingOnly,
}

#[derive(Debug)]
struct PendingBatch {
    region: DamageRegion,
    generation: u64,
    sampled_after: u64,
}

#[derive(Debug)]
struct CacheEntry {
    frame_rect: Rect,
    width: u16,
    height: u16,
    /// Confirmed window pixels; shared with callers of `fill_ops`.
    clean_buf: Arc<Mutex<FrameBuffer>>,
    /// Private working frame written by `capture`, copied into `clean_buf` on
    /// promotion.
    working_buf: FrameBuffer,
    /// Master-coordinate region of confirmed pixels.
    clean: DamageRegion,
    /// Unconfirmed capture batches awaiting a newer snapshot sequence.
    pending: Vec<PendingBatch>,
    /// Frame bytes charged against the cache limits (`width * height * 4`).
    bytes: usize,
    last_used: u64,
}

/// Per-window occlusion cache implementing the `clean` / `pending_clean` model.
///
/// `capture` never writes to `clean` directly: it copies visible pixels into a
/// window-local working frame and records them as pending. `confirm` promotes
/// pending regions to `clean` only when a snapshot with a strictly greater
/// sequence number arrives for the same stack generation, copying their pixels
/// into the clean frame at that moment. A stack change invalidates all pending
/// regions but keeps `clean`; geometry changes, `invalidate`, eviction and TTL
/// free the whole entry. Damage regions are subtracted from `clean` and
/// pending captures through [`OcclusionCache::invalidate_region`], and
/// [`OcclusionCache::invalidate_pending`] drops pending captures after a
/// cover/geometry change, and [`OcclusionCache::invalidate_window_region`]
/// subtracts damage from a single window without affecting the others.
#[derive(Debug)]
pub struct OcclusionCache {
    limits: CacheLimits,
    generation: u64,
    stack_changed_ms: u64,
    last_stack: Vec<u32>,
    entries: BTreeMap<u32, CacheEntry>,
    total_bytes: usize,
    use_counter: u64,
}

impl OcclusionCache {
    /// Creates an empty cache with the given limits.
    #[must_use]
    pub fn new(limits: CacheLimits) -> Self {
        Self {
            limits,
            generation: 0,
            stack_changed_ms: 0,
            last_stack: Vec::new(),
            entries: BTreeMap::new(),
            total_bytes: 0,
            use_counter: 0,
        }
    }

    /// Observes a new window-list snapshot given by its ordered window ids
    /// (`z` order and membership of the filtered tree).
    ///
    /// Returns `true` when the stack changed: the generation is incremented,
    /// `stack_changed_ms` becomes `now_ms` and every window's `pending_clean`
    /// batches are invalidated. `clean` regions are preserved.
    pub fn observe_stack(&mut self, ordered_ids: &[u32], now_ms: u64) -> bool {
        if self.last_stack.as_slice() == ordered_ids {
            return false;
        }
        self.generation = self.generation.saturating_add(1);
        self.stack_changed_ms = now_ms;
        self.last_stack = ordered_ids.to_vec();
        for entry in self.entries.values_mut() {
            entry.pending.clear();
        }
        true
    }

    /// Drops every pending capture batch without touching confirmed `clean`
    /// regions. Used when the stack composition is unchanged by id but a
    /// window moved, resized or changed visibility, so captures sampled before
    /// the list update could contain pixels of another window.
    pub fn invalidate_pending(&mut self) {
        self.generation = self.generation.saturating_add(1);
        for entry in self.entries.values_mut() {
            entry.pending.clear();
        }
    }

    /// Current stack generation (incremented on every observed stack change).
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns the sampling policy at `now_ms`.
    #[must_use]
    pub fn policy(&self, now_ms: u64) -> SamplePolicy {
        if now_ms.saturating_sub(self.stack_changed_ms) >= self.limits.settle_ms {
            SamplePolicy::Settled
        } else {
            SamplePolicy::PendingOnly
        }
    }

    /// Captures pixels of window `id` from the master framebuffer.
    ///
    /// `frame_rect` is the window area in master pixels; the cache buffer has
    /// exactly its dimensions. Only `visible_in_frame` (master coordinates,
    /// clipped to `frame_rect` and the master framebuffer) is copied into the
    /// window's working frame and recorded in `pending_clean` with the current
    /// generation and `sampled_after_snapshot = snapshot_seq`. `clean` is never
    /// written here.
    ///
    /// The frame is ignored when its size exceeds `max_window_bytes` or
    /// `max_total_bytes`, does not fit [`FrameBuffer`] dimensions, or when there
    /// is no existing entry and nothing visible to capture. A geometry change
    /// for an existing entry invalidates the old entry first. Capturing a new
    /// entry evicts least-recently-used entries until it fits the limits.
    pub fn capture(
        &mut self,
        id: u32,
        frame_rect: Rect,
        visible_in_frame: &DamageRegion,
        master: &FrameBuffer,
        snapshot_seq: u64,
        now_ms: u64,
    ) {
        // Policy is queried by the engine through `policy`; capture itself
        // always records into pending_clean and never into clean.
        let _ = now_ms;
        let Some((width, height, bytes)) = frame_buffer_shape(frame_rect, &self.limits) else {
            return;
        };
        let master_bounds = Rect::new(0, 0, i32::from(master.width), i32::from(master.height));
        let clipped = visible_in_frame.clipped(frame_rect).clipped(master_bounds);
        if let Some(existing) = self.entries.get(&id)
            && (existing.frame_rect != frame_rect
                || existing.width != width
                || existing.height != height)
        {
            self.invalidate(id);
        }
        let exists = self.entries.contains_key(&id);
        if !exists && clipped.is_empty() {
            return;
        }
        if !exists {
            while self.entries.len() >= self.limits.max_cached_windows
                || self.total_bytes.saturating_add(bytes) > self.limits.max_total_bytes
            {
                if !self.evict_lru() {
                    return;
                }
            }
            self.use_counter = self.use_counter.wrapping_add(1);
            let entry = CacheEntry {
                frame_rect,
                width,
                height,
                clean_buf: Arc::new(Mutex::new(FrameBuffer::new(width, height))),
                working_buf: FrameBuffer::new(width, height),
                clean: DamageRegion::empty(),
                pending: Vec::new(),
                bytes,
                last_used: self.use_counter,
            };
            self.total_bytes = self.total_bytes.saturating_add(bytes);
            self.entries.insert(id, entry);
        }
        self.use_counter = self.use_counter.wrapping_add(1);
        let last_used = self.use_counter;
        let generation = self.generation;
        let Some(entry) = self.entries.get_mut(&id) else {
            return;
        };
        entry.last_used = last_used;
        let frame_width = usize::from(entry.width);
        let frame_height = usize::from(entry.height);
        let stride = match frame_width.checked_mul(4) {
            Some(stride) => stride,
            None => return,
        };
        for &rect in clipped.rects() {
            let Some((local_x, local_y, rw, rh)) = local_pixel(rect, frame_rect) else {
                continue;
            };
            if !fits_in_frame(local_x, local_y, rw, rh, frame_width, frame_height) {
                continue;
            }
            let (Ok(src_x), Ok(src_y)) = (usize::try_from(rect.x), usize::try_from(rect.y)) else {
                continue;
            };
            let master_stride = usize::try_from(master.stride()).unwrap_or(0);
            let _ = copy_region(
                master.pixels(),
                master_stride,
                src_x,
                src_y,
                entry.working_buf.pixels_mut(),
                stride,
                local_x,
                local_y,
                rw,
                rh,
            );
        }
        if clipped.is_empty() {
            return;
        }
        entry.pending.retain(|batch| batch.generation == generation);
        if let Some(batch) = entry
            .pending
            .iter_mut()
            .find(|batch| batch.sampled_after == snapshot_seq)
        {
            let mut rects: Vec<Rect> = batch.region.rects().to_vec();
            rects.extend_from_slice(clipped.rects());
            batch.region = region_from_rects(&mut rects, MAX_DAMAGE_RECTS);
        } else {
            if entry.pending.len() >= MAX_PENDING_BATCHES {
                entry.pending.remove(0);
            }
            entry.pending.push(PendingBatch {
                region: clipped,
                generation,
                sampled_after: snapshot_seq,
            });
        }
    }

    /// Confirms pending pixels against a window-list snapshot with sequence
    /// number `snapshot_seq`.
    ///
    /// A pending batch is promoted to `clean` only when its generation equals
    /// the current generation and `snapshot_seq` is strictly greater than the
    /// sequence it was sampled after; promoted pixels are copied from the
    /// working frame into the clean frame and merged into `clean_region`
    /// (exact merges, at most 16 rectangles). Batches from stale generations are
    /// dropped without promotion. Returns the ids of windows whose `clean`
    /// region gained pixels, in ascending id order.
    pub fn confirm(&mut self, snapshot_seq: u64, _now_ms: u64) -> Vec<u32> {
        let generation = self.generation;
        let mut promoted_ids = Vec::new();
        for (&id, entry) in &mut self.entries {
            let CacheEntry {
                frame_rect,
                width,
                height,
                clean_buf,
                working_buf,
                clean,
                pending,
                ..
            } = entry;
            let batches = std::mem::take(pending);
            let mut kept = Vec::new();
            let mut eligible: Vec<Rect> = Vec::new();
            for batch in batches {
                if batch.generation != generation {
                    continue;
                }
                if snapshot_seq > batch.sampled_after {
                    eligible.extend_from_slice(batch.region.rects());
                } else {
                    kept.push(batch);
                }
            }
            if eligible.is_empty() {
                *pending = kept;
                continue;
            }
            let frame_width = usize::from(*width);
            let frame_height = usize::from(*height);
            let Some(stride) = frame_width.checked_mul(4) else {
                *pending = kept;
                continue;
            };
            let Ok(mut clean_guard) = clean_buf.lock() else {
                *pending = kept;
                continue;
            };
            let mut copied = Vec::new();
            for rect in eligible {
                let Some((local_x, local_y, rw, rh)) = local_pixel(rect, *frame_rect) else {
                    continue;
                };
                if !fits_in_frame(local_x, local_y, rw, rh, frame_width, frame_height) {
                    continue;
                }
                if copy_region(
                    working_buf.pixels(),
                    stride,
                    local_x,
                    local_y,
                    clean_guard.pixels_mut(),
                    stride,
                    local_x,
                    local_y,
                    rw,
                    rh,
                ) {
                    copied.push(rect);
                }
            }
            *pending = kept;
            if copied.is_empty() {
                continue;
            }
            let mut rects: Vec<Rect> = clean.rects().to_vec();
            rects.extend(copied);
            *clean = region_from_rects(&mut rects, MAX_DAMAGE_RECTS);
            promoted_ids.push(id);
        }
        promoted_ids
    }

    /// Invalidates window `id`: discards its clean and pending regions and its
    /// frames (geometry/size changed, hidden, or evicted).
    pub fn invalidate(&mut self, id: u32) {
        if let Some(entry) = self.entries.remove(&id) {
            self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
        }
    }

    /// Subtracts `damage` (master coordinates) from cached window `id`'s
    /// confirmed `clean` region and pending capture batches, leaving every
    /// other cached window untouched.
    ///
    /// Pixels that may have changed on screen can therefore never be served
    /// from this window's cache until a later capture and confirmation.
    /// Subtracting is exact while the remainder fits the region budget and
    /// under-approximates (drops excess pieces) otherwise, so it never keeps a
    /// damaged pixel. No-op when `id` is not cached or `damage` is empty.
    pub fn invalidate_window_region(&mut self, id: u32, damage: &DamageRegion) {
        if damage.is_empty() {
            return;
        }
        let Some(entry) = self.entries.get_mut(&id) else {
            return;
        };
        let mut clean = entry.clean.clone();
        for &rect in damage.rects() {
            if clean.is_empty() {
                break;
            }
            clean = clean.subtract(rect);
        }
        entry.clean = clean;
        let mut kept = Vec::with_capacity(entry.pending.len());
        for mut batch in std::mem::take(&mut entry.pending) {
            for &rect in damage.rects() {
                if batch.region.is_empty() {
                    break;
                }
                batch.region = batch.region.subtract(rect);
            }
            if !batch.region.is_empty() {
                kept.push(batch);
            }
        }
        entry.pending = kept;
    }

    /// Subtracts `damage` (master coordinates) from every cached window's
    /// confirmed `clean` region and from every pending capture batch by
    /// calling [`OcclusionCache::invalidate_window_region`] for each entry.
    pub fn invalidate_region(&mut self, damage: &DamageRegion) {
        if damage.is_empty() {
            return;
        }
        let ids: Vec<u32> = self.entries.keys().copied().collect();
        for id in ids {
            self.invalidate_window_region(id, damage);
        }
    }

    /// Shared confirmed frame for window `id`, for present backends that need
    /// to blit cached pixels (`BlitSource::Window`) alongside the master frame.
    #[must_use]
    pub fn frame(&self, id: u32) -> Option<Arc<Mutex<FrameBuffer>>> {
        self.entries
            .get(&id)
            .map(|entry| Arc::clone(&entry.clean_buf))
    }

    /// Region known to contain only window `id`'s own confirmed pixels, or
    /// `None` when the window is not cached.
    #[must_use]
    pub fn clean_region(&self, id: u32) -> Option<&DamageRegion> {
        self.entries.get(&id).map(|entry| &entry.clean)
    }

    /// Number of pending rectangles currently awaiting confirmation for window
    /// `id` (`0` when not cached).
    #[must_use]
    pub fn pending_len(&self, id: u32) -> usize {
        self.entries.get(&id).map_or(0, |entry| {
            entry.pending.iter().map(|batch| batch.region.len()).sum()
        })
    }

    /// Builds blit ops copying `region` (master coordinates) from window `id`'s
    /// confirmed cache frame into a destination buffer whose `(0, 0)` pixel
    /// corresponds to master coordinate `dst_origin` and whose rows are
    /// `dst_stride` bytes apart.
    ///
    /// Only the parts of `region` inside `clean_region(id)` are emitted; when
    /// nothing is confirmed the op list is empty. Ops reference
    /// [`BlitSource::Window`] with `app_surface_id(id)`, are sorted by
    /// `(dst_y, dst_x)`, and never include unconfirmed pixels. Returns `None`
    /// when the window is not cached.
    #[must_use]
    pub fn fill_ops(
        &self,
        id: u32,
        region: &DamageRegion,
        dst_origin: (u32, u32),
        dst_stride: u32,
    ) -> Option<(Arc<Mutex<FrameBuffer>>, Vec<BlitOp>)> {
        let entry = self.entries.get(&id)?;
        let (Ok(origin_x), Ok(origin_y)) =
            (i32::try_from(dst_origin.0), i32::try_from(dst_origin.1))
        else {
            return Some((Arc::clone(&entry.clean_buf), Vec::new()));
        };
        let dst_min = Rect::new(origin_x, origin_y, i32::MAX - origin_x, i32::MAX - origin_y);
        let mut pieces = intersect_regions(region, &entry.clean, MAX_DAMAGE_RECTS);
        pieces = pieces.clipped(entry.frame_rect).clipped(dst_min);
        let pieces = disjoint_rects(pieces.rects(), MAX_DAMAGE_RECTS);
        let src_stride = u32::from(entry.width).checked_mul(4)?;
        let dst_stride_usize = usize::try_from(dst_stride).ok()?;
        let mut ops = Vec::with_capacity(pieces.len());
        for &rect in &pieces {
            let Some((local_x, local_y, rw, rh)) = local_pixel(rect, entry.frame_rect) else {
                continue;
            };
            if !fits_in_frame(
                local_x,
                local_y,
                rw,
                rh,
                usize::from(entry.width),
                usize::from(entry.height),
            ) {
                continue;
            }
            let dx64 = i64::from(rect.x) - i64::from(dst_origin.0);
            let dy64 = i64::from(rect.y) - i64::from(dst_origin.1);
            if dx64 < 0 || dy64 < 0 {
                continue;
            }
            let (Ok(dst_x), Ok(dst_y)) = (u32::try_from(dx64), u32::try_from(dy64)) else {
                continue;
            };
            let (Ok(rw_u32), Ok(rh_u32)) = (u32::try_from(rw), u32::try_from(rh)) else {
                continue;
            };
            let Some(row_bytes) = rw_u32.checked_mul(4) else {
                continue;
            };
            let Some(row_end) = u64::from(dst_x)
                .checked_mul(4)
                .and_then(|start| start.checked_add(u64::from(row_bytes)))
            else {
                continue;
            };
            if row_end > dst_stride_usize as u64 {
                continue;
            }
            let Some(src_offset) = (|| -> Option<usize> {
                let row = u64::try_from(local_y)
                    .ok()?
                    .checked_mul(u64::from(src_stride))?;
                let col = u64::try_from(local_x).ok()?.checked_mul(4)?;
                usize::try_from(row.checked_add(col)?).ok()
            })() else {
                continue;
            };
            let (Ok(src_x), Ok(src_y)) = (i32::try_from(local_x), i32::try_from(local_y)) else {
                continue;
            };
            ops.push(BlitOp {
                source: BlitSource::Window(app_surface_id(id)),
                src_offset,
                src_stride,
                src: Rect::new(src_x, src_y, rect.w, rect.h),
                dst_x,
                dst_y,
                dst_stride,
                rows: rh_u32,
                row_bytes,
                corners: None,
            });
        }
        ops.sort_by_key(|op| {
            (
                op.dst_y,
                op.dst_x,
                op.row_bytes,
                op.rows,
                op.src.x,
                op.src.y,
            )
        });
        Some((Arc::clone(&entry.clean_buf), ops))
    }

    fn evict_lru(&mut self) -> bool {
        let victim = self
            .entries
            .iter()
            .min_by_key(|(id, entry)| (entry.last_used, **id))
            .map(|(id, _)| *id);
        match victim {
            Some(id) => {
                self.invalidate(id);
                true
            }
            None => false,
        }
    }
}

fn frame_buffer_shape(frame_rect: Rect, limits: &CacheLimits) -> Option<(u16, u16, usize)> {
    if frame_rect.w <= 0 || frame_rect.h <= 0 {
        return None;
    }
    let width = u16::try_from(u32::try_from(frame_rect.w).ok()?).ok()?;
    let height = u16::try_from(u32::try_from(frame_rect.h).ok()?).ok()?;
    let bytes = usize::from(width)
        .checked_mul(usize::from(height))?
        .checked_mul(4)?;
    if bytes == 0 || bytes > limits.max_window_bytes || bytes > limits.max_total_bytes {
        return None;
    }
    Some((width, height, bytes))
}

fn local_pixel(rect: Rect, frame_rect: Rect) -> Option<(usize, usize, usize, usize)> {
    let local_x = i64::from(rect.x) - i64::from(frame_rect.x);
    let local_y = i64::from(rect.y) - i64::from(frame_rect.y);
    Some((
        usize::try_from(local_x).ok()?,
        usize::try_from(local_y).ok()?,
        usize::try_from(rect.w).ok()?,
        usize::try_from(rect.h).ok()?,
    ))
}

fn fits_in_frame(
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    frame_width: usize,
    frame_height: usize,
) -> bool {
    if w == 0 || h == 0 {
        return false;
    }
    let Some(right) = x.checked_add(w) else {
        return false;
    };
    let Some(bottom) = y.checked_add(h) else {
        return false;
    };
    right <= frame_width && bottom <= frame_height
}

/// Copies `width_px x height_px` pixels (4 bytes each) between two tightly
/// addressed BGRX buffers. Returns `false` without touching `dst` when any
/// offset or range is out of bounds.
#[expect(
    clippy::too_many_arguments,
    reason = "row copy helper mirrors blit geometry without intermediate structs"
)]
fn copy_region(
    src: &[u8],
    src_stride: usize,
    src_x: usize,
    src_y: usize,
    dst: &mut [u8],
    dst_stride: usize,
    dst_x: usize,
    dst_y: usize,
    width_px: usize,
    height_px: usize,
) -> bool {
    let Some(row_bytes) = width_px.checked_mul(4) else {
        return false;
    };
    if row_bytes == 0 || height_px == 0 {
        return false;
    }
    let Some(src_col) = src_x.checked_mul(4) else {
        return false;
    };
    let Some(dst_col) = dst_x.checked_mul(4) else {
        return false;
    };
    if src_col
        .checked_add(row_bytes)
        .is_none_or(|end| end > src_stride)
    {
        return false;
    }
    if dst_col
        .checked_add(row_bytes)
        .is_none_or(|end| end > dst_stride)
    {
        return false;
    }
    let Some(src_start) = src_y
        .checked_mul(src_stride)
        .and_then(|row| row.checked_add(src_col))
    else {
        return false;
    };
    let Some(dst_start) = dst_y
        .checked_mul(dst_stride)
        .and_then(|row| row.checked_add(dst_col))
    else {
        return false;
    };
    let Some(src_end) = height_px
        .checked_sub(1)
        .and_then(|rows| rows.checked_mul(src_stride))
        .and_then(|offset| offset.checked_add(src_start))
        .and_then(|offset| offset.checked_add(row_bytes))
    else {
        return false;
    };
    let Some(dst_end) = height_px
        .checked_sub(1)
        .and_then(|rows| rows.checked_mul(dst_stride))
        .and_then(|offset| offset.checked_add(dst_start))
        .and_then(|offset| offset.checked_add(row_bytes))
    else {
        return false;
    };
    if src_end > src.len() || dst_end > dst.len() {
        return false;
    }
    for row in 0..height_px {
        let s = src_start + row * src_stride;
        let d = dst_start + row * dst_stride;
        dst[d..d + row_bytes].copy_from_slice(&src[s..s + row_bytes]);
    }
    true
}
