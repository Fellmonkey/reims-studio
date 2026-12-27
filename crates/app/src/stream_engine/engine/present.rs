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
use reims_stream::layout::{LayoutSolver, SurfaceLifecycle, WindowTree, visible_fb_region};
use reims_stream::session_sm::{FailureReason, SessionEvent, SessionPhase};
use reims_stream::types::{
    MAC_DESKTOP_SURFACE_ID, MENUBAR_SURFACE_ID, Rect, Size, StreamView, SurfaceId, WindowEvent,
};

use super::rfb_io::{RfbFailure, RfbNotice};
use super::runtime::{Engine, lock_frame};
use super::types::EngineEffect;
use super::window_feed::WindowUpdate;

/// First application surface id (`app_surface_id(0) + 1`).
const FIRST_APP_SURFACE_ID: u64 = 1_u64 << 32;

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
        let mut snapshot_seq = None;
        if update.snapshot_changed
            && let Some(snapshot) = update.snapshot
        {
            let seq = snapshot.seq;
            self.window_snapshot = Some(snapshot);
            self.last_snapshot_seq = seq;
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
            if was_stale {
                self.feed_session(SessionEvent::WindowsFresh, now);
            }
            self.feed_session(SessionEvent::WindowsSnapshot { seq, at_ms: now }, now);
            self.mark_redraw_all();
        } else {
            if was_stale {
                self.feed_session(SessionEvent::WindowsFresh, now);
            }
            if self.last_activate.is_some() {
                self.update_modifier_context();
            }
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
        let stack_changed = self.occlusion.observe_stack(&ordered_ids, now);
        if let Some(snapshot) = &snapshot {
            self.occlusion.confirm(snapshot.seq, now);
        }
        self.tree = tree;
        self.update_display_command();
        self.update_modifier_context();
        if stack_changed {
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
                    self.invalidate_surface_occlusion(surface);
                }
                SurfaceLifecycle::Close(surface) => {
                    self.present_send(PresentCommand::CloseSurface(surface));
                    self.visible_surfaces.remove(&surface);
                    self.drop_targets.remove(&surface);
                    self.titles.remove(&surface);
                    self.icons.remove(&surface);
                    if self.focused_surface == Some(surface) {
                        self.focused_surface = None;
                    }
                    self.invalidate_surface_occlusion(surface);
                }
                SurfaceLifecycle::Update(_state) => {}
            }
        }
    }

    fn invalidate_surface_occlusion(&mut self, surface: SurfaceId) {
        if let Some(window_id) = surface_window_id(surface) {
            self.occlusion.invalidate(window_id);
            self.surface_geometry.remove(&window_id);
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
        let bundle = self.front_app().map(|front| front.bundle);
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
            }
            self.visible_surfaces.clear();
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
        self.damage.union_assign(&region);
        if full && !frame_rect.is_empty() {
            self.damage.add(frame_rect);
        }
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
        let snapshot_seq = self
            .window_snapshot
            .as_ref()
            .map_or(self.last_snapshot_seq, |snapshot| snapshot.seq);
        let mut tree = self.tree.clone();
        if tree.display_points.w == 0 || tree.display_points.h == 0 {
            tree.display_points = Size {
                w: u32::from(fb_w),
                h: u32::from(fb_h),
            };
        }
        self.update_display_command();
        let layout = LayoutSolver::solve(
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
        if damage.is_empty() && expose.is_empty() {
            self.damage = damage;
            self.frame_dirty = false;
            self.layout = Some(layout);
            return;
        }
        let mut plan_placements = layout.placements.clone();
        if let Some(mac) = &layout.mac_desktop {
            plan_placements.push(mac.clone());
        }
        let mut cache_fills: Vec<(SurfaceId, DamageRegion)> = Vec::new();
        let mut cache_buffers = Vec::new();
        for placement in &layout.placements {
            let Some(window_id) = surface_window_id(placement.surface) else {
                continue;
            };
            if self.surface_geometry.insert(window_id, placement.fb_rect) != Some(placement.fb_rect)
            {
                self.occlusion.invalidate(window_id);
            }
            if let Some(clean) = self
                .occlusion
                .clean_region(window_id)
                .filter(|region| !region.is_empty())
                && let Some((buffer, _ops)) = self.occlusion.fill_ops(window_id, clean, (0, 0), 0)
            {
                cache_fills.push((placement.surface, clean.clone()));
                cache_buffers.push((placement.surface, buffer));
            }
        }
        let cache_refs: Vec<(SurfaceId, &DamageRegion)> = cache_fills
            .iter()
            .map(|(surface, region)| (*surface, region))
            .collect();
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
        let blits = plan_blits(
            &layout,
            &damage,
            (fb_w, fb_h),
            &dst_size_of,
            &expose,
            &cache_refs,
        );
        {
            let frame = Arc::clone(&self.frame);
            let master = lock_frame(&frame);
            for placement in &layout.placements {
                let Some(window_id) = surface_window_id(placement.surface) else {
                    continue;
                };
                let visible = visible_fb_region(&layout, placement.surface);
                if visible.is_empty() {
                    continue;
                }
                self.occlusion.capture(
                    window_id,
                    placement.fb_rect,
                    &visible,
                    &master,
                    snapshot_seq,
                    now,
                );
            }
        }
        self.plan_revision = self.plan_revision.saturating_add(1);
        let plan = PresentPlan {
            revision: self.plan_revision,
            view: self.view,
            placements: plan_placements.clone(),
            blits,
            cursor: self.cursor.clone(),
            focus_hint: self.pending_focus_hint.take(),
        };
        let frames = FrameSet::new(Arc::clone(&self.frame), cache_buffers);
        if self
            .present_tx
            .send(PresentCommand::Present { plan, frames })
            .is_err()
        {
            self.emit(EngineEffect::Error {
                message: String::from("present backend is not accepting commands"),
            });
        }
        self.after_present(&plan_placements);
        self.layout = Some(layout);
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

fn surface_window_id(surface: SurfaceId) -> Option<u32> {
    if surface == MENUBAR_SURFACE_ID || surface == MAC_DESKTOP_SURFACE_ID {
        return None;
    }
    if surface < FIRST_APP_SURFACE_ID {
        return None;
    }
    let low = u32::try_from(surface & u64::from(u32::MAX)).ok()?;
    (low != 0).then_some(low)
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
