//! Input routing, buffering and best-effort guest actions.

use reims_stream::input::{HostInputEvent, InputBatch, PointerButton};
use reims_stream::layout::{WindowNode, WindowRole};
use reims_stream::session_sm::{SessionEvent, SessionPhase};
use reims_stream::types::{Rect, Size, StreamView, SurfaceId};

use crate::stream_engine::qmp_mux::QmpPriority;

use super::runtime::{Engine, PendingFocusActivation, PendingInput};
use super::types::EngineEffect;

/// Maximum number of input items buffered while paused or waking.
const INPUT_BUFFER_CAP: usize = 32;
/// Lowest application surface id (`app_surface_id(0) + 1`).
const FIRST_APP_SURFACE_ID: u64 = 1_u64 << 32;
/// Delay before a synthetic titlebar activation click is dispatched so a
/// forwarded click that caused the focus can cancel it.
const FOCUS_ACTIVATION_DELAY_MS: u64 = 40;
/// Small windows are not worth a synthetic activation click.
const ACTIVATION_MIN_WIDTH: i32 = 80;
const ACTIVATION_MIN_HEIGHT: i32 = 28;
/// Guest points past the traffic-light cluster on the title band.
const ACTIVATION_MIN_X_OFFSET: i32 = 90;

impl Engine {
    /// Handles one host input event from the present backend.
    pub(super) fn handle_input_event(&mut self, event: HostInputEvent, now: u64) {
        match event {
            HostInputEvent::Focus { surface } => self.on_surface_focused(surface, now),
            HostInputEvent::Blur { surface } => self.on_surface_blurred(surface, now),
            HostInputEvent::Leave { .. } => {}
            other => {
                if let HostInputEvent::PointerButton {
                    surface,
                    down: true,
                    ..
                } = &other
                {
                    self.cancel_focus_activation(*surface);
                }
                let is_move = matches!(other, HostInputEvent::PointerMove { .. });
                if !is_move && !matches!(other, HostInputEvent::PointerButton { .. }) {
                    self.flush_focus_activation(now);
                }
                self.last_input_ms = Some(now);
                self.feed_session(SessionEvent::UserInput { at_ms: now }, now);
                let layout = self.layout.as_ref();
                self.input.translate(&other, layout, now);
                if !is_move {
                    self.drain_input_batches(now);
                }
            }
        }
    }

    /// Records a focused surface and schedules a plan focus hint.
    pub(super) fn on_surface_focused(&mut self, surface: SurfaceId, now: u64) {
        self.last_input_ms = Some(now);
        self.feed_session(SessionEvent::UserInput { at_ms: now }, now);
        if self.focused_surface == Some(surface) {
            self.update_modifier_context();
            return;
        }
        self.focused_surface = Some(surface);
        self.pending_focus_hint = Some(surface);
        self.update_modifier_context();
        self.schedule_focus_activation(surface, now);
    }

    /// Releases every held key and button when a surface loses focus.
    pub(super) fn on_surface_blurred(&mut self, surface: SurfaceId, now: u64) {
        if self.focused_surface == Some(surface) {
            self.focused_surface = None;
            self.update_modifier_context();
        }
        self.focus_activation = None;
        let batches = self.input.flush_all_releases(now);
        self.dispatch_batches(batches);
    }

    fn schedule_focus_activation(&mut self, surface: SurfaceId, now: u64) {
        self.focus_activation = None;
        if self.view != StreamView::AppWindows {
            return;
        }
        let Some(node) = self.tree.node(surface) else {
            return;
        };
        if !matches!(node.role, WindowRole::App) {
            return;
        }
        if activation_point(node, self.tree.display_points).is_none() {
            return;
        }
        self.focus_activation = Some(PendingFocusActivation {
            surface,
            due_ms: now.saturating_add(FOCUS_ACTIVATION_DELAY_MS),
        });
    }

    fn cancel_focus_activation(&mut self, surface: SurfaceId) {
        if self
            .focus_activation
            .is_some_and(|pending| pending.surface == surface)
        {
            self.focus_activation = None;
        }
    }

    /// Dispatches a pending synthetic focus activation once its delay elapsed.
    pub(super) fn advance_focus_activation(&mut self, now: u64) {
        if let Some(pending) = self.focus_activation
            && now >= pending.due_ms
        {
            self.flush_focus_activation(now);
        }
    }

    fn flush_focus_activation(&mut self, now: u64) {
        let Some(pending) = self.focus_activation.take() else {
            return;
        };
        if self.focused_surface != Some(pending.surface) {
            return;
        }
        self.emit_synthetic_titlebar_click(pending.surface, now);
    }

