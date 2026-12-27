//! XDND version 5 drop target for surface windows.
//!
//! The target never blocks the Surface Host Thread: `XdndPosition` is answered
//! synchronously with `XdndStatus` (accept + copy while the `DragSink` accepts
//! and the pointer is inside the presented image), selection data is fetched
//! asynchronously through `ConvertSelection` / `SelectionNotify`, and
//! `XdndDrop` is completed as soon as the URI list is available. Loopback from
//! the backend's own drag-out is declined.

use reims_stream::types::SurfaceId;
use x11rb::protocol::xproto::{
    AtomEnum, CLIENT_MESSAGE_EVENT, ChangeWindowAttributesAux, ClientMessageData,
    ClientMessageEvent, ConnectionExt as _, EventMask, SelectionNotifyEvent,
};

use super::HostState;
use super::pure::{
    MAX_URI_PATHS, XDND_VERSION, parse_uri_list, parse_xdnd_drop, parse_xdnd_enter,
    parse_xdnd_position, property_u32_values, xdnd_enter_offers, xdnd_type_list_offers,
};
use super::window::{xdnd_finished_words, xdnd_status_words};
use crate::present::drop_target::{DropTargetSession, HostDragEvent, HostDragPhase, PresentedRect};

/// Maximum bytes read from the XDND selection property.
const MAX_SELECTION_BYTES: u32 = 512 * 1024;

/// One in-flight inbound drag as seen by the target.
struct ActiveDrag {
    source: u32,
    target_window: u32,
    surface: SurfaceId,
    version: u8,
    offered_uri_list: bool,
    requested: bool,
    paths: Option<Vec<String>>,
    pending_drop: Option<u32>,
    session: Option<DropTargetSession>,
    rejected: bool,
    has_position: bool,
    local: (f64, f64),
    action: u32,
}

/// Drop-target state living on the Surface Host Thread.
#[derive(Default)]
pub(super) struct DropState {
    drag: Option<ActiveDrag>,
}

impl HostState {
    fn surface_for_window(&self, window: u32) -> Option<SurfaceId> {
        self.by_window.get(&window).copied()
    }

    fn send_xdnd_message(&self, destination: u32, type_: u32, data: [u32; 5]) {
        if destination == 0 {
            return;
        }
        let event = ClientMessageEvent {
            response_type: CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window: destination,
            type_,
            data: ClientMessageData::from(data),
        };
        let _ = self
            .conn
            .send_event(false, destination, EventMask::NO_EVENT, event);
    }

    fn send_status(&self, drag: &ActiveDrag, accept: bool) {
        let action = if accept {
            self.atoms.xdnd_action_copy
        } else {
            0
        };
        let data = xdnd_status_words(drag.target_window, accept, accept, action);
        self.send_xdnd_message(drag.source, self.atoms.xdnd_status, data);
    }

    fn send_waiting_status(&self, drag: &ActiveDrag) {
        let data = xdnd_status_words(drag.target_window, false, true, 0);
        self.send_xdnd_message(drag.source, self.atoms.xdnd_status, data);
    }

    fn send_finished(&self, drag: &ActiveDrag, accepted: bool) {
        if drag.version < XDND_VERSION {
            return;
        }
        let action = if accepted {
            self.atoms.xdnd_action_copy
        } else {
            0
        };
        let data = xdnd_finished_words(drag.target_window, accepted, action);
        self.send_xdnd_message(drag.source, self.atoms.xdnd_finished, data);
    }

    fn emit_session_leave(&self, session: &mut DropTargetSession) {
        if session.is_active() && session.accepts() {
            let event = session.leave();
            let _ = (self.sink)(event);
        } else {
            session.reject();
        }
    }

    /// Sends a synthetic `Leave` for the current drag when it targets
    /// `surface` and marks it rejected (the source may still send `XdndDrop`,
    /// which is then answered with a declining `XdndFinished`).
    pub(super) fn drop_target_synthetic_leave(&mut self, surface: Option<SurfaceId>) {
        let Some(mut drag) = self.drop_state.drag.take() else {
            return;
        };
        if surface.is_none_or(|surface| surface == drag.surface) {
            if let Some(mut session) = drag.session.take() {
                self.emit_session_leave(&mut session);
            }
            drag.rejected = true;
        }
        self.drop_state.drag = Some(drag);
    }

