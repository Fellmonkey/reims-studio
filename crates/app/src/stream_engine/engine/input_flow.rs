//! Input routing, buffering and best-effort guest actions.

use reims_stream::input::{HostInputEvent, InputBatch};
use reims_stream::session_sm::{SessionEvent, SessionPhase};
use reims_stream::types::SurfaceId;

use crate::stream_engine::qmp_mux::QmpPriority;

use super::runtime::{Engine, PendingInput};
use super::types::EngineEffect;

/// Maximum number of input items buffered while paused or waking.
const INPUT_BUFFER_CAP: usize = 32;
/// Lowest application surface id (`app_surface_id(0) + 1`).
const FIRST_APP_SURFACE_ID: u64 = 1_u64 << 32;

impl Engine {
    /// Handles one host input event from the present backend.
    pub(super) fn handle_input_event(&mut self, event: HostInputEvent, now: u64) {
        match event {
            HostInputEvent::Focus { surface } => self.on_surface_focused(surface, now),
            HostInputEvent::Blur { surface } => self.on_surface_blurred(surface, now),
            HostInputEvent::Leave { .. } => {}
            other => {
                self.last_input_ms = Some(now);
                self.feed_session(SessionEvent::UserInput { at_ms: now }, now);
                let layout = self.layout.as_ref();
                self.input.translate(&other, layout, now);
                self.drain_input_batches(now);
            }
        }
    }

    /// Records a focused surface and schedules a plan focus hint.
    pub(super) fn on_surface_focused(&mut self, surface: SurfaceId, now: u64) {
        self.last_input_ms = Some(now);
        self.feed_session(SessionEvent::UserInput { at_ms: now }, now);
        if self.focused_surface == Some(surface) {
            return;
        }
        self.focused_surface = Some(surface);
        self.pending_focus_hint = Some(surface);
    }

    /// Releases every held key and button when a surface loses focus.
    pub(super) fn on_surface_blurred(&mut self, surface: SurfaceId, now: u64) {
        if self.focused_surface == Some(surface) {
            self.focused_surface = None;
        }
        let batches = self.input.flush_all_releases(now);
        self.dispatch_batches(batches);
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

    /// Reports a user move/resize and marks all surfaces for a redraw so the
    /// next plan reapplies the guest bounds.
    pub(super) fn on_geometry_changed_by_user(&mut self, surface: SurfaceId) {
        self.emit(EngineEffect::GeometryChangedByUser { surface });
        self.mark_redraw_all();
    }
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
