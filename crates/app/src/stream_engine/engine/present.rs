//! Window feed, layout, surface lifecycle and presentation planning.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reims_guest_bridge::WINDOWS_STALE_AFTER_MS;
use reims_platform::present::{
    CursorCommand, PresentCommand, PresentEvent, PresentPlan, SurfacePlacement,
};
use reims_stream::blit::{FrameSet, plan_blits};
use reims_stream::damage::DamageRegion;
use reims_stream::keymap::ModifierContext;
use reims_stream::layout::{Layout, LayoutSolver, SurfaceLifecycle, WindowTree, visible_fb_region};
use reims_stream::session_sm::{FailureReason, SessionEvent, SessionPhase};
use reims_stream::types::{MAC_DESKTOP_SURFACE_ID, Rect, Size, StreamView, SurfaceId, WindowEvent};

use super::occlusion_flow::visible_region_grew;
use super::rfb_io::{RfbFailure, RfbNotice};
use super::runtime::{Engine, PendingGeometry, lock_frame};
use super::types::EngineEffect;
use super::window_feed::WindowUpdate;

/// Guest-driven geometry changes wait this long for bounds to settle before
/// the host surface placement is updated.
const GEOMETRY_SETTLE_MS: u64 = 100;
/// After a host-driven resize ends the host window keeps its rectangle until
/// this delay allows the guest (and the settle guard) to catch up.
const RESIZE_RECONCILE_DELAY_MS: u64 = 200;
/// Lowest application surface id (`app_surface_id(0) + 1`).
const FIRST_APP_SURFACE_ID: u64 = 1_u64 << 32;

