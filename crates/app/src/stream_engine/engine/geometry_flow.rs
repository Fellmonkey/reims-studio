//! Geometry settling and interactive move/resize application.

use reims_platform::present::SurfacePlacement;
use reims_stream::layout::Layout;
use reims_stream::types::{Rect, StreamView, SurfaceId};

use super::runtime::{Engine, PendingGeometry};

/// Guest-driven geometry changes wait this long for bounds to settle before
/// the host surface placement is updated.
const GEOMETRY_SETTLE_MS: u64 = 100;
/// After a host-driven move/resize ends the host window keeps its rectangle
/// until this delay allows the guest (and the settle guard) to catch up.
const RESIZE_RECONCILE_DELAY_MS: u64 = 200;

/// Whether the host geometry fields of a placement changed.
fn placement_geometry_changed(previous: &SurfacePlacement, placement: &SurfacePlacement) -> bool {
    previous.fb_rect != placement.fb_rect
        || previous.visible_rect != placement.visible_rect
        || previous.geometry != placement.geometry
}

/// Placement equality for settle decisions; traffic-light centers are
/// metadata that must not hold back or re-settle host geometry.
fn placement_same_layout(previous: &SurfacePlacement, placement: &SurfacePlacement) -> bool {
    previous.surface == placement.surface
        && previous.key == placement.key
        && previous.role == placement.role
        && previous.z == placement.z
        && !placement_geometry_changed(previous, placement)
        && previous.focusable == placement.focusable
        && previous.show_in_taskbar == placement.show_in_taskbar
}

impl Engine {
    /// Schedules a host reconciliation Present after a user move/resize ends
    /// so the host rectangle snaps to whatever final bounds the guest reports
    /// (or returns to the old bounds when the guest rejected the interaction).
    pub(super) fn on_geometry_settled(&mut self, surface: SurfaceId, now: u64) {
        self.resize_reconcile
            .insert(surface, now.saturating_add(RESIZE_RECONCILE_DELAY_MS));
        self.occlusion.invalidate_pending();
    }

    /// Marks the frame dirty once a held geometry change is ready to apply
    /// and expires user move/resize reconciliation deadlines.
    pub(super) fn advance_geometry_settle(&mut self, now: u64) {
        let ready = self.pending_geometry.values().any(|pending| {
            now.saturating_sub(pending.changed_at_ms) >= GEOMETRY_SETTLE_MS || pending.fresh_damage
        });
        if ready {
            self.frame_dirty = true;
        }
        if self.resize_reconcile.is_empty() && self.move_resync.is_empty() {
            return;
        }
        let mut due = Vec::new();
        let mut deferred = Vec::new();
        let mut expired = Vec::new();
        for (&surface, &deadline) in &self.resize_reconcile {
            if now < deadline {
                continue;
            }
            if let Some(pending) = self.pending_geometry.get(&surface) {
                let pending_ready = now.saturating_sub(pending.changed_at_ms) >= GEOMETRY_SETTLE_MS
                    || pending.fresh_damage;
                if !pending_ready {
                    let next = pending
                        .changed_at_ms
                        .saturating_add(GEOMETRY_SETTLE_MS)
                        .max(deadline);
                    deferred.push((surface, next));
                    continue;
                }
            }
            expired.push(surface);
        }
        for (surface, next) in deferred {
            self.resize_reconcile.insert(surface, next);
        }
        for surface in expired {
            self.resize_reconcile.remove(&surface);
            due.push(surface);
        }
        if !due.is_empty() {
            self.force_present = true;
            self.frame_dirty = true;
        }
        if !self.move_resync.is_empty() {
            let due: Vec<SurfaceId> = self
                .move_resync
                .iter()
                .filter(|(surface, deadline)| {
                    now >= **deadline
                        && !self.active_moves.contains(surface)
                        && self.pending_geometry.is_empty()
                        && self.resize_reconcile.is_empty()
                })
                .map(|(surface, _)| *surface)
                .collect();
            for surface in due {
                self.move_resync.remove(&surface);
                if self.visible_surfaces.contains(&surface) {
                    self.move_resync_expose.insert(surface);
                }
                self.force_present = true;
                self.frame_dirty = true;
            }
        }
    }

