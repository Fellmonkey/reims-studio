//! Wayland drag-and-drop: incoming `wl_data_device` drops and outgoing
//! `wl_data_source` drags on the surface host thread.

use std::fs::File;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use calloop::generic::NoIoDrop;
use calloop::{PostAction, RegistrationToken};
use reims_stream::types::{Rect, SurfaceId};
use smithay_client_toolkit::data_device_manager::data_device::{DataDevice, DataDeviceHandler};
use smithay_client_toolkit::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use smithay_client_toolkit::data_device_manager::data_source::{DataSourceHandler, DragSource};
use wayland_client::Proxy;
use wayland_client::protocol::wl_data_device::WlDataDevice;
use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::wl_data_source::WlDataSource;
use wayland_client::protocol::wl_surface::WlSurface;

use super::super::drop_target::{DropTargetSession, HostDragEvent, HostDragPhase, PresentedRect};
use super::super::{DragOutRequest, DragOutStatus, PresentEvent, PresentFault};
use super::host::HostState;
use super::uri;

/// Time allowed for the source to finish writing a URI list after enter.
const URI_LIST_WAIT: Duration = Duration::from_secs(5);
/// Minimum interval between forwarded `Over` drag events.
const OVER_INTERVAL: Duration = Duration::from_millis(40);
/// Upper bound for one host drag-out before it is cancelled.
const DRAG_OUT_TIMEOUT: Duration = Duration::from_secs(300);
/// Chunk size for non-blocking writes into the source pipe.
const WRITE_CHUNK: usize = 4096;
/// MIME type used for file drags.
const URI_LIST_MIME: &str = "text/uri-list";

/// One live incoming drag session.
pub(super) struct DragInSession {
    pub(super) surface: SurfaceId,
    pub(super) seat_index: usize,
    pub(super) offer: DragOffer,
    pub(super) serial: u32,
    pub(super) mime: String,
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) presented: PresentedRect,
    pub(super) buffer: Vec<u8>,
    pub(super) eof: bool,
    pub(super) dropped: bool,
    pub(super) left: bool,
    pub(super) accepted: bool,
    pub(super) target: Option<DropTargetSession>,
    pub(super) read_token: Option<RegistrationToken>,
    pub(super) read_id: u64,
    pub(super) entered_at: Instant,
    pub(super) last_over_at: Option<Instant>,
}

/// One live outgoing drag session.
pub(super) struct DragOutState {
    pub(super) request_id: u64,
    pub(super) origin_surface: SurfaceId,
    pub(super) source: DragSource,
    pub(super) close_origin_on_finish: bool,
    pub(super) drop_performed: bool,
    pub(super) selected_action: Option<DndAction>,
    pub(super) data: Vec<u8>,
    pub(super) started_at: Instant,
}

/// One pending write of URI-list bytes into a source pipe.
pub(super) struct PendingWrite {
    pub(super) id: u64,
    pub(super) data: Vec<u8>,
    pub(super) offset: usize,
    pub(super) token: Option<RegistrationToken>,
}

fn decline_offer(offer: &DragOffer, serial: u32) {
    offer.accept_mime_type(serial, None);
    offer.set_actions(DndAction::None, DndAction::None);
}

fn synthetic_leave_event(session: u64) -> HostDragEvent {
    HostDragEvent {
        session,
        phase: HostDragPhase::Leave,
        display_index: 0,
        norm_x: 0.0,
        norm_y: 0.0,
        in_image: false,
        paths: Vec::new(),
    }
}

impl HostState {
    fn seat_index_for_device(&self, device: &WlDataDevice) -> Option<usize> {
        self.seats.iter().position(|entry| {
            entry
                .data_device
                .as_ref()
                .is_some_and(|data_device| data_device.inner() == device)
        })
    }

    fn drag_offer_for_device(&self, seat_index: usize) -> Option<DragOffer> {
        let data_device: &DataDevice = self.seats.get(seat_index)?.data_device.as_ref()?;
        data_device.data().drag_offer()
    }

    fn surface_id_for_wl(&self, wl_surface: &WlSurface) -> Option<SurfaceId> {
        self.surfaces
            .iter()
            .find(|(_, state)| state.wl_surface == *wl_surface)
            .map(|(id, _)| *id)
    }

