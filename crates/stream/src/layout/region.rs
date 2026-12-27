//! Exact bounded rectangle-set helpers shared by layout planning and occlusion.
//!
//! Unlike [`DamageRegion::union`](crate::damage::DamageRegion::union), the
//! helpers here never over-approximate: they only merge pairs whose bounding
//! box adds zero area and drop excess rectangles deterministically (producing a
//! subset). That makes them safe for visibility and clean-pixel bookkeeping,
//! where over-approximation could leak foreign pixels.

use crate::damage::{DamageRegion, MAX_DAMAGE_RECTS};
use crate::types::Rect;

/// Exact intersection of two regions, capped at `limit` rectangles (under-approx
/// when the exact result needs more pieces).
pub(crate) fn intersect_regions(
    left: &DamageRegion,
    right: &DamageRegion,
    limit: usize,
) -> DamageRegion {
    let mut pieces = Vec::new();
    for &a in left.rects() {
        for &b in right.rects() {
            let piece = a.intersection(b);
            if piece.w > 0 && piece.h > 0 {
                pieces.push(piece);
            }
        }
    }
    region_from_rects(&mut pieces, limit)
}

/// Builds a region from `rects` using exact merges only, truncated to `limit`.
pub(crate) fn region_from_rects(rects: &mut Vec<Rect>, limit: usize) -> DamageRegion {
    merge_rects_exact(rects, limit);
    let mut region = DamageRegion::empty();
    for &rect in rects.iter() {
        region.add(rect);
    }
    region
}

/// Removes nested/duplicate rectangles, merges pairs whose bounding box adds no
/// area, sorts deterministically by `(y, x, w, h)` and truncates to `limit`.
pub(crate) fn merge_rects_exact(rects: &mut Vec<Rect>, limit: usize) {
    let limit = limit.min(MAX_DAMAGE_RECTS);
    rects.retain(|rect| rect.w > 0 && rect.h > 0);
    remove_contained(rects);
    while merge_zero_cost_pair(rects) {
        remove_contained(rects);
    }
    rects.sort_unstable_by_key(|rect| (rect.y, rect.x, rect.w, rect.h));
    rects.dedup();
    if rects.len() > limit {
        rects.truncate(limit);
    }
}

/// Splits `rects` into pairwise-disjoint rectangles in deterministic order,
/// capped at `limit` pieces (excess pixels are dropped). The result is a subset
/// of the input union.
pub(crate) fn disjoint_rects(rects: &[Rect], limit: usize) -> Vec<Rect> {
    let mut emitted: Vec<Rect> = Vec::new();
    for &rect in rects {
        if rect.w <= 0 || rect.h <= 0 {
            continue;
        }
        let mut remaining = vec![rect];
        for &previous in &emitted {
            if remaining.is_empty() {
                break;
            }
            let mut next = Vec::new();
            for piece in remaining {
                let overlap = piece.intersection(previous);
                if overlap.is_empty() {
                    next.push(piece);
                    continue;
                }
                if overlap.y > piece.y {
                    next.push(Rect::new(piece.x, piece.y, piece.w, overlap.y - piece.y));
                }
                if overlap.bottom() < piece.bottom() {
                    next.push(Rect::new(
                        piece.x,
                        overlap.bottom(),
                        piece.w,
                        piece.bottom() - overlap.bottom(),
                    ));
                }
                if overlap.x > piece.x {
                    next.push(Rect::new(
                        piece.x,
                        overlap.y,
                        overlap.x - piece.x,
                        overlap.h,
                    ));
                }
                if overlap.right() < piece.right() {
                    next.push(Rect::new(
                        overlap.right(),
                        overlap.y,
                        piece.right() - overlap.right(),
                        overlap.h,
                    ));
                }
            }
            remaining = next;
        }
        for piece in remaining {
            if piece.w > 0 && piece.h > 0 {
                if emitted.len() >= limit {
                    return emitted;
                }
                emitted.push(piece);
            }
        }
    }
    emitted
}

/// Subtracts `cut` from every rectangle in `rects`, keeping exact pieces (up to
/// four per rectangle), then applies exact merges and truncates to `limit`.
pub(crate) fn subtract_rects_exact(rects: &mut Vec<Rect>, cut: Rect, limit: usize) {
    if cut.is_empty() || rects.is_empty() {
        return;
    }
    let mut next = Vec::with_capacity(rects.len());
    for rect in rects.drain(..) {
        let overlap = rect.intersection(cut);
        if overlap.is_empty() {
            next.push(rect);
            continue;
        }
        let top =
            (overlap.y > rect.y).then(|| Rect::new(rect.x, rect.y, rect.w, overlap.y - rect.y));
        let bottom = (overlap.bottom() < rect.bottom()).then(|| {
            Rect::new(
                rect.x,
                overlap.bottom(),
                rect.w,
                rect.bottom() - overlap.bottom(),
            )
        });
        let left = (overlap.x > rect.x)
            .then(|| Rect::new(rect.x, overlap.y, overlap.x - rect.x, overlap.h));
        let right = (overlap.right() < rect.right()).then(|| {
            Rect::new(
                overlap.right(),
                overlap.y,
                rect.right() - overlap.right(),
                overlap.h,
            )
        });
        for piece in [top, bottom, left, right].into_iter().flatten() {
            if piece.w > 0 && piece.h > 0 {
                next.push(piece);
            }
        }
    }
    merge_rects_exact(&mut next, limit);
    *rects = next;
}

fn contains_rect(outer: Rect, inner: Rect) -> bool {
    outer.x <= inner.x
        && outer.y <= inner.y
        && inner.right() <= outer.right()
        && inner.bottom() <= outer.bottom()
}

fn remove_contained(rects: &mut Vec<Rect>) {
    let snapshot = rects.clone();
    let mut kept = Vec::with_capacity(snapshot.len());
    for (index, &rect) in snapshot.iter().enumerate() {
        let nested = snapshot.iter().enumerate().any(|(other_index, &other)| {
            other_index != index
                && contains_rect(other, rect)
                && (other != rect || other_index < index)
        });
        if !nested {
            kept.push(rect);
        }
    }
    *rects = kept;
}

fn merge_zero_cost_pair(rects: &mut Vec<Rect>) -> bool {
    for i in 0..rects.len() {
        for j in (i + 1)..rects.len() {
            let a = rects[i];
            let b = rects[j];
            let bbox = a.union_bounds(b);
            let overlap = a.intersection(b).area();
            let union_area = a.area() + b.area() - overlap;
            if bbox.area() == union_area {
                rects[i] = bbox;
                rects.remove(j);
                return true;
            }
        }
    }
    false
}
