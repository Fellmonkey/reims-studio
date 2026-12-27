//! Bounded damage region algebra.

use crate::types::Rect;

/// Maximum number of rectangles a [`DamageRegion`] may hold.
pub const MAX_DAMAGE_RECTS: usize = 16;

/// Bounded list of non-empty damage rectangles.
///
/// Invariants: `len() <= 16`; every rectangle is non-empty; the order is
/// deterministic (same inputs produce the same rectangle order). Operations
/// over-approximate (`add`, `union`, `normalize`) or under-approximate
/// (`subtract` when it truncates), while `intersect` and `clipped` are exact.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DamageRegion {
    rects: Vec<Rect>,
    truncated: bool,
}

impl DamageRegion {
    /// Creates an empty region.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Creates a region holding `rect`, or an empty region when `rect` is empty.
    #[must_use]
    pub fn from_rect(rect: Rect) -> Self {
        if is_non_empty(rect) {
            Self {
                rects: vec![rect],
                truncated: false,
            }
        } else {
            Self::empty()
        }
    }

    /// Returns `true` when the region holds no rectangles.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    /// Number of rectangles in the region; never exceeds [`MAX_DAMAGE_RECTS`].
    #[must_use]
    pub fn len(&self) -> usize {
        self.rects.len()
    }

    /// Rectangles in deterministic order; at most [`MAX_DAMAGE_RECTS`].
    #[must_use]
    pub fn rects(&self) -> &[Rect] {
        &self.rects
    }

    /// Returns `true` when `subtract` dropped part of the remaining area
    /// because it did not fit into [`MAX_DAMAGE_RECTS`] rectangles.
    ///
    /// The flag is set by `subtract` and preserved by derived regions.
    #[must_use]
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// Sum of rectangle areas; overlaps are counted more than once.
    #[must_use]
    pub fn area(&self) -> i64 {
        self.rects
            .iter()
            .fold(0_i64, |total, rect| total.saturating_add(rect.area()))
    }

    /// Returns `true` when any rectangle contains the pixel `(x, y)`.
    #[must_use]
    pub fn contains_point(&self, x: i32, y: i32) -> bool {
        self.rects.iter().any(|rect| rect.contains(x, y))
    }

    /// Adds damage to the region; same as `union_assign(&from_rect(rect))`.
    pub fn add(&mut self, rect: Rect) {
        self.union_assign(&Self::from_rect(rect));
    }

    /// Returns the union of both regions using the deterministic
    /// over-approximating algorithm of [`DamageRegion::add`].
    ///
    /// Never loses damage; may cover extra pixels to respect the rectangle
    /// limit.
    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        let mut result = self.clone();
        result.union_assign(other);
        result
    }

    /// Adds all damage from `other` in place.
    ///
    /// Steps: drop empty rectangles, remove rectangles nested in others, merge
    /// pairs whose bounding box adds no area, then merge the cheapest pair by
    /// added bounding-box area (ties broken by smaller indices) until at most
    /// [`MAX_DAMAGE_RECTS`] rectangles remain.
    pub fn union_assign(&mut self, other: &Self) {
        let mut rects = Vec::with_capacity(self.rects.len() + other.rects.len());
        rects.extend_from_slice(&self.rects);
        rects.extend_from_slice(&other.rects);
        merge_within_limit(&mut rects);
        self.rects = rects;
        self.truncated = self.truncated || other.truncated;
    }

    /// Exact intersection with `clip`; the rectangle count never grows.
    #[must_use]
    pub fn intersect(&self, clip: Rect) -> Self {
        let mut rects = Vec::with_capacity(self.rects.len());
        for &rect in &self.rects {
            let piece = rect.intersection(clip);
            if is_non_empty(piece) {
                rects.push(piece);
            }
        }
        Self {
            rects,
            truncated: self.truncated,
        }
    }

    /// Exact subtraction of `cut` while the result fits into
    /// [`MAX_DAMAGE_RECTS`] rectangles.
    ///
    /// Excess pieces are dropped, which makes the result a subset of the true
    /// remainder and sets [`DamageRegion::truncated`]. Rectangles covered by
    /// `cut` never appear in the result.
    #[must_use]
    pub fn subtract(&self, cut: Rect) -> Self {
        if !is_non_empty(cut) {
            return self.clone();
        }
        let mut rects = Vec::with_capacity(self.rects.len());
        let mut truncated = self.truncated;
        for &rect in &self.rects {
            let overlap = rect.intersection(cut);
            if !is_non_empty(overlap) {
                if rects.len() < MAX_DAMAGE_RECTS {
                    rects.push(rect);
                } else {
                    truncated = true;
                }
                continue;
            }
            for piece in subtract_pieces(rect, overlap).into_iter().flatten() {
                if rects.len() < MAX_DAMAGE_RECTS {
                    rects.push(piece);
                } else {
                    truncated = true;
                }
            }
        }
        Self { rects, truncated }
    }

    /// Replaces the region with the result of [`DamageRegion::subtract`].
    pub fn subtract_assign(&mut self, cut: Rect) {
        *self = self.subtract(cut);
    }

    /// Removes empty and nested rectangles, merges touching pairs that add no
    /// area, and applies over-approximating merges only if more than
    /// [`MAX_DAMAGE_RECTS`] rectangles remain.
    pub fn normalize(&mut self) {
        merge_within_limit(&mut self.rects);
    }

    /// Clips the region to `bounds`; same as [`DamageRegion::intersect`].
    #[must_use]
    pub fn clipped(&self, bounds: Rect) -> Self {
        self.intersect(bounds)
    }

    /// Translates every rectangle by `(dx, dy)`.
    #[must_use]
    pub fn translate(&self, dx: i32, dy: i32) -> Self {
        Self {
            rects: self
                .rects
                .iter()
                .map(|rect| rect.translate(dx, dy))
                .collect(),
            truncated: self.truncated,
        }
    }
}