    fn drag_enter(&mut self, device: &WlDataDevice, x: f64, y: f64, wl_surface: &WlSurface) {
        let Some(seat_index) = self.seat_index_for_device(device) else {
            return;
        };
        let Some(offer) = self.drag_offer_for_device(seat_index) else {
            return;
        };
        let Some(surface) = self.surface_id_for_wl(wl_surface) else {
            decline_offer(&offer, offer.serial);
            return;
        };
        if self.drag_in.is_some() {
            self.close_drag_in(false, true);
        }
        let serial = offer.serial;
        let mime = offer.with_mime_types(|mimes| {
            mimes
                .iter()
                .find(|mime| mime.eq_ignore_ascii_case(URI_LIST_MIME))
                .cloned()
        });
        let enabled = self.drop_enabled.get(&surface).copied().unwrap_or(false);
        let display_ok = self.display_size.w > 0 && self.display_size.h > 0;
        let surface_state = match self.surfaces.get(&surface) {
            Some(state) => state,
            None => return,
        };
        let surface_ok = surface_state.visible;
        let Some(mime) = mime else {
            decline_offer(&offer, serial);
            return;
        };
        if self.drag_out.is_some() || !enabled || !display_ok || !surface_ok {
            decline_offer(&offer, serial);
            return;
        }
        let (width, height) = surface_state.pointer_size();
        let (Ok(width), Ok(height)) = (i32::try_from(width), i32::try_from(height)) else {
            decline_offer(&offer, serial);
            return;
        };
        let presented = PresentedRect {
            image_rect: Rect::new(0, 0, width, height),
            presented: surface_state.visible_rect,
        };
        offer.accept_mime_type(serial, Some(mime.clone()));
        offer.set_actions(DndAction::Copy, DndAction::Copy);
        let Ok(pipe) = offer.receive(mime.clone()) else {
            decline_offer(&offer, serial);
            return;
        };
        let read_id = self.next_read_id;
        self.next_read_id = self.next_read_id.wrapping_add(1).max(1);
        let token = self.loop_handle.insert_source(
            pipe,
            move |(), file: &mut NoIoDrop<File>, state: &mut HostState| {
                state.on_drag_read(read_id, file)
            },
        );
        let Ok(token) = token else {
            decline_offer(&offer, serial);
            return;
        };
        self.drag_in = Some(DragInSession {
            surface,
            seat_index,
            offer,
            serial,
            mime,
            x,
            y,
            presented,
            buffer: Vec::new(),
            eof: false,
            dropped: false,
            left: false,
            accepted: false,
            target: None,
            read_token: Some(token),
            read_id,
            entered_at: Instant::now(),
            last_over_at: None,
        });
    }

    fn drag_motion(&mut self, device: &WlDataDevice, x: f64, y: f64) {
        let Some(seat_index) = self.seat_index_for_device(device) else {
            return;
        };
        let display = self.display_size;
        let sink = Arc::clone(&self.sink);
        let Some(session) = self.drag_in.as_mut() else {
            return;
        };
        if session.seat_index != seat_index {
            return;
        }
        session.x = x;
        session.y = y;
        if !session.accepted {
            return;
        }
        let Some(target) = session.target.as_mut() else {
            return;
        };
        let now = Instant::now();
        if let Some(last) = session.last_over_at
            && now.duration_since(last) < OVER_INTERVAL
        {
            return;
        }
        session.last_over_at = Some(now);
        let event = target.over(display, (x, y));
        let accepted = sink(event);
        if !accepted {
            target.reject();
            decline_offer(&session.offer, session.serial);
            session.accepted = false;
            session.target = None;
            return;
        }
        if target.is_offered() {
            session
                .offer
                .accept_mime_type(session.serial, Some(session.mime.clone()));
            session.offer.set_actions(DndAction::Copy, DndAction::Copy);
        } else {
            decline_offer(&session.offer, session.serial);
        }
    }

    fn drag_leave(&mut self, device: &WlDataDevice) {
        let Some(seat_index) = self.seat_index_for_device(device) else {
            return;
        };
        if let Some(session) = self.drag_in.as_mut()
            && session.seat_index == seat_index
            && session.dropped
            && !session.eof
        {
            session.left = true;
            return;
        }
        self.close_drag_in(false, true);
    }

    fn drag_drop(&mut self, device: &WlDataDevice) {
        let Some(seat_index) = self.seat_index_for_device(device) else {
            return;
        };
        if let Some(session) = self.drag_in.as_mut() {
            if session.seat_index != seat_index {
                return;
            }
            session.dropped = true;
            if !session.eof {
                return;
            }
        } else {
            if let Some(offer) = self.drag_offer_for_device(seat_index) {
                decline_offer(&offer, offer.serial);
                offer.destroy();
            }
            return;
        }
        let Some(session) = self.drag_in.take() else {
            return;
        };
        self.complete_drop(session);
    }

