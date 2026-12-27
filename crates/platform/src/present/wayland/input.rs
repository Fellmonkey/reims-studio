//! Wayland protocol handlers for the Surface Host Thread: seat capabilities,
//! keyboard and pointer input, window configure/close and activation.

use reims_stream::input::{HostInputEvent, PointerButton};
use reims_stream::types::SurfaceId;
use smithay_client_toolkit::activation::{ActivationHandler, RequestData};
use smithay_client_toolkit::compositor::CompositorHandler;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{
    KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers, RepeatInfo,
};
use smithay_client_toolkit::seat::pointer::{
    BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, PointerEvent, PointerEventKind, PointerHandler,
};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::xdg::window::{Window, WindowConfigure, WindowHandler};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface};
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use super::super::PresentEvent;
use super::host::{HostState, PointerFocus, SeatEntry};
use super::model::{self, Hit, ResizeEdge as Edge};

// Register the registry state implementation for the host state.
smithay_client_toolkit::delegate_registry!(HostState);
// Forward every protocol object's events to the toolkit data handlers.
smithay_client_toolkit::delegate_dispatch2!(HostState);

impl ProvidesRegistryState for HostState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    smithay_client_toolkit::registry_handlers![SeatState, OutputState];
}

impl OutputHandler for HostState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }
}

impl CompositorHandler for HostState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_factor: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl ShmHandler for HostState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl WindowHandler for HostState {
    fn request_close(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, window: &Window) {
        self.on_window_close(window);
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        window: &Window,
        configure: WindowConfigure,
        serial: u32,
    ) {
        self.on_window_configure(window, configure, serial);
    }
}

impl ActivationHandler for HostState {
    type RequestUdata = SurfaceId;

    fn new_token(&mut self, token: String, data: &RequestData<SurfaceId>) {
        let Some(activation) = self.activation.as_ref() else {
            return;
        };
        if let Some(state) = self.surfaces.get(&data.udata) {
            activation.activate::<HostState>(&state.wl_surface, token);
        }
    }
}

impl HostState {
    fn ensure_seat_entry(&mut self, seat: &wl_seat::WlSeat, qh: &QueueHandle<Self>) -> usize {
        if let Some(index) = self.seats.iter().position(|entry| &entry.seat == seat) {
            return index;
        }
        let data_device = self
            .data_device_manager
            .as_ref()
            .map(|manager| manager.get_data_device(qh, seat));
        self.seats.push(SeatEntry {
            seat: seat.clone(),
            keyboard: None,
            pointer: None,
            data_device,
            shape_device: None,
        });
        self.seats.len().saturating_sub(1)
    }

    pub(super) fn clear_focus_for_surface(&mut self, surface: SurfaceId) {
        if self.focused_surface == Some(surface) {
            self.focused_surface = None;
            self.emit(PresentEvent::Input(HostInputEvent::Blur { surface }));
            self.emit(PresentEvent::SurfaceBlurred(surface));
        }
    }

    fn emit_blur_if_focused(&mut self) {
        if let Some(surface) = self.focused_surface.take() {
            self.emit(PresentEvent::Input(HostInputEvent::Blur { surface }));
            self.emit(PresentEvent::SurfaceBlurred(surface));
        }
    }

    fn focus_keyboard_surface(&mut self, surface: SurfaceId) {
        if self.focused_surface == Some(surface) {
            return;
        }
        self.emit_blur_if_focused();
        self.focused_surface = Some(surface);
        self.emit(PresentEvent::Input(HostInputEvent::Focus { surface }));
        self.emit(PresentEvent::SurfaceFocused(surface));
    }

    fn surface_for_wl(&self, wl_surface: &wl_surface::WlSurface) -> Option<SurfaceId> {
        self.surfaces
            .iter()
            .find(|(_, state)| state.wl_surface == *wl_surface)
            .map(|(id, _)| *id)
    }

