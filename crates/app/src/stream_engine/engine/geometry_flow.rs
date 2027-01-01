//! Geometry settling and interactive move/resize application.

use reims_platform::present::SurfacePlacement;
use reims_stream::layout::Layout;
use reims_stream::types::{Rect, StreamView, SurfaceId};

use super::runtime::{Engine, PendingGeometry, PendingResizeExpose};

/// Guest-driven geometry changes wait this long for bounds to settle before
/// the host surface placement is updated.
const GEOMETRY_SETTLE_MS: u64 = 100;
/// A live resize surface waits this long after its bounds stop changing and
/// for a fresh RFB frame before rebuilding its DIB from the new crop.
pub(super) const RESIZE_REDRAW_DELAY_MS: u64 = 50;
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
        let ready = self
            .pending_geometry
            .values()
            .any(|pending| now.saturating_sub(pending.changed_at_ms) >= GEOMETRY_SETTLE_MS);
        let resize_expose_ready = self.pending_resize_expose.values().any(|pending| {
            pending.frame_ready
                && now.saturating_sub(pending.changed_at_ms) >= RESIZE_REDRAW_DELAY_MS
        });
        if ready || resize_expose_ready {
            self.frame_dirty = true;
        }
        if self.resize_reconcile.is_empty() && self.hard_resync.is_none() {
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
                let pending_ready = now.saturating_sub(pending.changed_at_ms) >= GEOMETRY_SETTLE_MS;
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
        if let Some(pending) = self.hard_resync.as_ref() {
            let ready = pending.full_ready || now >= pending.fallback_at;
            let idle = self.active_moves.is_empty()
                && self.active_resizes.is_empty()
                && self.pending_geometry.is_empty()
                && self.resize_reconcile.is_empty();
            if ready && idle {
                let full = pending.full_ready;
                self.hard_resync = None;
                self.resync_live_surface = None;
                if !full {
                    self.capture_suppressed = true;
                }
                self.clean_fill_dirty.clear();
                self.redraw_all = true;
                self.force_present = true;
                self.frame_dirty = true;
            } else if ready {
                // Pending geometry applies in the next reconcile; keep the
                // loop presenting until it can commit with the fresh frame.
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
            self.pending_resize_expose.clear();
            self.hard_resync = None;
            self.resync_live_surface = None;
            self.capture_suppressed = false;
            self.geometry_immediate = false;
            return exposed;
        }
        let new_placements = layout.placements.clone();
        let live: std::collections::BTreeSet<SurfaceId> =
            new_placements.iter().map(|p| p.surface).collect();
        self.settled_placements
            .retain(|surface, _| live.contains(surface));
        self.pending_resize_expose
            .retain(|surface, _| live.contains(surface));
        let pending_before = self.pending_geometry.len();
        self.pending_geometry
            .retain(|surface, _| live.contains(surface));
        let mut changed_targets = self.pending_geometry.len() != pending_before;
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
        let interacting = !self.active_resizes.is_empty() || !self.active_moves.is_empty();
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
                if self.pending_geometry.remove(&surface).is_some() {
                    changed_targets = true;
                }
                let mut merged = placement;
                merged.traffic_lights = previous.traffic_lights;
                self.settled_placements.insert(surface, merged.clone());
                applied.push(merged);
                continue;
            }
            if !placement_geometry_changed(&previous, &placement) {
                // Metadata-only change (stack position, role, identity or
                // focus/taskbar flags, e.g. the synthetic menu bar or its
                // front application): the framebuffer crop did not move, so
                // apply immediately instead of holding it behind the geometry
                // settle guard.
                if self.pending_geometry.remove(&surface).is_some() {
                    changed_targets = true;
                }
                let mut merged = placement;
                merged.traffic_lights = previous.traffic_lights;
                if previous.role != merged.role || previous.key != merged.key {
                    self.traffic_probe.insert(surface);
                }
                self.settled_placements.insert(surface, merged.clone());
                applied.push(merged);
                continue;
            }
            let resizing = self.active_resizes.contains(&surface)
                || self.resize_reconcile.contains_key(&surface);
            if interacting || resizing {
                let changed = placement_geometry_changed(&previous, &placement);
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
                    if resizing {
                        // Live resize: keep the previous buffer anchored while
                        // waiting for a fresh frame after these bounds; the
                        // full crop is exposed once the short guard passes.
                        self.pending_resize_expose.insert(
                            surface,
                            PendingResizeExpose {
                                target_rect: placement.fb_rect,
                                changed_at_ms: now,
                                frame_ready: false,
                            },
                        );
                    } else if clipped && !placement.fb_rect.is_empty() {
                        // Active moves leave the window content in place and
                        // the guest compositor damages both the new rectangle
                        // and the uncovered desktop; a clipped move exposes
                        // its rebuilt buffer.
                        exposed.push((surface, placement.fb_rect));
                    }
                }
                applied.push(placement);
                continue;
            }
            // Guest-driven changes of an existing window are held back until
            // the bounds settle and a fresh full frame synchronizes the master
            // with the final layout; the old placement stays presented (and
            // all blits stay frozen) in the meantime.
            let entry = self
                .pending_geometry
                .entry(surface)
                .or_insert_with(|| PendingGeometry {
                    target: placement.clone(),
                    changed_at_ms: now,
                });
            if entry.target != placement {
                entry.target = placement.clone();
                entry.changed_at_ms = now;
                changed_targets = true;
            }
            applied.push(previous);
        }
        if changed_targets && self.hard_resync.is_some() {
            // A full frame requested for an earlier target may predate the
            // latest bounds; request a new one once the target settles.
            self.hard_resync = None;
        }
        if !self.pending_geometry.is_empty() {
            self.occlusion.invalidate_pending();
            let targets_settled = self
                .pending_geometry
                .values()
                .all(|pending| now.saturating_sub(pending.changed_at_ms) >= GEOMETRY_SETTLE_MS);
            if targets_settled && self.hard_resync.is_none() {
                self.schedule_hard_resync(now);
            }
            let frames_quiet = self
                .last_rfb_frame_ms
                .is_none_or(|last| now.saturating_sub(last) >= GEOMETRY_SETTLE_MS);
            let cap_reached = self
                .hard_resync
                .as_ref()
                .is_some_and(|pending| now >= pending.fallback_at.saturating_add(400));
            let ready = targets_settled
                && (frames_quiet || cap_reached)
                && self
                    .hard_resync
                    .as_ref()
                    .is_some_and(|pending| pending.full_ready || now >= pending.fallback_at);
            if ready {
                for placement in &mut applied {
                    if let Some(entry) = self.pending_geometry.remove(&placement.surface) {
                        let target = entry.target;
                        let previous = self.settled_placements.get(&target.surface).cloned();
                        let changed = previous
                            .as_ref()
                            .is_none_or(|previous| placement_geometry_changed(previous, &target));
                        self.settled_placements
                            .insert(target.surface, target.clone());
                        if changed {
                            self.invalidate_cached_surface(target.surface);
                            self.traffic_probe.insert(target.surface);
                        }
                        *placement = target;
                    }
                }
                let full = self
                    .hard_resync
                    .as_ref()
                    .is_some_and(|pending| pending.full_ready);
                self.hard_resync = None;
                self.resync_live_surface = None;
                if !full || !frames_quiet {
                    // A fallback resync without a fresh full frame (or a
                    // capped commit while frames were still arriving) still
                    // commits the settled geometry, but waits for a fresh
                    // frame before capturing occlusion pixels from the master.
                    self.capture_suppressed = true;
                }
                self.clean_fill_dirty.clear();
                self.redraw_all = true;
                self.force_present = true;
                self.frame_dirty = true;
            }
        }
        layout.placements = applied;
        exposed
    }
}
