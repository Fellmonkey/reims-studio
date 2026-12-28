//! Occlusion-cache confirmation and capture gating for the engine.

use std::sync::Arc;

use reims_stream::damage::DamageRegion;
use reims_stream::layout::{Layout, visible_fb_region};
use reims_stream::types::{Rect, SurfaceId};

use super::runtime::{Engine, lock_frame};

/// Whether any rectangle of `region` intersects `rect`.
fn region_intersects(region: &DamageRegion, rect: Rect) -> bool {
    region
        .rects()
        .iter()
        .any(|candidate| !candidate.intersection(rect).is_empty())
}

/// Whether `new` contains any pixel outside `previous`.
pub(super) fn visible_region_grew(new: &DamageRegion, previous: &DamageRegion) -> bool {
    for &rect in new.rects() {
        let mut remaining = DamageRegion::from_rect(rect);
        for &cut in previous.rects() {
            if remaining.is_empty() {
                break;
            }
            remaining = remaining.subtract(cut);
        }
        if !remaining.is_empty() {
            return true;
        }
    }
    false
}

impl Engine {
    /// Applies fresh RFB damage to the occlusion cache for the windows whose
    /// visible pixels changed, so fresh master pixels can never be rolled back
    /// while confirmed pixels hidden behind other guest windows stay available.
    pub(super) fn invalidate_occlusion_for_damage(&mut self, damaged: &DamageRegion) {
        if let Some(layout) = self.layout.as_ref() {
            let mut affected = Vec::new();
            for placement in &layout.placements {
                let id = placement.key.window_id;
                if id == 0 || placement.fb_rect.is_empty() {
                    continue;
                }
                let visible = visible_fb_region(layout, placement.surface);
                let mut region = DamageRegion::empty();
                for &rect in visible.rects() {
                    let part = damaged.intersect(rect);
                    if !part.is_empty() {
                        region.union_assign(&part);
                    }
                }
                if !region.is_empty() {
                    affected.push((id, region));
                }
            }
            for (id, region) in affected {
                self.occlusion.invalidate_window_region(id, &region);
            }
        } else {
            self.occlusion.invalidate_region(damaged);
        }
    }

    /// Promotes pending clean captures confirmed by the latest feed update.
    /// Later exposes use the confirmed clean regions for cache fills.
    ///
    /// Captures are never promoted while an active host move or resize is in
    /// progress, a geometry change is held back, or a host move/resize is still
    /// being reconciled: the layout does not match the master framebuffer
    /// during those windows.
    pub(super) fn confirm_occlusion(&mut self, now: u64) {
        if !self.active_resizes.is_empty()
            || !self.active_moves.is_empty()
            || self.hard_resync.is_some()
            || self.capture_suppressed
            || !self.pending_geometry.is_empty()
            || !self.resize_reconcile.is_empty()
        {
            return;
        }
        let promoted = self.occlusion.confirm(self.list_epoch, now);
        if promoted.is_empty() {
            return;
        }
        let mut marked = false;
        for node in &self.tree.nodes {
            if !promoted.contains(&node.key.window_id)
                || !self.visible_surfaces.contains(&node.surface)
            {
                continue;
            }
            // Visible pixels are painted from the master frame on every
            // damage/expose; only confirmed pixels currently hidden behind
            // other guest windows need a cache fill into the DIB.
            let has_occluded = self.layout.as_ref().is_some_and(|layout| {
                layout
                    .placements
                    .iter()
                    .find(|placement| placement.surface == node.surface)
                    .is_some_and(|placement| {
                        let visible = visible_fb_region(layout, placement.surface);
                        visible.area() < placement.fb_rect.area()
                    })
            });
            if has_occluded {
                self.clean_fill_dirty.insert(node.surface);
                marked = true;
            }
        }
        if marked {
            self.frame_dirty = true;
        }
    }

    /// Captures currently visible (uncovered) pixels of affected windows into
    /// the occlusion cache pending state. Confirmation happens on a later
    /// window-feed update, never in the same frame.
    pub(super) fn capture_occlusion(
        &mut self,
        layout: &Layout,
        damaged: &DamageRegion,
        exposed: &[(SurfaceId, Rect)],
        now: u64,
    ) {
        // Only capture when the applied layout matches the current master
        // framebuffer: active resizes, held geometry changes and pending
        // host-resize reconciliation leave placements stale relative to
        // master pixels.
        if !self.active_resizes.is_empty()
            || !self.active_moves.is_empty()
            || self.hard_resync.is_some()
            || self.capture_suppressed
            || !self.pending_geometry.is_empty()
            || !self.resize_reconcile.is_empty()
        {
            return;
        }
        let frame = Arc::clone(&self.frame);
        let master = lock_frame(&frame);
        if master.width == 0 || master.height == 0 {
            return;
        }
        let epoch = self.list_epoch;
        for placement in &layout.placements {
            let id = placement.key.window_id;
            if id == 0 || placement.fb_rect.is_empty() {
                continue;
            }
            let surface = placement.surface;
            let touched = region_intersects(damaged, placement.fb_rect)
                || exposed.iter().any(|(planned, _)| *planned == surface);
            if !touched {
                continue;
            }
            let visible = visible_fb_region(layout, surface);
            self.occlusion
                .capture(id, placement.fb_rect, &visible, &master, epoch, now);
        }
    }
}