    /// Drops any drag state referencing a closed window.
    pub(super) fn drop_target_forget_window(&mut self, surface: SurfaceId, window: u32) {
        let Some(drag) = self.drop_state.drag.take() else {
            return;
        };
        if drag.surface == surface || drag.target_window == window || drag.source == window {
            let mut drag = drag;
            if let Some(mut session) = drag.session.take() {
                self.emit_session_leave(&mut session);
            }
            return;
        }
        self.drop_state.drag = Some(drag);
    }

    /// Releases every drop target resource at shutdown.
    pub(super) fn drop_target_shutdown(&mut self) {
        if let Some(mut drag) = self.drop_state.drag.take()
            && let Some(mut session) = drag.session.take()
        {
            self.emit_session_leave(&mut session);
        }
    }

    /// Handles `DestroyNotify` for a possible drag source window.
    pub(super) fn drop_target_source_destroyed(&mut self, window: u32) {
        let Some(mut drag) = self.drop_state.drag.take() else {
            return;
        };
        if drag.source != window {
            self.drop_state.drag = Some(drag);
            return;
        }
        if let Some(mut session) = drag.session.take() {
            self.emit_session_leave(&mut session);
        }
    }

    /// Routes one XDND client message delivered to a surface window.
    pub(super) fn handle_xdnd_client_message(&mut self, event: &ClientMessageEvent) {
        if event.format != 32 {
            return;
        }
        let data = event.data.as_data32();
        if event.type_ == self.atoms.xdnd_enter {
            self.xdnd_enter(event.window, data);
        } else if event.type_ == self.atoms.xdnd_position {
            self.xdnd_position(event.window, data);
        } else if event.type_ == self.atoms.xdnd_leave {
            self.xdnd_leave(event.window, data);
        } else if event.type_ == self.atoms.xdnd_drop {
            self.xdnd_drop(event.window, data);
        }
    }

    fn xdnd_enter(&mut self, target_window: u32, data: [u32; 5]) {
        let info = parse_xdnd_enter(data);
        if !(3..=XDND_VERSION).contains(&info.version) {
            return;
        }
        let Some(surface) = self.surface_for_window(target_window) else {
            return;
        };
        if let Some(mut previous) = self.drop_state.drag.take()
            && let Some(mut session) = previous.session.take()
        {
            self.emit_session_leave(&mut session);
        }
        let offers = if info.more_types {
            self.read_type_list(info.source)
        } else {
            xdnd_enter_offers(&info, self.atoms.text_uri_list)
        };
        let own_source = self.surface_for_window(info.source).is_some();
        let offered = offers && !own_source;
        let _ = self.conn.change_window_attributes(
            info.source,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
        );
        self.drop_state.drag = Some(ActiveDrag {
            source: info.source,
            target_window,
            surface,
            version: info.version,
            offered_uri_list: offered,
            requested: false,
            paths: None,
            pending_drop: None,
            session: None,
            rejected: false,
            has_position: false,
            local: (0.0, 0.0),
            action: 0,
        });
    }

    fn read_type_list(&self, source: u32) -> bool {
        let Ok(cookie) = self.conn.get_property(
            false,
            source,
            self.atoms.xdnd_type_list,
            AtomEnum::ATOM,
            0,
            1024,
        ) else {
            return false;
        };
        let Ok(reply) = cookie.reply() else {
            return false;
        };
        if reply.format != 32 || reply.type_ != u32::from(AtomEnum::ATOM) {
            return false;
        }
        let types = property_u32_values(&reply.value, reply.value_len);
        xdnd_type_list_offers(&types, self.atoms.text_uri_list)
    }

