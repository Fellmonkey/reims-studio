//! Surface Host Thread state for the X11 backend: command dispatch, frame
//! presentation, window lifecycle, cursor ownership and X11 event handling.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use reims_stream::blit::{FrameSet, SurfaceBlits, blit_in_bounds, copy_blit};
use reims_stream::layout::{HostGeometry, SurfacePlacement, WindowRole};
use reims_stream::types::{Rect, Size, SurfaceId};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    ClientMessageData, ClientMessageEvent, ConfigureNotifyEvent, ConfigureWindowAux,
    ConnectionExt as _, EventMask, InputFocus, NotifyMode, StackMode,
};
use x11rb::rust_connection::RustConnection;

use super::super::drop_target::DragSink;
use super::super::{
    CursorCommand, DragOutEffect, DragOutRequest, DragOutStatus, PresentCommand, PresentEvent,
    PresentFault, PresentPlan,
};
use super::CommandQueue;
use super::atoms::Atoms;
use super::cursor;
use super::drag_out;
use super::input::{self, KeyboardState};
use super::pure::{X11BitmapFormat, encode_uri_list, physical_to_logical, sanitize_scale};
use super::shm;
use super::window::{self, ScreenInfo, SurfaceWindow};
use super::xdnd::DropState;

/// State living on the Surface Host Thread.
pub(super) struct HostState {
    pub(super) conn: RustConnection,
    pub(super) screen: ScreenInfo,
    pub(super) atoms: Atoms,
    pub(super) bitmap_format: X11BitmapFormat,
    pub(super) shm_ok: bool,
    pub(super) host_scale: f32,
    pub(super) display: Size,
    pub(super) windows: HashMap<SurfaceId, SurfaceWindow>,
    pub(super) by_window: HashMap<u32, SurfaceId>,
    pub(super) sink: DragSink,
    pub(super) events: Sender<PresentEvent>,
    pub(super) keyboard: Option<KeyboardState>,
    pub(super) drop_state: DropState,
    pub(super) drop_enabled: HashMap<SurfaceId, bool>,
    pub(super) last_z_order: Vec<SurfaceId>,
    pub(super) last_focus_hint: Option<SurfaceId>,
    pub(super) cursor_command: CursorCommand,
    pub(super) arrow_cursor: Option<u32>,
    pub(super) custom_cursor: Option<u32>,
    pub(super) drag_out_running: Arc<AtomicBool>,
    pub(super) connection_lost: bool,
}