    fn seat_index_for_keyboard(&self, keyboard: &wl_keyboard::WlKeyboard) -> Option<usize> {
        self.seats
            .iter()
            .position(|entry| entry.keyboard.as_ref() == Some(keyboard))
    }

    fn seat_index_for_pointer(&self, pointer: &wl_pointer::WlPointer) -> Option<usize> {
        self.seats
            .iter()
            .position(|entry| entry.pointer.as_ref() == Some(pointer))
    }

    fn forward_key(&mut self, event: &KeyEvent, repeat: bool) {
        if self.drag_out.is_some() {
            return;
        }
        let Some(surface) = self.focused_surface else {
            return;
        };
        let Some(key) = model::host_key_from_evdev(event.raw_code) else {
            return;
        };
        let text = model::text_from_utf8(event.utf8.as_deref());
        self.emit(PresentEvent::Input(HostInputEvent::Key {
            surface,
            key,
            down: true,
            repeat,
            text,
        }));
    }

    pub(super) fn on_key_repeat(&mut self, event: KeyEvent) {
        self.forward_key(&event, true);
    }

    fn on_key_release(&mut self, event: &KeyEvent) {
        if self.drag_out.is_some() {
            return;
        }
        let Some(surface) = self.focused_surface else {
            return;
        };
        let Some(key) = model::host_key_from_evdev(event.raw_code) else {
            return;
        };
        self.emit(PresentEvent::Input(HostInputEvent::Key {
            surface,
            key,
            down: false,
            repeat: false,
            text: None,
        }));
    }