    fn xdnd_position(&mut self, target_window: u32, data: [u32; 5]) {
        let Some(mut drag) = self.drop_state.drag.take() else {
            return;
        };
        let position = parse_xdnd_position(data);
        if drag.target_window != target_window || drag.source != position.source {
            self.drop_state.drag = Some(drag);
            return;
        }
        let translated = self
            .conn
            .translate_coordinates(
                self.screen.root,
                target_window,
                position.root_x,
                position.root_y,
            )
            .ok()
            .and_then(|cookie| cookie.reply().ok());
        let Some(reply) = translated.filter(|reply| reply.same_screen) else {
            self.send_status(&drag, false);
            self.drop_state.drag = Some(drag);
            return;
        };
        drag.has_position = true;
        drag.local = (f64::from(reply.dst_x), f64::from(reply.dst_y));
        drag.action = position.action;
        if drag.paths.is_none() && !drag.requested && drag.offered_uri_list {
            let _ = self.conn.convert_selection(
                target_window,
                self.atoms.xdnd_selection,
                self.atoms.text_uri_list,
                self.atoms.xdnd_data,
                position.time,
            );
            drag.requested = true;
        }
        self.advance_drag(drag);
    }

    fn advance_drag(&mut self, mut drag: ActiveDrag) {
        let loopback = self
            .drag_out_running
            .load(std::sync::atomic::Ordering::Relaxed)
            || self.surface_for_window(drag.source).is_some();
        if !drag.offered_uri_list
            || drag.rejected
            || loopback
            || !self.windows.contains_key(&drag.surface)
        {
            self.send_status(&drag, false);
            self.drop_state.drag = Some(drag);
            return;
        }
        let enabled = self
            .drop_enabled
            .get(&drag.surface)
            .copied()
            .unwrap_or(false);
        if !enabled {
            drag.rejected = true;
            self.send_status(&drag, false);
            self.drop_state.drag = Some(drag);
            return;
        }
        if drag.paths.is_none() {
            if !drag.requested {
                let _ = self.conn.convert_selection(
                    drag.target_window,
                    self.atoms.xdnd_selection,
                    self.atoms.text_uri_list,
                    self.atoms.xdnd_data,
                    0_u32,
                );
                drag.requested = true;
            }
            self.send_waiting_status(&drag);
            self.drop_state.drag = Some(drag);
            return;
        }
        let Some(win) = self.windows.get(&drag.surface) else {
            self.drop_state.drag = Some(drag);
            return;
        };
        let presented: PresentedRect = win.drop_presented();
        let display = self.display;
        if display.w == 0 || display.h == 0 {
            drag.rejected = true;
            self.send_status(&drag, false);
            self.drop_state.drag = Some(drag);
            return;
        }
        let paths = drag.paths.clone().unwrap_or_default();
        if paths.is_empty() {
            drag.rejected = true;
            self.send_status(&drag, false);
            self.drop_state.drag = Some(drag);
            return;
        }
        if drag.session.is_none() {
            let mut session = DropTargetSession::begin(drag.surface, presented, true);
            let event = session.enter(display, drag.local, &paths, true);
            let accepted = (self.sink)(event);
            if !accepted {
                session.reject();
                drag.rejected = true;
                self.send_status(&drag, false);
                self.drop_state.drag = Some(drag);
                return;
            }
            drag.session = Some(session);
        } else {
            let event = drag
                .session
                .as_mut()
                .map(|session| session.over(display, drag.local));
            if let Some(event) = event {
                let accepted = (self.sink)(event);
                if !accepted {
                    drag.session = None;
                    drag.rejected = true;
                    self.send_status(&drag, false);
                    self.drop_state.drag = Some(drag);
                    return;
                }
            }
        }
        let offered = drag
            .session
            .as_ref()
            .is_some_and(DropTargetSession::is_offered);
        let copy_requested = drag.action == self.atoms.xdnd_action_copy || drag.action == 0;
        let accept = offered && copy_requested;
        self.send_status(&drag, accept);
        self.drop_state.drag = Some(drag);
    }

    fn xdnd_leave(&mut self, target_window: u32, data: [u32; 5]) {
        let Some(mut drag) = self.drop_state.drag.take() else {
            return;
        };
        if drag.target_window != target_window || drag.source != data[0] {
            self.drop_state.drag = Some(drag);
            return;
        }
        if let Some(mut session) = drag.session.take() {
            self.emit_session_leave(&mut session);
        }
    }