impl HostState {
    /// Creates the host state after the connection and atoms are ready.
    #[expect(
        clippy::too_many_arguments,
        reason = "the constructor receives the already opened connection, resolved screen and atom tables, host geometry, drag sink and event channel"
    )]
    pub(super) fn new(
        conn: RustConnection,
        screen: ScreenInfo,
        atoms: Atoms,
        bitmap_format: X11BitmapFormat,
        shm_ok: bool,
        host: HostGeometry,
        drag: DragSink,
        events: Sender<PresentEvent>,
    ) -> Self {
        let keyboard = KeyboardState::new(&conn);
        let arrow_cursor = cursor::create_arrow_cursor(&conn);
        Self {
            conn,
            screen,
            atoms,
            bitmap_format,
            shm_ok,
            host_scale: sanitize_scale(host.host_scale),
            display: Size::default(),
            windows: HashMap::new(),
            by_window: HashMap::new(),
            sink: drag,
            events,
            keyboard,
            drop_state: DropState::default(),
            drop_enabled: HashMap::new(),
            last_z_order: Vec::new(),
            last_focus_hint: None,
            cursor_command: CursorCommand::Reset,
            arrow_cursor,
            custom_cursor: None,
            drag_out_running: Arc::new(AtomicBool::new(false)),
            connection_lost: false,
        }
    }

    /// Runs the command and X11 event loop until `Shutdown`, channel close or
    /// connection loss.
    pub(super) fn run(mut self, queue: &CommandQueue) {
        'outer: loop {
            while let Some(command) = queue.pop() {
                let keep_running = self.handle_command(command);
                if !keep_running || self.connection_lost {
                    break 'outer;
                }
            }
            if queue.is_closed_and_empty() {
                break;
            }
            self.drain_x_events();
            if self.connection_lost {
                break;
            }
            let now = Instant::now();
            if let Some(keyboard) = self.keyboard.as_mut() {
                keyboard.flush_due(&self.events, now);
            }
            if self.conn.flush().is_err() {
                self.report_connection_lost();
                break;
            }
            queue.wait_for_work(Duration::from_millis(5));
        }
        self.shutdown();
    }

    fn report_connection_lost(&mut self) {
        if !self.connection_lost {
            self.connection_lost = true;
            let _ = self
                .events
                .send(PresentEvent::Fault(PresentFault::CompositorGone));
        }
    }

    fn handle_command(&mut self, command: PresentCommand) -> bool {
        match command {
            PresentCommand::Present { plan, frames } => self.apply_present(plan, frames),
            PresentCommand::SetCursor(command) => self.apply_cursor(command),
            PresentCommand::ShowSurface(surface) => {
                if let Some(win) = self.windows.get_mut(&surface) {
                    window::show_surface(&self.conn, win);
                }
            }
            PresentCommand::HideSurface(surface) => {
                self.drop_target_synthetic_leave(Some(surface));
                if let Some(win) = self.windows.get_mut(&surface) {
                    window::hide_surface(&self.conn, win);
                }
            }
            PresentCommand::CloseSurface(surface) => self.destroy_surface(surface),
            PresentCommand::FocusSurface(surface) => self.focus_surface(surface),
            PresentCommand::RaiseSurface { surface, above } => {
                self.raise_surface(surface, above);
            }
            PresentCommand::SetDropTarget { surface, enabled } => {
                self.drop_enabled.insert(surface, enabled);
                if !enabled {
                    self.drop_target_synthetic_leave(Some(surface));
                }
            }
            PresentCommand::StartDragOut { request } => self.start_drag_out(request),
            PresentCommand::Reconfigure(host) => {
                self.host_scale = sanitize_scale(host.host_scale);
                for win in self.windows.values_mut() {
                    win.host_scale = self.host_scale;
                }
            }
            PresentCommand::SetDisplay(display) => self.display = display,
            PresentCommand::SetTitle { surface, title } => {
                if let Some(win) = self.windows.get_mut(&surface) {
                    win.title.clone_from(&title);
                    window::apply_title(&self.conn, win.id, &self.atoms, &title);
                }
            }
            PresentCommand::SetIcon { .. } => {}
            PresentCommand::Shutdown => return false,
        }
        true
    }

    fn apply_present(&mut self, plan: PresentPlan, frames: FrameSet) {
        let PresentPlan {
            placements,
            blits,
            cursor,
            focus_hint,
            ..
        } = plan;
        let mut created = Vec::new();
        for placement in &placements {
            if matches!(
                placement.role,
                WindowRole::Sheet { .. } | WindowRole::Popup { .. }
            ) {
                continue;
            }
            if self.ensure_for_placement(placement) == Some(true) {
                created.push(placement.surface);
            }
        }
        for placement in &placements {
            if !matches!(
                placement.role,
                WindowRole::Sheet { .. } | WindowRole::Popup { .. }
            ) {
                continue;
            }
            if self.ensure_for_placement(placement) == Some(true) {
                created.push(placement.surface);
            }
        }
        self.restack_if_needed(&placements);
        for surface_blits in &blits {
            self.present_surface(surface_blits, &frames);
        }
        for surface in created {
            if let Some(win) = self.windows.get_mut(&surface) {
                window::show_surface(&self.conn, win);
            }
        }
        self.apply_cursor(cursor);
        if focus_hint != self.last_focus_hint {
            self.last_focus_hint = focus_hint;
            if let Some(surface) = focus_hint {
                self.focus_surface(surface);
            }
        }
    }

    fn ensure_for_placement(&mut self, placement: &SurfacePlacement) -> Option<bool> {
        if self.windows.contains_key(&placement.surface) {
            let scale = sanitize_scale(self.host_scale);
            let shm_ok = self.shm_ok;
            let win = self.windows.get_mut(&placement.surface)?;
            window::update_from_placement(&self.conn, win, &self.atoms, placement, scale);
            if !window::ensure_buffer(win, &self.conn, shm_ok, placement.fb_rect) {
                let _ = self
                    .events
                    .send(PresentEvent::Fault(PresentFault::PresentationFailed {
                        surface: placement.surface,
                    }));
            }
            return Some(false);
        }
        let scale = sanitize_scale(self.host_scale);
        let transient_for = match &placement.role {
            WindowRole::Sheet { owner, .. } | WindowRole::Popup { owner, .. } => {
                self.windows.get(owner).map(|win| win.id)
            }
            _ => None,
        };
        let cursor = self.custom_cursor.or(self.arrow_cursor);
        let Some(mut win) = window::create_surface_window(
            &self.conn,
            &self.screen,
            &self.atoms,
            placement,
            scale,
            transient_for,
            cursor,
        ) else {
            let _ = self
                .events
                .send(PresentEvent::Fault(PresentFault::WindowFailed {
                    surface: Some(placement.surface),
                }));
            return None;
        };
        let shm_ok = self.shm_ok;
        let buffer_ok = window::ensure_buffer(&mut win, &self.conn, shm_ok, placement.fb_rect);
        let window_id = win.id;
        self.by_window.insert(window_id, placement.surface);
        self.windows.insert(placement.surface, win);
        if !buffer_ok {
            let _ = self
                .events
                .send(PresentEvent::Fault(PresentFault::PresentationFailed {
                    surface: placement.surface,
                }));
        }
        Some(true)
    }

    fn present_surface(&mut self, surface_blits: &SurfaceBlits, frames: &FrameSet) {
        let surface = surface_blits.surface;
        let Some(win) = self.windows.get_mut(&surface) else {
            return;
        };
        let window_id = win.id;
        let gc = win.gc;
        let (client_w, client_h) = win.client_size();
        let Some(buffer) = win.buffer.as_mut() else {
            return;
        };
        let stride = buffer.stride();
        let mut full = false;
        if surface_blits.clears {
            buffer.pixels_mut().fill(0);
            full = true;
        }
        let mut dirty: Vec<Rect> = Vec::new();
        for op in &surface_blits.ops {
            let Some(shared) = frames.source(op.source) else {
                continue;
            };
            let source = reims_core::sync::lock_unpoisoned(shared);
            let source_pixels = source.pixels();
            if op.dst_stride != stride
                || !blit_in_bounds(op, source_pixels.len(), buffer.pixels().len())
            {
                continue;
            }
            copy_blit(op, source_pixels, buffer.pixels_mut());
            if let (Ok(x), Ok(y)) = (i32::try_from(op.dst_x), i32::try_from(op.dst_y)) {
                let rect = Rect::new(x, y, op.src.w, op.src.h);
                if !rect.is_empty() {
                    dirty.push(rect);
                }
            }
        }
        let depth = self.screen.depth;
        let same_size = buffer.width() == client_w && buffer.height() == client_h;
        let result = if same_size {
            let mut result = Ok(());
            if full {
                let whole = Rect::new(
                    0,
                    0,
                    i32::try_from(buffer.width()).unwrap_or(i32::MAX),
                    i32::try_from(buffer.height()).unwrap_or(i32::MAX),
                );
                result = shm::paint_rect(&self.conn, window_id, gc, buffer, depth, whole);
            } else {
                for rect in dirty {
                    if let Err(error) =
                        shm::paint_rect(&self.conn, window_id, gc, buffer, depth, rect)
                    {
                        result = Err(error);
                        break;
                    }
                }
            }
            result
        } else if full || !dirty.is_empty() {
            shm::paint_scaled(&self.conn, window_id, gc, buffer, depth, client_w, client_h)
        } else {
            Ok(())
        };
        if result.is_err() {
            let _ = self
                .events
                .send(PresentEvent::Fault(PresentFault::PresentationFailed {
                    surface,
                }));
        }
    }

    fn paint_surface_full(&mut self, surface: SurfaceId) {
        let Some(win) = self.windows.get(&surface) else {
            return;
        };
        let Some(buffer) = win.buffer.as_ref() else {
            return;
        };
        let (client_w, client_h) = win.client_size();
        let result = shm::paint_scaled(
            &self.conn,
            win.id,
            win.gc,
            buffer,
            self.screen.depth,
            client_w,
            client_h,
        );
        if result.is_err() {
            let _ = self
                .events
                .send(PresentEvent::Fault(PresentFault::PresentationFailed {
                    surface,
                }));
        }
    }

    fn apply_cursor(&mut self, command: CursorCommand) {
        if command == self.cursor_command {
            return;
        }
        match command {
            CursorCommand::Reset => {
                let previous = self.custom_cursor.take();
                self.cursor_command = CursorCommand::Reset;
                self.update_window_cursors(self.arrow_cursor);
                if let Some(previous) = previous {
                    cursor::destroy_cursor(&self.conn, previous);
                }
            }
            CursorCommand::Set(image) => {
                let created = cursor::create_custom_cursor(
                    &self.conn,
                    self.screen.root,
                    self.bitmap_format,
                    &image,
                );
                match created {
                    Some(created) => {
                        let previous = self.custom_cursor.replace(created);
                        self.cursor_command = CursorCommand::Set(image);
                        self.update_window_cursors(Some(created));
                        if let Some(previous) = previous {
                            cursor::destroy_cursor(&self.conn, previous);
                        }
                    }
                    None => {
                        let _ = self
                            .events
                            .send(PresentEvent::Fault(PresentFault::CursorFailed));
                    }
                }
            }
        }
    }

    fn update_window_cursors(&self, cursor: Option<u32>) {
        if cursor.is_none() {
            return;
        }
        for win in self.windows.values() {
            cursor::set_window_cursor(&self.conn, win.id, cursor);
        }
    }

    fn focus_surface(&self, surface: SurfaceId) {
        let Some(win) = self.windows.get(&surface) else {
            return;
        };
        if !win.focusable || !win.visible {
            return;
        }
        let event = ClientMessageEvent {
            response_type: x11rb::protocol::xproto::CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window: win.id,
            type_: self.atoms.net_active_window,
            data: ClientMessageData::from([1, 0, 0, 0, 0]),
        };
        let _ = self.conn.send_event(
            false,
            self.screen.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        );
        let _ = self
            .conn
            .set_input_focus(InputFocus::POINTER_ROOT, win.id, 0_u32);
    }

    fn raise_surface(&self, surface: SurfaceId, above: Option<SurfaceId>) {
        let Some(win) = self.windows.get(&surface) else {
            return;
        };
        let sibling = above
            .and_then(|other| self.windows.get(&other))
            .filter(|other| other.id != win.id)
            .map(|other| other.id);
        let aux = match sibling {
            Some(sibling) => ConfigureWindowAux::new()
                .stack_mode(StackMode::ABOVE)
                .sibling(sibling),
            None => ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        };
        let _ = self.conn.configure_window(win.id, &aux);
    }

    fn restack_if_needed(&mut self, placements: &[SurfacePlacement]) {
        let order: Vec<SurfaceId> = placements
            .iter()
            .filter(|placement| self.windows.contains_key(&placement.surface))
            .map(|placement| placement.surface)
            .collect();
        if order == self.last_z_order {
            return;
        }
        for surface in order.iter().rev() {
            if let Some(win) = self.windows.get(surface) {
                let _ = self.conn.configure_window(
                    win.id,
                    &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
                );
            }
        }
        self.last_z_order = order;
    }

    fn destroy_surface(&mut self, surface: SurfaceId) {
        let owned: Vec<SurfaceId> = self
            .windows
            .iter()
            .filter_map(|(id, win)| match &win.placement.role {
                WindowRole::Sheet { owner, .. } | WindowRole::Popup { owner, .. }
                    if *owner == surface =>
                {
                    Some(*id)
                }
                _ => None,
            })
            .collect();
        for child in owned {
            self.destroy_surface(child);
        }
        let Some(win) = self.windows.remove(&surface) else {
            return;
        };
        self.by_window.remove(&win.id);
        self.last_z_order.retain(|entry| *entry != surface);
        self.drop_enabled.remove(&surface);
        self.drop_target_forget_window(surface, win.id);
        window::destroy_window(&self.conn, win);
    }

    fn start_drag_out(&mut self, request: DragOutRequest) {
        if self.drag_out_running.swap(true, Ordering::SeqCst) {
            let _ = self.events.send(PresentEvent::DragOutFinished {
                request_id: request.request_id,
                outcome: DragOutStatus::Cancelled,
            });
            return;
        }
        self.drop_target_synthetic_leave(None);
        let DragOutRequest {
            request_id,
            files,
            allowed_effect: DragOutEffect::Copy,
            ..
        } = request;
        let Some(payload) = encode_uri_list(&files) else {
            self.drag_out_running.store(false, Ordering::SeqCst);
            let _ = self
                .events
                .send(PresentEvent::Fault(PresentFault::DragFailed));
            let _ = self.events.send(PresentEvent::DragOutFinished {
                request_id,
                outcome: DragOutStatus::Cancelled,
            });
            return;
        };
        let spawned = drag_out::spawn(
            request_id,
            payload,
            self.events.clone(),
            Arc::clone(&self.drag_out_running),
        );
        if spawned.is_err() {
            self.drag_out_running.store(false, Ordering::SeqCst);
            let _ = self
                .events
                .send(PresentEvent::Fault(PresentFault::DragFailed));
            let _ = self.events.send(PresentEvent::DragOutFinished {
                request_id,
                outcome: DragOutStatus::Cancelled,
            });
        }
    }

    fn shutdown(&mut self) {
        self.drop_target_shutdown();
        let surfaces: Vec<SurfaceId> = self.windows.keys().copied().collect();
        for surface in surfaces {
            self.destroy_surface(surface);
        }
        if let Some(custom) = self.custom_cursor.take() {
            cursor::destroy_cursor(&self.conn, custom);
        }
        if let Some(arrow) = self.arrow_cursor.take() {
            let _ = self.conn.free_cursor(arrow);
        }
        if let Some(keyboard) = self.keyboard.as_mut() {
            keyboard.flush_pending(&self.events);
        }
        let _ = self.conn.flush();
    }

    fn drain_x_events(&mut self) {
        loop {
            match self.conn.poll_for_event() {
                Ok(Some(event)) => self.handle_x_event(event),
                Ok(None) => break,
                Err(_) => {
                    self.report_connection_lost();
                    break;
                }
            }
            if self.connection_lost {
                break;
            }
        }
    }

    fn handle_x_event(&mut self, event: Event) {
        match event {
            Event::Expose(expose) => {
                if expose.count == 0
                    && let Some(surface) = self.by_window.get(&expose.window).copied()
                {
                    self.paint_surface_full(surface);
                }
            }
            Event::ConfigureNotify(configure) => self.handle_configure(configure),
            Event::MapNotify(map) => {
                if let Some(surface) = self.by_window.get(&map.window).copied()
                    && let Some(win) = self.windows.get_mut(&surface)
                {
                    win.mapped = true;
                    win.visible = true;
                }
            }
            Event::UnmapNotify(unmap) => {
                if let Some(surface) = self.by_window.get(&unmap.window).copied()
                    && let Some(win) = self.windows.get_mut(&surface)
                {
                    win.mapped = false;
                    win.visible = false;
                }
            }
            Event::DestroyNotify(destroy) => {
                if let Some(surface) = self.by_window.get(&destroy.window).copied() {
                    self.destroy_surface(surface);
                } else {
                    self.drop_target_source_destroyed(destroy.window);
                }
            }
            Event::FocusIn(focus) => {
                if focus.mode != NotifyMode::NORMAL {
                    return;
                }
                let Some(surface) = self.by_window.get(&focus.event).copied() else {
                    return;
                };
                let newly_focused = if let Some(win) = self.windows.get_mut(&surface) {
                    let newly = !win.focused;
                    win.focused = true;
                    newly
                } else {
                    false
                };
                if newly_focused {
                    let _ = self.events.send(PresentEvent::Input(
                        reims_stream::input::HostInputEvent::Focus { surface },
                    ));
                    let _ = self.events.send(PresentEvent::SurfaceFocused(surface));
                }
            }
            Event::FocusOut(focus) => {
                if focus.mode != NotifyMode::NORMAL {
                    return;
                }
                let Some(surface) = self.by_window.get(&focus.event).copied() else {
                    return;
                };
                let was_focused = if let Some(win) = self.windows.get_mut(&surface) {
                    let was = win.focused;
                    win.focused = false;
                    was
                } else {
                    false
                };
                if was_focused {
                    if let Some(keyboard) = self.keyboard.as_mut() {
                        keyboard.flush_pending(&self.events);
                    }
                    let _ = self.events.send(PresentEvent::Input(
                        reims_stream::input::HostInputEvent::Blur { surface },
                    ));
                    let _ = self.events.send(PresentEvent::SurfaceBlurred(surface));
                }
            }
            Event::KeyPress(key) => {
                if let Some(surface) = self.by_window.get(&key.event).copied() {
                    let input = input::key_input(key.detail, key.time, key.state);
                    if let Some(keyboard) = self.keyboard.as_mut() {
                        keyboard.handle_key(&self.events, surface, &input, true, Instant::now());
                    }
                }
            }
            Event::KeyRelease(key) => {
                if let Some(surface) = self.by_window.get(&key.event).copied() {
                    let input = input::key_input(key.detail, key.time, key.state);
                    if let Some(keyboard) = self.keyboard.as_mut() {
                        keyboard.handle_key(&self.events, surface, &input, false, Instant::now());
                    }
                }
            }
            Event::MotionNotify(motion) => {
                if let Some(surface) = self.by_window.get(&motion.event).copied() {
                    let (w, h) = self
                        .windows
                        .get(&surface)
                        .map_or((0, 0), SurfaceWindow::client_size);
                    input::send_pointer_move(
                        &self.events,
                        surface,
                        motion.event_x,
                        motion.event_y,
                        w,
                        h,
                    );
                }
            }
            Event::EnterNotify(enter) => {
                if enter.mode == NotifyMode::NORMAL
                    && let Some(surface) = self.by_window.get(&enter.event).copied()
                {
                    if let Some(win) = self.windows.get_mut(&surface) {
                        win.pointer_inside = true;
                    }
                    let (w, h) = self
                        .windows
                        .get(&surface)
                        .map_or((0, 0), SurfaceWindow::client_size);
                    input::send_pointer_move(
                        &self.events,
                        surface,
                        enter.event_x,
                        enter.event_y,
                        w,
                        h,
                    );
                }
            }
            Event::LeaveNotify(leave) => {
                if leave.mode == NotifyMode::NORMAL
                    && let Some(surface) = self.by_window.get(&leave.event).copied()
                {
                    if let Some(win) = self.windows.get_mut(&surface) {
                        win.pointer_inside = false;
                    }
                    let _ = self.events.send(PresentEvent::Input(
                        reims_stream::input::HostInputEvent::Leave { surface },
                    ));
                }
            }
            Event::ButtonPress(button) => {
                if let Some(surface) = self.by_window.get(&button.event).copied() {
                    let (w, h) = self
                        .windows
                        .get(&surface)
                        .map_or((0, 0), SurfaceWindow::client_size);
                    input::send_pointer_button(
                        &self.events,
                        surface,
                        button.detail,
                        true,
                        button.event_x,
                        button.event_y,
                        (w, h),
                    );
                }
            }
            Event::ButtonRelease(button) => {
                if let Some(surface) = self.by_window.get(&button.event).copied() {
                    let (w, h) = self
                        .windows
                        .get(&surface)
                        .map_or((0, 0), SurfaceWindow::client_size);
                    input::send_pointer_button(
                        &self.events,
                        surface,
                        button.detail,
                        false,
                        button.event_x,
                        button.event_y,
                        (w, h),
                    );
                }
            }
            Event::ClientMessage(message) => {
                if message.format != 32 {
                    return;
                }
                let data = message.data.as_data32();
                if message.type_ == self.atoms.wm_protocols
                    && data[0] == self.atoms.wm_delete_window
                    && let Some(surface) = self.by_window.get(&message.window).copied()
                {
                    let _ = self.events.send(PresentEvent::ClosedByUser(surface));
                } else {
                    self.handle_xdnd_client_message(&message);
                }
            }
            Event::SelectionNotify(notify) => self.handle_selection_notify(&notify),
            _ => {}
        }
    }

    fn handle_configure(&mut self, configure: ConfigureNotifyEvent) {
        if configure.event != configure.window {
            return;
        }
        let Some(surface) = self.by_window.get(&configure.window).copied() else {
            return;
        };
        let origin = self
            .conn
            .translate_coordinates(configure.window, self.screen.root, 0, 0)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .filter(|reply| reply.same_screen);
        let Some(win) = self.windows.get_mut(&surface) else {
            return;
        };
        let new_w = u32::from(configure.width);
        let new_h = u32::from(configure.height);
        let size_changed = new_w > 0 && new_h > 0 && (win.client_w, win.client_h) != (new_w, new_h);
        if size_changed {
            win.client_w = new_w;
            win.client_h = new_h;
        }
        if !win.mapped || !size_changed && origin.is_none() {
            return;
        }
        let scale = sanitize_scale(win.host_scale);
        if size_changed && new_w > 0 && new_h > 0 {
            let logical_w = u32::try_from(physical_to_logical(
                i32::try_from(new_w).unwrap_or(i32::MAX),
                scale,
            ))
            .unwrap_or(0);
            let logical_h = u32::try_from(physical_to_logical(
                i32::try_from(new_h).unwrap_or(i32::MAX),
                scale,
            ))
            .unwrap_or(0);
            if logical_w > 0 && logical_h > 0 && (logical_w, logical_h) != win.applied_logical_size
            {
                win.applied_logical_size = (logical_w, logical_h);
                let _ = self.events.send(PresentEvent::ResizedByUser {
                    surface,
                    w: logical_w,
                    h: logical_h,
                    scale,
                });
            }
        }
        if let Some(origin) = origin {
            let logical_x = physical_to_logical(i32::from(origin.dst_x), scale);
            let logical_y = physical_to_logical(i32::from(origin.dst_y), scale);
            if (logical_x, logical_y) != win.applied_logical_origin {
                win.applied_logical_origin = (logical_x, logical_y);
                let _ = self.events.send(PresentEvent::MovedByUser {
                    surface,
                    x: logical_x,
                    y: logical_y,
                });
            }
        }
    }
}