    fn complete_drop(&mut self, session: DragInSession) {
        let display = self.display_size;
        let sink = Arc::clone(&self.sink);
        let Some(mut target) = session.target else {
            decline_offer(&session.offer, session.serial);
            offer_destroy(&session.offer);
            return;
        };
        if !target.accepts() {
            decline_offer(&session.offer, session.serial);
            offer_destroy(&session.offer);
            return;
        }
        let event = target.drop(display, (session.x, session.y));
        if event.in_image {
            let _ = sink(event);
            session.offer.finish();
            offer_destroy(&session.offer);
        } else {
            let leave = synthetic_leave_event(target.session());
            let _ = sink(leave);
            decline_offer(&session.offer, session.serial);
            offer_destroy(&session.offer);
        }
    }

    fn on_drag_read(&mut self, read_id: u64, file: &mut NoIoDrop<File>) -> PostAction {
        let matches = self
            .drag_in
            .as_ref()
            .is_some_and(|session| session.read_id == read_id);
        if !matches {
            return PostAction::Remove;
        }
        let mut buffer = [0_u8; 8192];
        let mut file_ref: &File = file;
        let result = file_ref.read(&mut buffer);
        match result {
            Ok(0) => {
                if let Some(session) = self.drag_in.as_mut() {
                    session.eof = true;
                    session.read_token = None;
                }
                self.process_drag_list(read_id);
                PostAction::Remove
            }
            Ok(count) => {
                let Some(session) = self.drag_in.as_mut() else {
                    return PostAction::Remove;
                };
                session.buffer.extend_from_slice(&buffer[..count]);
                if session.buffer.len() > uri::MAX_URI_LIST_BYTES {
                    self.close_drag_in(true, true);
                    return PostAction::Remove;
                }
                PostAction::Continue
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => PostAction::Continue,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => PostAction::Continue,
            Err(_) => {
                if let Some(session) = self.drag_in.as_mut() {
                    session.eof = true;
                    session.read_token = None;
                }
                self.process_drag_list(read_id);
                PostAction::Remove
            }
        }
    }

    fn process_drag_list(&mut self, read_id: u64) {
        let Some(session) = self.drag_in.take() else {
            return;
        };
        if session.read_id != read_id {
            self.drag_in = Some(session);
            return;
        }
        let display = self.display_size;
        let sink = Arc::clone(&self.sink);
        let valid_surface = self
            .surfaces
            .get(&session.surface)
            .is_some_and(|state| state.visible);
        let enabled = self
            .drop_enabled
            .get(&session.surface)
            .copied()
            .unwrap_or(false);
        let display_ok = display.w > 0 && display.h > 0;
        let paths = if valid_surface && enabled && display_ok && self.drag_out.is_none() {
            uri::parse_uri_list(&session.buffer).ok()
        } else {
            None
        };
        let Some(paths) = paths else {
            decline_offer(&session.offer, session.serial);
            if session.dropped {
                offer_destroy(&session.offer);
            }
            return;
        };
        let mut target = DropTargetSession::begin(session.surface, session.presented, true);
        let enter_event = target.enter(display, (session.x, session.y), &paths, true);
        if !sink(enter_event) {
            target.reject();
            decline_offer(&session.offer, session.serial);
            if session.dropped {
                offer_destroy(&session.offer);
            }
            return;
        }
        let mut session = session;
        session.target = Some(target);
        session.accepted = true;
        if session.dropped {
            self.complete_drop(session);
            return;
        }
        self.drag_in = Some(session);
    }

    /// Cancels the active incoming drag, optionally sending a synthetic
    /// `Leave` to the sink and removing the pending read source.
    fn close_drag_in(&mut self, from_read: bool, send_leave: bool) {
        let Some(mut session) = self.drag_in.take() else {
            return;
        };
        if !from_read && let Some(token) = session.read_token.take() {
            self.loop_handle.remove(token);
        }
        session.read_token = None;
        let sink = Arc::clone(&self.sink);
        if let Some(mut target) = session.target.take() {
            let accepted = target.accepts();
            if target.is_active() {
                let event = target.leave();
                if send_leave && accepted {
                    let _ = sink(event);
                }
            }
        }
        decline_offer(&session.offer, session.serial);
        if session.dropped {
            offer_destroy(&session.offer);
        }
    }

    pub(super) fn cancel_drag_in_for_surface(&mut self, surface: SurfaceId) {
        if self
            .drag_in
            .as_ref()
            .is_some_and(|session| session.surface == surface)
        {
            self.close_drag_in(false, true);
        }
    }

    pub(super) fn expire_drag_sessions(&mut self) {
        let expired = self
            .drag_in
            .as_ref()
            .is_some_and(|session| !session.eof && session.entered_at.elapsed() > URI_LIST_WAIT);
        if expired {
            self.close_drag_in(false, true);
        }
        let drag_out_expired = self
            .drag_out
            .as_ref()
            .is_some_and(|drag| drag.started_at.elapsed() > DRAG_OUT_TIMEOUT);
        if drag_out_expired {
            self.finish_drag_out(DragOutStatus::Cancelled);
        }
    }

    pub(super) fn start_drag_out(&mut self, request: DragOutRequest) {
        if self.drag_out.is_some() {
            self.emit(PresentEvent::DragOutFinished {
                request_id: request.request_id,
                outcome: DragOutStatus::Cancelled,
            });
            return;
        }
        let Some(origin) = self.surfaces.get(&request.origin_surface) else {
            self.fail_drag_out(request.request_id);
            return;
        };
        let Some(press) = origin.left_press.as_ref() else {
            self.fail_drag_out(request.request_id);
            return;
        };
        let press_serial = press.serial;
        let press_seat = press.seat.clone();
        let origin_wl = origin.wl_surface.clone();
        let Some(manager) = self.data_device_manager.as_ref() else {
            self.fail_drag_out(request.request_id);
            return;
        };
        if manager.data_device_manager().version() < 3 {
            self.fail_drag_out(request.request_id);
            return;
        }
        let Some(seat_index) = self.seats.iter().position(|entry| entry.seat == press_seat) else {
            self.fail_drag_out(request.request_id);
            return;
        };
        let Some(strs) = request
            .files
            .iter()
            .map(|path| path.to_str())
            .collect::<Option<Vec<_>>>()
        else {
            self.fail_drag_out(request.request_id);
            return;
        };
        let Ok(data) = uri::format_uri_list(&strs) else {
            self.fail_drag_out(request.request_id);
            return;
        };
        let source = manager.create_drag_and_drop_source(
            &self.qh,
            [String::from(URI_LIST_MIME)],
            DndAction::Copy,
        );
        self.close_drag_in(false, true);
        let Some(entry) = self.seats.get(seat_index) else {
            self.fail_drag_out(request.request_id);
            return;
        };
        let Some(data_device) = entry.data_device.as_ref() else {
            self.fail_drag_out(request.request_id);
            return;
        };
        source.start_drag(data_device, &origin_wl, None, press_serial);
        self.drag_out = Some(DragOutState {
            request_id: request.request_id,
            origin_surface: request.origin_surface,
            source,
            close_origin_on_finish: false,
            drop_performed: false,
            selected_action: None,
            data: data.into_bytes(),
            started_at: Instant::now(),
        });
    }

    fn fail_drag_out(&self, request_id: u64) {
        self.emit(PresentEvent::Fault(PresentFault::DragFailed));
        self.emit(PresentEvent::DragOutFinished {
            request_id,
            outcome: DragOutStatus::Cancelled,
        });
    }

    fn finish_drag_out(&mut self, outcome: DragOutStatus) {
        let Some(drag) = self.drag_out.take() else {
            return;
        };
        drop(drag.source);
        self.emit(PresentEvent::DragOutFinished {
            request_id: drag.request_id,
            outcome,
        });
        if drag.close_origin_on_finish {
            self.destroy_surface(drag.origin_surface);
        }
    }

    fn write_pending(&mut self, id: u64, file: &mut NoIoDrop<File>) -> PostAction {
        let Some(index) = self.writes.iter().position(|write| write.id == id) else {
            return PostAction::Remove;
        };
        let Some(write) = self.writes.get_mut(index) else {
            return PostAction::Remove;
        };
        if write.offset >= write.data.len() {
            self.writes.retain(|pending| pending.id != id);
            return PostAction::Remove;
        }
        let chunk = (write.data.len() - write.offset).min(WRITE_CHUNK);
        let mut file_ref: &File = file;
        let result = file_ref.write(&write.data[write.offset..write.offset + chunk]);
        match result {
            Ok(0) => {
                self.writes.retain(|pending| pending.id != id);
                PostAction::Remove
            }
            Ok(count) => {
                write.offset += count;
                if write.offset >= write.data.len() {
                    self.writes.retain(|pending| pending.id != id);
                    PostAction::Remove
                } else {
                    PostAction::Continue
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => PostAction::Continue,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => PostAction::Continue,
            Err(_) => {
                self.writes.retain(|pending| pending.id != id);
                PostAction::Remove
            }
        }
    }

    pub(super) fn cleanup_drag_on_shutdown(&mut self) {
        self.close_drag_in(false, true);
        if self.drag_out.is_some() {
            self.finish_drag_out(DragOutStatus::Cancelled);
        }
        for write in self.writes.drain(..) {
            if let Some(token) = write.token {
                self.loop_handle.remove(token);
            }
        }
    }
}

fn offer_destroy(offer: &DragOffer) {
    offer.destroy();
}

impl DataDeviceHandler for HostState {
    fn enter(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        data_device: &WlDataDevice,
        x: f64,
        y: f64,
        wl_surface: &WlSurface,
    ) {
        self.drag_enter(data_device, x, y, wl_surface);
    }

    fn leave(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        data_device: &WlDataDevice,
    ) {
        self.drag_leave(data_device);
    }

    fn motion(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        data_device: &WlDataDevice,
        x: f64,
        y: f64,
    ) {
        self.drag_motion(data_device, x, y);
    }

    fn selection(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        _data_device: &WlDataDevice,
    ) {
    }

    fn drop_performed(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        data_device: &WlDataDevice,
    ) {
        self.drag_drop(data_device);
    }
}

impl DataOfferHandler for HostState {
    fn source_actions(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        offer: &mut DragOffer,
        _actions: DndAction,
    ) {
        if self.drag_out.is_some() {
            offer.set_actions(DndAction::None, DndAction::None);
        } else {
            offer.set_actions(DndAction::Copy, DndAction::Copy);
        }
    }

    fn selected_action(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        _offer: &mut DragOffer,
        _actions: DndAction,
    ) {
    }
}

impl DataSourceHandler for HostState {
    fn accept_mime(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        _source: &WlDataSource,
        _mime: Option<String>,
    ) {
    }

    fn send_request(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        source: &WlDataSource,
        mime: String,
        write_pipe: smithay_client_toolkit::data_device_manager::WritePipe,
    ) {
        let Some(drag) = self.drag_out.as_ref() else {
            return;
        };
        if drag.source.inner() != source || !mime.eq_ignore_ascii_case(URI_LIST_MIME) {
            return;
        }
        let id = self.next_write_id;
        self.next_write_id = self.next_write_id.wrapping_add(1).max(1);
        let token = self.loop_handle.insert_source(
            write_pipe,
            move |(), file: &mut NoIoDrop<File>, state: &mut HostState| {
                state.write_pending(id, file)
            },
        );
        let mut pending = PendingWrite {
            id,
            data: drag.data.clone(),
            offset: 0,
            token: None,
        };
        if let Ok(token) = token {
            pending.token = Some(token);
        }
        self.writes.push(pending);
    }

    fn cancelled(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        source: &WlDataSource,
    ) {
        if self
            .drag_out
            .as_ref()
            .is_some_and(|drag| drag.source.inner() == source)
        {
            self.finish_drag_out(DragOutStatus::Cancelled);
        }
    }

    fn dnd_dropped(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        source: &WlDataSource,
    ) {
        if let Some(drag) = self.drag_out.as_mut()
            && drag.source.inner() == source
        {
            drag.drop_performed = true;
        }
    }

    fn dnd_finished(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        source: &WlDataSource,
    ) {
        let Some(drag) = self.drag_out.as_ref() else {
            return;
        };
        if drag.source.inner() != source {
            return;
        }
        let accepted = drag.drop_performed
            && drag
                .selected_action
                .is_none_or(|action| action.contains(DndAction::Copy));
        let outcome = if accepted {
            DragOutStatus::Dropped
        } else {
            DragOutStatus::Cancelled
        };
        self.finish_drag_out(outcome);
    }

    fn action(
        &mut self,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
        source: &WlDataSource,
        action: DndAction,
    ) {
        if let Some(drag) = self.drag_out.as_mut()
            && drag.source.inner() == source
        {
            drag.selected_action = Some(action);
        }
    }
}