    fn handle_pointer_event(
        &mut self,
        pointer: &wl_pointer::WlPointer,
        seat_index: usize,
        event: &PointerEvent,
        dragging_out: bool,
    ) {
        let Some(surface) = self.surface_for_wl(&event.surface) else {
            return;
        };
        let (px, py) = event.position;
        match &event.kind {
            PointerEventKind::Enter { serial } => {
                self.pointer_focus = Some(PointerFocus {
                    surface,
                    pointer: pointer.clone(),
                    seat_index,
                    serial: *serial,
                });
                if let Some(entry) = self.seats.get(seat_index) {
                    self.last_input_serial = Some((entry.seat.clone(), *serial));
                }
                if let Some(state) = self.surfaces.get_mut(&surface) {
                    state.suppress_pointer = false;
                }
                if !dragging_out {
                    self.emit_pointer_move(surface, px, py);
                }
                self.on_cursor_enter();
            }
            PointerEventKind::Leave { .. } => {
                let was_focused = self
                    .pointer_focus
                    .as_ref()
                    .is_some_and(|focus| focus.surface == surface);
                if was_focused {
                    self.pointer_focus = None;
                }
                let suppress = self
                    .surfaces
                    .get_mut(&surface)
                    .map(|state| {
                        let suppressed = state.suppress_pointer;
                        state.suppress_pointer = false;
                        state.left_press = None;
                        suppressed
                    })
                    .unwrap_or(false);
                if !dragging_out && !suppress {
                    self.emit(PresentEvent::Input(HostInputEvent::Leave { surface }));
                }
            }
            PointerEventKind::Motion { .. } => {
                let suppress = self
                    .surfaces
                    .get(&surface)
                    .is_some_and(|state| state.suppress_pointer);
                if !dragging_out && !suppress {
                    self.emit_pointer_move(surface, px, py);
                }
            }
            PointerEventKind::Press { button, serial, .. } => {
                self.handle_pointer_press(
                    pointer,
                    seat_index,
                    surface,
                    *button,
                    *serial,
                    px,
                    py,
                    dragging_out,
                );
            }
            PointerEventKind::Release { button, .. } => {
                let Some(state) = self.surfaces.get_mut(&surface) else {
                    return;
                };
                if state.suppress_pointer {
                    if *button == BTN_LEFT {
                        state.suppress_pointer = false;
                    }
                    return;
                }
                if dragging_out {
                    return;
                }
                let Some(mapped) = map_button(*button) else {
                    return;
                };
                if mapped == PointerButton::Left {
                    state.left_press = None;
                }
                self.emit(PresentEvent::Input(HostInputEvent::PointerButton {
                    surface,
                    button: mapped,
                    down: false,
                }));
            }
            PointerEventKind::Axis {
                horizontal,
                vertical,
                ..
            } => {
                if dragging_out {
                    return;
                }
                let Some(state) = self.surfaces.get_mut(&surface) else {
                    return;
                };
                if state.suppress_pointer {
                    return;
                }
                let dx = if horizontal.is_none() {
                    0
                } else {
                    state.scroll_x.push(
                        horizontal.value120,
                        horizontal.discrete,
                        horizontal.absolute,
                    )
                };
                let vertical_notches = if vertical.is_none() {
                    0
                } else {
                    state
                        .scroll_y
                        .push(vertical.value120, vertical.discrete, vertical.absolute)
                };
                let dy = vertical_notches.saturating_neg();
                if dx != 0 || dy != 0 {
                    self.emit(PresentEvent::Input(HostInputEvent::Wheel {
                        surface,
                        dx,
                        dy,
                    }));
                }
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "a pointer press needs the seat, surface, button, serial and local coordinates"
    )]
    fn handle_pointer_press(
        &mut self,
        _pointer: &wl_pointer::WlPointer,
        seat_index: usize,
        surface: SurfaceId,
        button: u32,
        serial: u32,
        px: f64,
        py: f64,
        dragging_out: bool,
    ) {
        let Some(seat) = self.seats.get(seat_index).map(|entry| entry.seat.clone()) else {
            return;
        };
        self.last_input_serial = Some((seat.clone(), serial));
        let Some(state) = self.surfaces.get_mut(&surface) else {
            return;
        };
        let Some(mapped) = map_button(button) else {
            return;
        };
        if mapped == PointerButton::Left && !dragging_out {
            let size = state.pointer_size();
            let zones = model::hit_zones_for(&state.role);
            let hit = model::hit_test(px, py, size.0, size.1, zones);
            let window = state.window.clone();
            match hit {
                Hit::Drag => {
                    state.suppress_pointer = true;
                    state.left_press = None;
                    window.move_(&seat, serial);
                    return;
                }
                Hit::Resize(edge) => {
                    state.suppress_pointer = true;
                    state.left_press = None;
                    window.resize(&seat, serial, resize_edge(edge));
                    return;
                }
                Hit::Content => {}
            }
        }
        if state.suppress_pointer || dragging_out {
            return;
        }
        if mapped == PointerButton::Left {
            state.left_press = Some(super::surface::LeftPress { serial, seat });
        }
        self.emit(PresentEvent::Input(HostInputEvent::PointerButton {
            surface,
            button: mapped,
            down: true,
        }));
    }

    fn emit_pointer_move(&self, surface: SurfaceId, x: f64, y: f64) {
        let Some(state) = self.surfaces.get(&surface) else {
            return;
        };
        let (width, height) = state.pointer_size();
        self.emit(PresentEvent::Input(HostInputEvent::PointerMove {
            surface,
            x,
            y,
            surface_w: width,
            surface_h: height,
        }));
    }
}

fn map_button(button: u32) -> Option<PointerButton> {
    match button {
        BTN_LEFT => Some(PointerButton::Left),
        BTN_RIGHT => Some(PointerButton::Right),
        BTN_MIDDLE => Some(PointerButton::Middle),
        _ => None,
    }
}

fn resize_edge(edge: Edge) -> ResizeEdge {
    match edge {
        Edge::Top => ResizeEdge::Top,
        Edge::Bottom => ResizeEdge::Bottom,
        Edge::Left => ResizeEdge::Left,
        Edge::Right => ResizeEdge::Right,
        Edge::TopLeft => ResizeEdge::TopLeft,
        Edge::TopRight => ResizeEdge::TopRight,
        Edge::BottomLeft => ResizeEdge::BottomLeft,
        Edge::BottomRight => ResizeEdge::BottomRight,
    }
}

impl SeatHandler for HostState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        let index = self.ensure_seat_entry(&seat, qh);
        match capability {
            Capability::Keyboard => {
                if self.seats[index].keyboard.is_some() {
                    return;
                }
                let loop_handle = self.loop_handle.clone();
                let keyboard = self.seat_state.get_keyboard_with_repeat(
                    qh,
                    &seat,
                    None,
                    loop_handle,
                    Box::new(|state, _keyboard, event| state.on_key_repeat(event)),
                );
                if let Ok(keyboard) = keyboard {
                    self.seats[index].keyboard = Some(keyboard);
                }
            }
            Capability::Pointer => {
                if self.seats[index].pointer.is_some() {
                    return;
                }
                if let Ok(pointer) = self.seat_state.get_pointer(qh, &seat) {
                    let shape_device = self
                        .cursor_shape_manager
                        .as_ref()
                        .map(|manager| manager.get_shape_device(&pointer, qh));
                    self.seats[index].pointer = Some(pointer);
                    self.seats[index].shape_device = shape_device;
                }
            }
            Capability::Touch => {}
            _ => {}
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        let Some(index) = self.seats.iter().position(|entry| entry.seat == seat) else {
            return;
        };
        match capability {
            Capability::Keyboard => {
                if let Some(keyboard) = self.seats[index].keyboard.take() {
                    if keyboard.version() >= 3 {
                        keyboard.release();
                    }
                    self.emit_blur_if_focused();
                }
            }
            Capability::Pointer => {
                if let Some(pointer) = self.seats[index].pointer.take()
                    && pointer.version() >= 3
                {
                    pointer.release();
                }
                self.seats[index].shape_device = None;
                if self
                    .pointer_focus
                    .as_ref()
                    .is_some_and(|focus| focus.seat_index == index)
                {
                    self.pointer_focus = None;
                }
            }
            Capability::Touch => {}
            _ => {}
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        let Some(index) = self.seats.iter().position(|entry| entry.seat == seat) else {
            return;
        };
        if self.seats[index].keyboard.is_some() {
            self.emit_blur_if_focused();
        }
        self.seats.remove(index);
        self.pointer_focus = None;
    }
}

impl KeyboardHandler for HostState {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        keyboard: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        serial: u32,
        raw: &[u32],
        _keysyms: &[Keysym],
    ) {
        let Some(surface_id) = self.surface_for_wl(surface) else {
            return;
        };
        self.focus_keyboard_surface(surface_id);
        if let Some(index) = self.seat_index_for_keyboard(keyboard) {
            self.last_input_serial = Some((self.seats[index].seat.clone(), serial));
        }
        for code in raw {
            if let Some(key) = model::host_key_from_evdev(*code) {
                self.emit(PresentEvent::Input(HostInputEvent::Key {
                    surface: surface_id,
                    key,
                    down: true,
                    repeat: false,
                    text: None,
                }));
            }
        }
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
        if let Some(surface_id) = self.surface_for_wl(surface) {
            self.clear_focus_for_surface(surface_id);
        }
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        self.forward_key(&event, false);
    }

    fn repeat_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        self.forward_key(&event, true);
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        self.on_key_release(&event);
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        _modifiers: Modifiers,
        _raw_modifiers: RawModifiers,
        _layout: u32,
    ) {
    }

    fn update_repeat_info(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _info: RepeatInfo,
    ) {
    }

    fn update_keymap(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _keymap: smithay_client_toolkit::seat::keyboard::Keymap<'_>,
    ) {
    }
}

impl PointerHandler for HostState {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let Some(seat_index) = self.seat_index_for_pointer(pointer) else {
            return;
        };
        let dragging_out = self.drag_out.is_some();
        for event in events {
            self.handle_pointer_event(pointer, seat_index, event, dragging_out);
        }
    }
}