    /// Applies guest-driven placement changes to `layout`, holding existing
    /// surfaces on their previous placement until the bounds have been stable
    /// for [`GEOMETRY_SETTLE_MS`] or fresh frame damage arrived for the new
    /// rectangle. New surfaces, stack changes, view switches and reconfigures
    /// apply immediately. Returns the newly applied surfaces whose geometry
    /// changed and therefore need an expose.
    pub(super) fn reconcile_geometry(
        &mut self,
        layout: &mut Layout,
        now: u64,
    ) -> Vec<(SurfaceId, Rect)> {
        let mut exposed = Vec::new();
        if self.view != StreamView::AppWindows {
            self.settled_placements.clear();
            self.pending_geometry.clear();
            self.clean_fill_dirty.clear();
            self.active_resizes.clear();
            self.active_moves.clear();
            self.geometry_immediate = false;
            return exposed;
        }
        let new_placements = layout.placements.clone();
        let live: std::collections::BTreeSet<SurfaceId> =
            new_placements.iter().map(|p| p.surface).collect();
        self.settled_placements
            .retain(|surface, _| live.contains(surface));
        self.pending_geometry
            .retain(|surface, _| live.contains(surface));
        if self.geometry_immediate {
            self.geometry_immediate = false;
            self.pending_geometry.clear();
            let previous_placements = self.settled_placements.clone();
            for placement in &new_placements {
                let previous = previous_placements.get(&placement.surface);
                let changed =
                    previous.is_none_or(|previous| placement_geometry_changed(previous, placement));
                if changed {
                    self.invalidate_cached_surface(placement.surface);
                    if self.active_resizes.contains(&placement.surface)
                        && !placement.fb_rect.is_empty()
                    {
                        exposed.push((placement.surface, placement.fb_rect));
                    }
                }
                if previous.is_none_or(|previous| {
                    previous.role != placement.role
                        || placement_geometry_changed(previous, placement)
                }) {
                    self.traffic_probe.insert(placement.surface);
                }
            }
            self.settled_placements = new_placements
                .iter()
                .map(|placement| {
                    let mut settled = placement.clone();
                    if let Some(previous) = previous_placements.get(&placement.surface) {
                        settled.traffic_lights = previous.traffic_lights;
                    }
                    (placement.surface, settled)
                })
                .collect();
            return exposed;
        }
        let mut applied = Vec::with_capacity(new_placements.len());
        for placement in new_placements {
            let surface = placement.surface;
            let Some(previous) = self.settled_placements.get(&surface).cloned() else {
                self.invalidate_cached_surface(surface);
                self.settled_placements.insert(surface, placement.clone());
                self.pending_geometry.remove(&surface);
                self.traffic_probe.insert(surface);
                if !placement.fb_rect.is_empty() {
                    exposed.push((surface, placement.fb_rect));
                }
                applied.push(placement);
                continue;
            };
            if placement_same_layout(&previous, &placement) {
                self.pending_geometry.remove(&surface);
                let mut merged = placement;
                merged.traffic_lights = previous.traffic_lights;
                self.settled_placements.insert(surface, merged.clone());
                applied.push(merged);
                continue;
            }
            if self.active_resizes.contains(&surface) || self.active_moves.contains(&surface) {
                let changed = placement_geometry_changed(&previous, &placement);
                let resized = self.active_resizes.contains(&surface);
                // A move keeps the surface buffer valid while the host window
                // follows the cursor; when display clipping changes the visible
                // crop (buffer dimensions change) the new buffer needs a full
                // expose or it stays unpainted.
                let clipped = previous.fb_rect.w != placement.fb_rect.w
                    || previous.fb_rect.h != placement.fb_rect.h;
                self.settled_placements.insert(surface, placement.clone());
                self.pending_geometry.remove(&surface);
                if changed {
                    self.invalidate_cached_surface(surface);
                    self.traffic_probe.insert(surface);
                    // Active moves leave the window content in place and the
                    // guest compositor damages both the new window rectangle
                    // and the uncovered desktop; resizes and clipped moves
                    // still need the full surface expose.
                    if (resized || clipped) && !placement.fb_rect.is_empty() {
                        exposed.push((surface, placement.fb_rect));
                    }
                }
                applied.push(placement);
                continue;
            }
            let entry = self
                .pending_geometry
                .entry(surface)
                .or_insert_with(|| PendingGeometry {
                    target: placement.clone(),
                    changed_at_ms: now,
                    fresh_damage: false,
                });
            if entry.target != placement {
                entry.target = placement.clone();
                entry.changed_at_ms = now;
                entry.fresh_damage = false;
            }
            let ready =
                now.saturating_sub(entry.changed_at_ms) >= GEOMETRY_SETTLE_MS || entry.fresh_damage;
            if ready {
                let changed = placement_geometry_changed(&previous, &placement);
                self.settled_placements.insert(surface, placement.clone());
                self.pending_geometry.remove(&surface);
                if changed {
                    self.invalidate_cached_surface(surface);
                    self.traffic_probe.insert(surface);
                    exposed.push((surface, placement.fb_rect));
                }
                applied.push(placement);
            } else {
                applied.push(previous);
            }
        }
        layout.placements = applied;
        exposed
    }
}