/// Cache id (guest window id) of an application surface, when cacheable.
fn cache_id(surface: SurfaceId) -> Option<u32> {
    if surface < FIRST_APP_SURFACE_ID {
        return None;
    }
    u32::try_from(surface & 0xFFFF_FFFF)
        .ok()
        .filter(|id| *id != 0)
}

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
    /// Polls the configured window source and applies all pending updates.
    pub(super) fn poll_window_source(&mut self, now: u64) {
        let mut updates = Vec::new();
        if let Some(source) = self.window_source.as_mut() {
            while let Some(update) = source.poll() {
                updates.push(update);
                if updates.len() >= 64 {
                    break;
                }
            }
        }
        for update in updates {
            self.apply_window_update(update, now);
        }
    }

    fn apply_window_update(&mut self, update: WindowUpdate, now: u64) {
        self.last_windows_rx_ms = Some(now);
        let was_stale = self.windows_stale;
        self.windows_stale = false;
        // Every observed feed update (snapshot, delta, event or heartbeat)
        // proves the guest window list was observed again.
        self.list_epoch = self.list_epoch.saturating_add(1);
        let mut snapshot_seq = None;
        if update.snapshot_changed
            && let Some(snapshot) = update.snapshot
        {
            let seq = snapshot.seq;
            self.window_snapshot = Some(snapshot);
            self.last_activate = None;
            snapshot_seq = Some(seq);
        }
        if let Some(event) = update.event {
            if matches!(event, WindowEvent::Activate { .. }) {
                self.last_activate = Some(event);
            }
            self.snapshot_dirty = true;
        }
        if let Some(seq) = snapshot_seq {
            self.rebuild_tree(now);
            self.confirm_occlusion(now);
            self.frame_dirty = true;
            if was_stale {
                self.feed_session(SessionEvent::WindowsFresh, now);
            }
            self.feed_session(SessionEvent::WindowsSnapshot { seq, at_ms: now }, now);
        } else {
            if was_stale {
                self.feed_session(SessionEvent::WindowsFresh, now);
            }
            if self.last_activate.is_some() {
                self.update_modifier_context();
            }
            self.confirm_occlusion(now);
        }
        self.feed_session(SessionEvent::AquaSessionSeen { at_ms: now }, now);
        self.snapshot_dirty = true;
    }

    /// Rebuilds the window tree, synchronizes the surface registry and the
    /// occlusion cache, and refreshes layout inputs.
    pub(super) fn rebuild_tree(&mut self, now: u64) {
        let snapshot = self.window_snapshot.clone();
        let tree = match &snapshot {
            Some(snapshot) => WindowTree::build(snapshot, self.view),
            None => WindowTree::default(),
        };
        let sync_tree = if self.view == StreamView::MacMode {
            WindowTree {
                nodes: Vec::new(),
                display_points: tree.display_points,
            }
        } else {
            tree.clone()
        };
        let lifecycles = self.registry.sync(&sync_tree, now);
        self.apply_lifecycles(lifecycles);
        let ordered_ids: Vec<u32> = tree
            .nodes
            .iter()
            .filter(|node| node.key.window_id != 0)
            .map(|node| node.key.window_id)
            .collect();
        let stack_geometry: Vec<(u32, bool, Rect)> = tree
            .nodes
            .iter()
            .filter(|node| node.key.window_id != 0)
            .map(|node| (node.key.window_id, node.visible, node.bounds))
            .collect();
        let stack_changed = self.last_stack_ids != ordered_ids;
        if stack_changed {
            self.last_stack_ids = ordered_ids.clone();
        }
        let cover_changed = self.last_stack_geometry != stack_geometry;
        if cover_changed {
            self.last_stack_geometry = stack_geometry;
        }
        self.occlusion.observe_stack(&ordered_ids, now);
        if cover_changed && !stack_changed {
            // Geometry/visibility changes can move a window over another one
            // without changing the id list; captures sampled before this list
            // update may contain foreign pixels, so drop them before confirm.
            self.occlusion.invalidate_pending();
        }
        self.tree = tree;
        self.update_display_command();
        self.update_modifier_context();
        if stack_changed {
            self.geometry_immediate = true;
            self.mark_redraw_all();
        }
    }

    fn apply_lifecycles(&mut self, lifecycles: Vec<SurfaceLifecycle>) {
        for lifecycle in lifecycles {
            match lifecycle {
                SurfaceLifecycle::Create(_state) => {
                    // The host window is created by the following Present.
                }
                SurfaceLifecycle::Show(surface) => {
                    if self.surfaces_visible && self.visible_surfaces.insert(surface) {
                        self.present_send(PresentCommand::ShowSurface(surface));
                    }
                }
                SurfaceLifecycle::Hide(surface) => {
                    if self.visible_surfaces.remove(&surface) {
                        self.present_send(PresentCommand::HideSurface(surface));
                    }
                    self.invalidate_cached_surface(surface);
                    self.forget_surface_geometry(surface);
                }
                SurfaceLifecycle::Close(surface) => {
                    self.present_send(PresentCommand::CloseSurface(surface));
                    self.visible_surfaces.remove(&surface);
                    self.drop_targets.remove(&surface);
                    self.titles.remove(&surface);
                    self.icons.remove(&surface);
                    if self.focused_surface == Some(surface) {
                        self.focused_surface = None;
                        self.update_modifier_context();
                    }
                    self.invalidate_cached_surface(surface);
                    self.forget_surface_geometry(surface);
                }
                SurfaceLifecycle::Update(_state) => {}
            }
        }
    }

    pub(super) fn forget_surface_geometry(&mut self, surface: SurfaceId) {
        self.settled_placements.remove(&surface);
        self.pending_geometry.remove(&surface);
        self.active_resizes.remove(&surface);
        self.resize_reconcile.remove(&surface);
        self.clear_traffic_state(surface);
        self.visible_regions.remove(&surface);
        self.clean_fill_dirty.remove(&surface);
    }

    /// Drops cached pixels and pending captures of `surface`.
    fn invalidate_cached_surface(&mut self, surface: SurfaceId) {
        if let Some(id) = cache_id(surface) {
            self.occlusion.invalidate(id);
        }
    }

    fn update_display_command(&mut self) {
        let size = match &self.window_snapshot {
            Some(snapshot) => Size {
                w: snapshot.disp[0],
                h: snapshot.disp[1],
            },
            None => {
                let guard = lock_frame(&self.frame);
                Size {
                    w: u32::from(guard.width),
                    h: u32::from(guard.height),
                }
            }
        };
        if size.w == 0 || size.h == 0 {
            return;
        }
        if self.display_sent != Some(size) {
            self.present_send(PresentCommand::SetDisplay(size));
            self.display_sent = Some(size);
        }
    }

    pub(super) fn update_modifier_context(&mut self) {
        let focused_bundle = self
            .focused_surface
            .and_then(|surface| self.tree.node(surface))
            .map(|node| node.key.bundle.clone())
            .filter(|bundle| !bundle.is_empty());
        let bundle = focused_bundle.or_else(|| self.front_app().map(|front| front.bundle));
        self.input.set_context(ModifierContext {
            bundle,
            is_terminal: false,
        });
    }

    pub(super) fn front_app(&self) -> Option<reims_stream::layout::FrontApp> {
        self.tree.front_app(
            self.window_snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.front_pid),
            self.last_activate.as_ref(),
        )
    }

    /// Marks every visible surface for a full redraw.
    pub(super) fn mark_redraw_all(&mut self) {
        self.redraw_all = true;
        self.frame_dirty = true;
    }

    /// Applies a view switch without touching the VM or worker threads.
    pub(super) fn apply_view(&mut self, view: StreamView, now: u64) {
        if self.view == view {
            return;
        }
        self.view = view;
        self.geometry_immediate = true;
        self.occlusion =
            reims_stream::layout::OcclusionCache::new(reims_stream::layout::CacheLimits::default());
        self.traffic_lights.clear();
        self.traffic_probe.clear();
        self.visible_regions.clear();
        self.clean_fill_dirty.clear();
        self.active_resizes.clear();
        self.rebuild_tree(now);
        self.mark_redraw_all();
        self.snapshot_dirty = true;
    }

    /// Shows or hides every streamed surface.
    pub(super) fn set_surfaces_visible(&mut self, visible: bool, _now: u64) {
        if self.surfaces_visible == visible {
            return;
        }
        self.surfaces_visible = visible;
        if visible {
            self.mark_redraw_all();
        } else {
            let surfaces: Vec<SurfaceId> = self.visible_surfaces.iter().copied().collect();
            for surface in surfaces {
                self.present_send(PresentCommand::HideSurface(surface));
                self.invalidate_cached_surface(surface);
            }
            self.visible_surfaces.clear();
            self.traffic_lights.clear();
            self.traffic_probe.clear();
            self.visible_regions.clear();
            self.clean_fill_dirty.clear();
            self.active_resizes.clear();
        }
        self.snapshot_dirty = true;
    }

    /// Sends `SetDropTarget` for every tracked surface when the policy
    /// changes.
    pub(super) fn apply_drop_policy(&mut self) {
        let mut surfaces: BTreeSet<SurfaceId> = self.drop_targets.keys().copied().collect();
        surfaces.extend(self.visible_surfaces.iter().copied());
        for surface in surfaces {
            if self.drop_targets.get(&surface) != Some(&self.drop_to_guest) {
                self.present_send(PresentCommand::SetDropTarget {
                    surface,
                    enabled: self.drop_to_guest,
                });
                self.drop_targets.insert(surface, self.drop_to_guest);
            }
        }
    }

    /// Drains RFB notices from the I/O thread and feeds the session machine.
    pub(super) fn drain_rfb_notices(&mut self, now: u64) {
        let notices: Vec<RfbNotice> = self.rfb_notices.try_iter().collect();
        for notice in notices {
            match notice {
                RfbNotice::Connected => {
                    self.emit(EngineEffect::RfbConnected);
                    self.reset_cursor();
                    self.feed_session(SessionEvent::RfbConnected, now);
                }
                RfbNotice::Ready { width, height } => {
                    self.emit(EngineEffect::RfbReady { width, height });
                    self.feed_session(SessionEvent::RfbReady { width, height }, now);
                    self.feed_syncing_facts(now);
                }
                RfbNotice::Damage { region, full } => {
                    self.on_damage(region, full, now);
                }
                RfbNotice::Cursor(image) => {
                    self.cursor = CursorCommand::Set(image.clone());
                    self.present_send(PresentCommand::SetCursor(CursorCommand::Set(image)));
                }
                RfbNotice::CursorReset => self.reset_cursor(),
                RfbNotice::Bell => self.emit(EngineEffect::Bell),
                RfbNotice::CutText(text) => self.emit(EngineEffect::CutText { text }),
                RfbNotice::Disconnected { failure } => self.on_rfb_disconnected(failure, now),
            }
        }
    }

    /// Replays the already known window snapshot and Aqua-session signal
    /// after entering `Syncing`, so a quiet window feed does not keep the
    /// session waiting for a newer snapshot (the snapshot is complete, not a
    /// delta).
    fn feed_syncing_facts(&mut self, now: u64) {
        if !matches!(*self.session.phase(), SessionPhase::Syncing { .. }) {
            return;
        }
        if let Some(snapshot) = self.window_snapshot.clone() {
            self.feed_session(
                SessionEvent::WindowsSnapshot {
                    seq: snapshot.seq,
                    at_ms: now,
                },
                now,
            );
        }
        if self.last_windows_rx_ms.is_some() {
            self.feed_session(SessionEvent::AquaSessionSeen { at_ms: now }, now);
        }
    }

    fn on_damage(&mut self, region: DamageRegion, full: bool, now: u64) {
        let (fb_w, fb_h) = {
            let guard = lock_frame(&self.frame);
            (guard.width, guard.height)
        };
        let frame_rect = Rect::new(0, 0, i32::from(fb_w), i32::from(fb_h));
        let covers_frame = !frame_rect.is_empty() && region_covers_frame(&region, frame_rect);
        for pending in self.pending_geometry.values_mut() {
            if full
                || region
                    .rects()
                    .iter()
                    .any(|rect| !rect.intersection(pending.target.fb_rect).is_empty())
            {
                pending.fresh_damage = true;
            }
        }
        let mut damaged = region;
        if full && !frame_rect.is_empty() {
            damaged.add(frame_rect);
        }
        // Fresh damage invalidates cached clean/pending pixels of the windows
        // whose visible pixels changed, so the cache can never roll back newer
        // pixels; confirmed pixels behind other guest windows stay available
        // for later reveals. Without a presented layout, fall back to a full
        // invalidation.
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
            self.occlusion.invalidate_region(&damaged);
        }
        self.mark_traffic_damage(&damaged);
        self.damage.union_assign(&damaged);
        self.frame_dirty = true;
        self.frame_times.push_back(now);
        while self.frame_times.len() > 256 {
            self.frame_times.pop_front();
        }
        let event = if full || covers_frame {
            SessionEvent::FullFrame { at_ms: now }
        } else {
            SessionEvent::DamageFrame
        };
        self.feed_session(event, now);
    }

    fn on_rfb_disconnected(&mut self, failure: RfbFailure, now: u64) {
        self.reset_cursor();
        match failure {
            RfbFailure::Transport(message) => {
                self.emit(EngineEffect::RfbDisconnected {
                    message: Some(message),
                });
                self.feed_session(SessionEvent::RfbDisconnected, now);
            }
            RfbFailure::Auth(message) => {
                self.emit(EngineEffect::RfbAuthFailed { message });
                self.feed_session(
                    SessionEvent::RfbFailed {
                        reason: FailureReason::RfbAuth,
                    },
                    now,
                );
            }
            RfbFailure::Protocol(message) => {
                self.emit(EngineEffect::RfbProtocolFailed { message });
                self.feed_session(
                    SessionEvent::RfbFailed {
                        reason: FailureReason::RfbProtocol,
                    },
                    now,
                );
            }
        }
    }

    /// Drains present backend events.
    pub(super) fn drain_present_events(&mut self, now: u64) {
        let events: Vec<PresentEvent> = self.present_rx.try_iter().collect();
        for event in events {
            match event {
                PresentEvent::Input(input) => self.handle_input_event(input, now),
                PresentEvent::SurfaceFocused(surface) => self.on_surface_focused(surface, now),
                PresentEvent::SurfaceBlurred(surface) => self.on_surface_blurred(surface, now),
                PresentEvent::ClosedByUser(surface) => self.on_closed_by_user(surface, now),
                PresentEvent::ResizedByUser { surface, .. }
                | PresentEvent::MovedByUser { surface, .. } => {
                    self.on_geometry_changed_by_user(surface);
                }
                PresentEvent::ResizeActive { surface, active } => {
                    if active {
                        self.active_resizes.insert(surface);
                    } else {
                        self.active_resizes.remove(&surface);
                    }
                    self.frame_dirty = true;
                }
                PresentEvent::GeometrySettled { surface } => {
                    self.on_geometry_settled(surface, now);
                }
                PresentEvent::DragOutFinished {
                    request_id,
                    outcome,
                } => {
                    self.emit(EngineEffect::DragOutFinished {
                        request_id,
                        outcome,
                    });
                }
                PresentEvent::Fault(fault) => {
                    self.emit(EngineEffect::Fault(fault));
                }
            }
        }
    }

    /// Marks stale window feeds after 3 s without updates.
    pub(super) fn check_windows_stale(&mut self, now: u64) {
        let Some(last) = self.last_windows_rx_ms else {
            return;
        };
        if self.windows_stale || now.saturating_sub(last) <= WINDOWS_STALE_AFTER_MS {
            return;
        }
        if matches!(
            *self.session.phase(),
            SessionPhase::Live | SessionPhase::Syncing { .. }
        ) {
            self.windows_stale = true;
            self.feed_session(SessionEvent::WindowsStale, now);
            self.snapshot_dirty = true;
        }
    }

    /// Schedules a host reconciliation Present after a user resize ends so
    /// the host rectangle snaps to whatever final bounds the guest reports
    /// (or returns to the old bounds when the guest rejected the resize).
    pub(super) fn on_geometry_settled(&mut self, surface: SurfaceId, now: u64) {
        self.resize_reconcile
            .insert(surface, now.saturating_add(RESIZE_RECONCILE_DELAY_MS));
        self.occlusion.invalidate_pending();
    }

    /// Marks the frame dirty once a held geometry change is ready to apply
    /// and expires user-resize reconciliation deadlines.
    pub(super) fn advance_geometry_settle(&mut self, now: u64) {
        let ready = self.pending_geometry.values().any(|pending| {
            now.saturating_sub(pending.changed_at_ms) >= GEOMETRY_SETTLE_MS || pending.fresh_damage
        });
        if ready {
            self.frame_dirty = true;
        }
        if self.resize_reconcile.is_empty() {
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
    }

    /// Applies guest-driven placement changes to `layout`, holding existing
    /// surfaces on their previous placement until the bounds have been stable
    /// for [`GEOMETRY_SETTLE_MS`] or fresh frame damage arrived for the new
    /// rectangle. New surfaces, stack changes, view switches and reconfigures
    /// apply immediately. Returns the newly applied surfaces whose geometry
    /// changed and therefore need an expose.
    fn reconcile_geometry(&mut self, layout: &mut Layout, now: u64) -> Vec<(SurfaceId, Rect)> {
        let mut exposed = Vec::new();
        if self.view != StreamView::AppWindows {
            self.settled_placements.clear();
            self.pending_geometry.clear();
            self.clean_fill_dirty.clear();
            self.active_resizes.clear();
            self.geometry_immediate = false;
            return exposed;
        }
        let new_placements = layout.placements.clone();
        let live: BTreeSet<SurfaceId> = new_placements.iter().map(|p| p.surface).collect();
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
            if self.active_resizes.contains(&surface) {
                let changed = placement_geometry_changed(&previous, &placement);
                self.settled_placements.insert(surface, placement.clone());
                self.pending_geometry.remove(&surface);
                if changed {
                    self.invalidate_cached_surface(surface);
                    self.traffic_probe.insert(surface);
                    exposed.push((surface, placement.fb_rect));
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

    /// Builds and sends one presentation plan when the frame is dirty.
    pub(super) fn maybe_present(&mut self, now: u64) {
        if !self.frame_dirty || !self.output_enabled() {
            return;
        }
        let (fb_w, fb_h) = {
            let guard = lock_frame(&self.frame);
            (guard.width, guard.height)
        };
        if fb_w == 0 || fb_h == 0 {
            return;
        }
        let mut tree = self.tree.clone();
        if tree.display_points.w == 0 || tree.display_points.h == 0 {
            tree.display_points = Size {
                w: u32::from(fb_w),
                h: u32::from(fb_h),
            };
        }
        self.update_display_command();
        let mut layout = LayoutSolver::solve(
            &tree,
            &self.registry,
            self.policy,
            self.view,
            &self.host,
            (fb_w, fb_h),
        );
        if layout.display_points.w == 0 || layout.display_points.h == 0 {
            return;
        }
        let geometry_exposed = self.reconcile_geometry(&mut layout, now);
        let geometry_settled = self.pending_geometry.is_empty() && self.resize_reconcile.is_empty();
        let mut damage = std::mem::take(&mut self.damage);
        let mut expose: Vec<(SurfaceId, Rect)> = Vec::new();
        if self.redraw_all {
            damage.add(Rect::new(0, 0, i32::from(fb_w), i32::from(fb_h)));
            for placement in &layout.placements {
                if !placement.fb_rect.is_empty() {
                    expose.push((placement.surface, placement.fb_rect));
                }
            }
            if let Some(mac) = &layout.mac_desktop
                && !mac.fb_rect.is_empty()
            {
                expose.push((mac.surface, mac.fb_rect));
            }
            self.redraw_all = false;
        }
        for (surface, rect) in geometry_exposed {
            if !rect.is_empty() && !expose.iter().any(|(planned, _)| *planned == surface) {
                expose.push((surface, rect));
            }
        }
        let mut current_visible: Vec<(SurfaceId, Rect, DamageRegion)> = layout
            .placements
            .iter()
            .map(|placement| {
                let region = visible_fb_region(&layout, placement.surface);
                (placement.surface, placement.fb_rect, region)
            })
            .collect();
        if let Some(mac) = &layout.mac_desktop {
            let region = visible_fb_region(&layout, mac.surface);
            current_visible.push((mac.surface, mac.fb_rect, region));
        }
        for (surface, fb_rect, region) in &current_visible {
            let reveal = match self.visible_regions.get(surface) {
                Some(previous) => visible_region_grew(region, previous),
                None => true,
            };
            if !reveal {
                continue;
            }
            self.traffic_probe.insert(*surface);
            if !fb_rect.is_empty() && !expose.iter().any(|(planned, _)| planned == surface) {
                expose.push((*surface, *fb_rect));
            }
        }
        self.refresh_traffic_lights(&mut layout, geometry_settled);
        let mut plan_placements = layout.placements.clone();
        if let Some(mac) = &layout.mac_desktop {
            plan_placements.push(mac.clone());
        }
        let geometry_changed = plan_placements != self.presented_placements;
        if damage.is_empty()
            && expose.is_empty()
            && !geometry_changed
            && !self.force_present
            && self.clean_fill_dirty.is_empty()
        {
            self.damage = damage;
            self.frame_dirty = false;
            self.layout = Some(layout);
            for placement in &plan_placements {
                self.apply_surface_identity(placement);
                self.ensure_drop_target(placement.surface);
            }
            return;
        }
        let plan_dims: Vec<(SurfaceId, (u32, u32))> = plan_placements
            .iter()
            .map(|placement| {
                let width = u32::try_from(placement.fb_rect.w.max(0)).unwrap_or(0);
                let height = u32::try_from(placement.fb_rect.h.max(0)).unwrap_or(0);
                (placement.surface, (width, height))
            })
            .collect();
        let dst_size_of = |surface: SurfaceId| -> Option<(u32, u32)> {
            plan_dims
                .iter()
                .find(|(id, _)| *id == surface)
                .map(|(_, dims)| *dims)
        };
        let mut fill_surfaces: BTreeSet<SurfaceId> =
            expose.iter().map(|(surface, _)| *surface).collect();
        fill_surfaces.extend(self.clean_fill_dirty.iter().copied());
        let mut cache_frames = Vec::new();
        let blits = {
            let mut cache_fills = Vec::new();
            for surface in fill_surfaces {
                let Some(id) = cache_id(surface) else {
                    continue;
                };
                let Some(clean) = self.occlusion.clean_region(id) else {
                    continue;
                };
                if clean.is_empty() {
                    continue;
                }
                cache_fills.push((surface, clean));
                if let Some(frame) = self.occlusion.frame(id) {
                    cache_frames.push((surface, frame));
                }
            }
            plan_blits(
                &layout,
                &damage,
                (fb_w, fb_h),
                &dst_size_of,
                &expose,
                &cache_fills,
            )
        };
        self.clean_fill_dirty.clear();
        self.plan_revision = self.plan_revision.saturating_add(1);
        let plan = PresentPlan {
            revision: self.plan_revision,
            view: self.view,
            placements: plan_placements.clone(),
            blits,
            cursor: self.cursor.clone(),
            focus_hint: self.pending_focus_hint.take(),
        };
        let frames = FrameSet::new(Arc::clone(&self.frame), cache_frames);
        if self
            .present_tx
            .send(PresentCommand::Present { plan, frames })
            .is_err()
        {
            self.emit(EngineEffect::Error {
                message: String::from("present backend is not accepting commands"),
            });
        }
        self.presented_placements = plan_placements.clone();
        self.after_present(&plan_placements);
        self.force_present = false;
        self.capture_occlusion(&layout, &damage, &expose, now);
        self.layout = Some(layout);
        self.visible_regions = current_visible
            .into_iter()
            .map(|(surface, _, region)| (surface, region))
            .collect();
        self.damage = DamageRegion::empty();
        self.frame_dirty = false;
    }

    fn after_present(&mut self, placements: &[SurfacePlacement]) {
        let planned: BTreeSet<SurfaceId> = placements
            .iter()
            .map(|placement| placement.surface)
            .collect();
        let to_hide: Vec<SurfaceId> = self
            .visible_surfaces
            .iter()
            .filter(|surface| !planned.contains(surface))
            .copied()
            .collect();
        for surface in to_hide {
            self.present_send(PresentCommand::HideSurface(surface));
            self.visible_surfaces.remove(&surface);
            self.clear_traffic_state(surface);
        }
        for placement in placements {
            if self.visible_surfaces.insert(placement.surface) {
                self.present_send(PresentCommand::ShowSurface(placement.surface));
            }
        }
        for placement in placements {
            self.apply_surface_identity(placement);
            self.ensure_drop_target(placement.surface);
        }
    }

    fn apply_surface_identity(&mut self, placement: &SurfacePlacement) {
        if placement.surface == MAC_DESKTOP_SURFACE_ID {
            return;
        }
        let node = self.tree.node(placement.surface);
        let (title, bundle) = match node {
            Some(node) => {
                let title = node
                    .title
                    .clone()
                    .filter(|title| !title.trim().is_empty())
                    .unwrap_or_else(|| node.key.app.clone());
                (title, node.key.bundle.clone())
            }
            None => (placement.key.app.clone(), placement.key.bundle.clone()),
        };
        if !title.is_empty() && self.titles.get(&placement.surface) != Some(&title) {
            self.present_send(PresentCommand::SetTitle {
                surface: placement.surface,
                title: title.clone(),
            });
            self.titles.insert(placement.surface, title);
        }
        let icon = icon_path_for(&self.icon_dir, &bundle);
        let changed = match self.icons.get(&placement.surface) {
            Some(existing) => existing != &icon,
            None => icon.is_some(),
        };
        if changed {
            self.present_send(PresentCommand::SetIcon {
                surface: placement.surface,
                icon: icon.clone(),
            });
            self.icons.insert(placement.surface, icon);
        }
    }

    fn ensure_drop_target(&mut self, surface: SurfaceId) {
        if self.drop_targets.get(&surface) != Some(&self.drop_to_guest) {
            self.present_send(PresentCommand::SetDropTarget {
                surface,
                enabled: self.drop_to_guest,
            });
            self.drop_targets.insert(surface, self.drop_to_guest);
        }
    }
}

fn region_covers_frame(region: &DamageRegion, frame: Rect) -> bool {
    let mut bounds = Rect::EMPTY;
    let mut area: i64 = 0;
    for &rect in region.rects() {
        let clipped = rect.intersection(frame);
        if clipped.is_empty() {
            continue;
        }
        if clipped == frame {
            return true;
        }
        bounds = bounds.union_bounds(clipped);
        area = area.saturating_add(clipped.area());
    }
    bounds == frame && area >= frame.area()
}

fn icon_path_for(dir: &Path, bundle: &str) -> Option<PathBuf> {
    if bundle.is_empty()
        || bundle == "."
        || bundle == ".."
        || bundle
            .bytes()
            .any(|byte| byte < 0x20 || byte == b'/' || byte == b'\\' || byte == b':')
    {
        return None;
    }
    let path = dir.join(format!("{bundle}.ico"));
    path.is_file().then_some(path)
}