    fn xdnd_drop(&mut self, target_window: u32, data: [u32; 5]) {
        let Some(mut drag) = self.drop_state.drag.take() else {
            return;
        };
        let (source, time) = parse_xdnd_drop(data);
        if drag.target_window != target_window || drag.source != source {
            self.drop_state.drag = Some(drag);
            return;
        }
        if drag.paths.is_none() && drag.offered_uri_list && !drag.rejected && !drag.requested {
            let _ = self.conn.convert_selection(
                target_window,
                self.atoms.xdnd_selection,
                self.atoms.text_uri_list,
                self.atoms.xdnd_data,
                time,
            );
            drag.requested = true;
        }
        if drag.paths.is_none() && drag.offered_uri_list && !drag.rejected {
            drag.pending_drop = Some(time);
            self.drop_state.drag = Some(drag);
            return;
        }
        self.complete_drop(drag);
    }

    fn complete_drop(&mut self, mut drag: ActiveDrag) {
        let loopback = self
            .drag_out_running
            .load(std::sync::atomic::Ordering::Relaxed)
            || self.surface_for_window(drag.source).is_some();
        let paths_empty = drag.paths.as_ref().is_none_or(Vec::is_empty);
        if drag.rejected || !drag.offered_uri_list || loopback || paths_empty {
            self.reject_drop(&mut drag);
            return;
        }
        let Some(mut session) = drag.session.take() else {
            self.send_finished(&drag, false);
            return;
        };
        if !session.accepts() {
            drag.session = Some(session);
            self.reject_drop(&mut drag);
            return;
        }
        let copy_requested = drag.action == self.atoms.xdnd_action_copy || drag.action == 0;
        let display = self.display;
        let event = session.drop(display, drag.local);
        if event.in_image && copy_requested {
            let accepted = (self.sink)(event);
            self.send_finished(&drag, accepted);
        } else {
            let session_id = event.session;
            let leave = HostDragEvent {
                session: session_id,
                phase: HostDragPhase::Leave,
                display_index: 0,
                norm_x: 0.0,
                norm_y: 0.0,
                in_image: false,
                paths: Vec::new(),
            };
            let _ = (self.sink)(leave);
            self.send_finished(&drag, false);
        }
    }

    fn reject_drop(&mut self, drag: &mut ActiveDrag) {
        if let Some(mut session) = drag.session.take() {
            self.emit_session_leave(&mut session);
        }
        self.send_finished(drag, false);
    }

    /// Handles the `SelectionNotify` carrying an XDND URI list.
    pub(super) fn handle_selection_notify(&mut self, event: &SelectionNotifyEvent) {
        if event.selection != self.atoms.xdnd_selection || event.target != self.atoms.text_uri_list
        {
            return;
        }
        let Some(mut drag) = self.drop_state.drag.take() else {
            return;
        };
        if event.requestor != drag.target_window {
            self.drop_state.drag = Some(drag);
            return;
        }
        let paths = if event.property == 0 {
            Vec::new()
        } else {
            self.read_uri_property(event.requestor, event.property)
        };
        drag.paths = Some(paths);
        if drag.pending_drop.take().is_some() {
            self.complete_drop(drag);
        } else if drag.has_position {
            self.advance_drag(drag);
        } else {
            self.drop_state.drag = Some(drag);
        }
    }

    fn read_uri_property(&self, window: u32, property: u32) -> Vec<String> {
        let long_length = MAX_SELECTION_BYTES.div_ceil(4);
        let reply = self
            .conn
            .get_property(false, window, property, AtomEnum::ANY, 0, long_length)
            .ok()
            .and_then(|cookie| cookie.reply().ok());
        let _ = self.conn.delete_property(window, property);
        let Some(reply) = reply else {
            return Vec::new();
        };
        if reply.format != 8
            || reply.bytes_after != 0
            || reply.type_ == self.atoms.incr
            || reply.type_ == u32::from(AtomEnum::ATOM)
        {
            return Vec::new();
        }
        let bytes = reply.value;
        if bytes.len() > usize::try_from(MAX_SELECTION_BYTES).unwrap_or(usize::MAX) {
            return Vec::new();
        }
        let mut paths = parse_uri_list(&bytes);
        paths.truncate(MAX_URI_PATHS);
        paths
    }
}