    fn emit_synthetic_titlebar_click(&mut self, surface: SurfaceId, now: u64) {
        let Some(node) = self.tree.node(surface).cloned() else {
            return;
        };
        let Some((guest_x, guest_y)) = activation_point(&node, self.tree.display_points) else {
            return;
        };
        let Some(placement) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.placements.iter().find(|p| p.surface == surface))
        else {
            return;
        };
        let visible = placement.visible_rect;
        if visible.w <= 0 || visible.h <= 0 {
            return;
        }
        let surface_w = u32::try_from(visible.w).unwrap_or(0);
        let surface_h = u32::try_from(visible.h).unwrap_or(0);
        if surface_w == 0 || surface_h == 0 {
            return;
        }
        let client_x = guest_x - f64::from(visible.x);
        let client_y = guest_y - f64::from(visible.y);
        let events = [
            HostInputEvent::PointerMove {
                surface,
                x: client_x,
                y: client_y,
                surface_w,
                surface_h,
            },
            HostInputEvent::PointerButton {
                surface,
                button: PointerButton::Left,
                down: true,
            },
            HostInputEvent::PointerButton {
                surface,
                button: PointerButton::Left,
                down: false,
            },
        ];
        for event in &events {
            let layout = self.layout.as_ref();
            self.input.translate(event, layout, now);
        }
        // Flush the click's cadence-spaced batches immediately so later key
        // events are queued after the click in the QMP input order.
        let mut clock = now;
        for _ in 0..32 {
            let batches = self.input.drain_due(clock);
            if batches.is_empty() {
                let Some(next) = self.input.next_due_ms() else {
                    break;
                };
                clock = if next > clock {
                    next
                } else {
                    clock.saturating_add(1)
                };
                continue;
            }
            for batch in batches {
                self.send_input_batch(batch, false);
            }
        }
    }

    /// Drains input batches whose cadence expired.
    pub(super) fn drain_input_batches(&mut self, now: u64) {
        let batches = self.input.drain_due(now);
        self.dispatch_batches(batches);
    }

    fn dispatch_batches(&mut self, batches: Vec<InputBatch>) {
        for batch in batches {
            self.send_input_batch(batch, false);
        }
    }

    fn send_input_batch(&mut self, batch: InputBatch, force: bool) {
        if let Some(text) = batch.text() {
            self.deliver_pending_input(PendingInput::Text(text), force);
        }
        if let Some(command) = batch.to_qmp_command() {
            self.deliver_pending_input(PendingInput::Qmp(command), force);
        }
    }

    fn deliver_pending_input(&mut self, item: PendingInput, force: bool) {
        if force {
            self.send_now(item);
            return;
        }
        if self.input_delivery_allowed() {
            self.send_now(item);
            return;
        }
        match *self.session.phase() {
            SessionPhase::Paused { .. } | SessionPhase::Waking => {
                if self.pending_input.len() >= INPUT_BUFFER_CAP {
                    self.pending_input.pop_front();
                }
                self.pending_input.push_back(item);
            }
            _ => {}
        }
    }

    fn send_now(&mut self, item: PendingInput) {
        match item {
            PendingInput::Qmp(command) => {
                let receiver = self.qmp.request(QmpPriority::Input, command);
                self.input_replies.push(receiver);
            }
            PendingInput::Text(text) => {
                self.emit(EngineEffect::TypeText { text });
            }
        }
    }

    /// Flushes input buffered during pause/wake in arrival order.
    pub(super) fn flush_pending_inputs(&mut self) {
        let items: Vec<PendingInput> = self.pending_input.drain(..).collect();
        for item in items {
            self.send_now(item);
        }
    }

    /// Releases all held inputs and sends them immediately (before QMP stop).
    pub(super) fn flush_inputs_now(&mut self, now: u64) {
        let batches = self.input.flush_all_releases(now);
        for batch in batches {
            self.send_input_batch(batch, true);
        }
    }

    /// Best-effort close of a surface window: sends Cmd+W to the guest for
    /// application windows and reports the event to the lifecycle.
    pub(super) fn on_closed_by_user(&mut self, surface: SurfaceId, _now: u64) {
        self.emit(EngineEffect::ClosedByUser { surface });
        if surface < FIRST_APP_SURFACE_ID {
            return;
        }
        let events = vec![
            key_event("meta_l", true),
            key_event("w", true),
            key_event("w", false),
            key_event("meta_l", false),
        ];
        let receiver = self.qmp.input_events(events);
        self.input_replies.push(receiver);
    }

    /// Reports a user move/resize; the backend owns the host position, so no
    /// redraw or layout change is triggered.
    pub(super) fn on_geometry_changed_by_user(&mut self, surface: SurfaceId) {
        self.emit(EngineEffect::GeometryChangedByUser { surface });
    }
}

/// Chooses a guest title-band point that is not on the traffic lights and
/// lies inside the visible part of the window.
fn activation_point(node: &WindowNode, display: Size) -> Option<(f64, f64)> {
    if !node.visible {
        return None;
    }
    let display_rect = Rect::new(
        0,
        0,
        i32::try_from(display.w).ok()?,
        i32::try_from(display.h).ok()?,
    );
    let visible = node.bounds.intersection(display_rect);
    if visible.w < ACTIVATION_MIN_WIDTH || visible.h < ACTIVATION_MIN_HEIGHT {
        return None;
    }
    let desired_x = (node.bounds.x + node.bounds.w / 2)
        .max(node.bounds.x.saturating_add(ACTIVATION_MIN_X_OFFSET));
    let x = desired_x.clamp(visible.x, visible.right().saturating_sub(1));
    let y = node
        .bounds
        .y
        .saturating_add(10)
        .clamp(visible.y, visible.bottom().saturating_sub(1));
    Some((f64::from(x), f64::from(y)))
}

fn key_event(qcode: &str, down: bool) -> serde_json::Value {
    serde_json::json!({
        "type": "key",
        "data": {
            "down": down,
            "key": { "type": "qcode", "data": qcode },
        },
    })
}