fn is_non_empty(rect: Rect) -> bool {
    rect.w > 0 && rect.h > 0
}

fn contains_rect(outer: Rect, inner: Rect) -> bool {
    outer.x <= inner.x
        && outer.y <= inner.y
        && inner.right() <= outer.right()
        && inner.bottom() <= outer.bottom()
}

fn subtract_pieces(rect: Rect, overlap: Rect) -> [Option<Rect>; 4] {
    let top = (overlap.y > rect.y).then(|| Rect::new(rect.x, rect.y, rect.w, overlap.y - rect.y));
    let bottom = (overlap.bottom() < rect.bottom()).then(|| {
        Rect::new(
            rect.x,
            overlap.bottom(),
            rect.w,
            rect.bottom() - overlap.bottom(),
        )
    });
    let left =
        (overlap.x > rect.x).then(|| Rect::new(rect.x, overlap.y, overlap.x - rect.x, overlap.h));
    let right = (overlap.right() < rect.right()).then(|| {
        Rect::new(
            overlap.right(),
            overlap.y,
            rect.right() - overlap.right(),
            overlap.h,
        )
    });
    [top, bottom, left, right]
}

fn extra_area(a: Rect, b: Rect, bbox: Rect) -> i64 {
    let overlap = a.intersection(b).area();
    bbox.area() - (a.area() + b.area() - overlap)
}

fn merge_within_limit(rects: &mut Vec<Rect>) {
    cleanup(rects);
    while rects.len() > MAX_DAMAGE_RECTS {
        merge_cheapest_pair(rects);
        cleanup(rects);
    }
}

fn cleanup(rects: &mut Vec<Rect>) {
    rects.retain(|rect| is_non_empty(*rect));
    remove_contained(rects);
    while merge_zero_cost_pair(rects) {
        remove_contained(rects);
    }
}

fn remove_contained(rects: &mut Vec<Rect>) {
    let mut filtered = Vec::with_capacity(rects.len());
    for (index, &rect) in rects.iter().enumerate() {
        let nested = rects.iter().enumerate().any(|(other_index, &other)| {
            other_index != index
                && contains_rect(other, rect)
                && (other != rect || other_index < index)
        });
        if !nested {
            filtered.push(rect);
        }
    }
    *rects = filtered;
}

fn merge_zero_cost_pair(rects: &mut Vec<Rect>) -> bool {
    for i in 0..rects.len() {
        for j in (i + 1)..rects.len() {
            let bbox = rects[i].union_bounds(rects[j]);
            if extra_area(rects[i], rects[j], bbox) == 0 {
                replace_pair_with_bbox(rects, i, j, bbox);
                return true;
            }
        }
    }
    false
}

fn merge_cheapest_pair(rects: &mut Vec<Rect>) {
    let mut best: Option<(i64, usize, usize, Rect)> = None;
    for i in 0..rects.len() {
        for j in (i + 1)..rects.len() {
            let bbox = rects[i].union_bounds(rects[j]);
            let cost = extra_area(rects[i], rects[j], bbox);
            let replace = match best {
                None => true,
                Some((best_cost, _, _, _)) => cost < best_cost,
            };
            if replace {
                best = Some((cost, i, j, bbox));
            }
        }
    }
    if let Some((_, i, j, bbox)) = best {
        replace_pair_with_bbox(rects, i, j, bbox);
    }
}

fn replace_pair_with_bbox(rects: &mut Vec<Rect>, i: usize, j: usize, bbox: Rect) {
    rects[i] = bbox;
    rects.remove(j);
    let mut index = 0;
    rects.retain(|rect| {
        let keep = index == i || !contains_rect(bbox, *rect);
        index += 1;
        keep
    });
}

#[cfg(test)]
mod tests;
