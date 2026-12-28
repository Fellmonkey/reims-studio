//! Surface window state, message handling and native/capture move and resize
//! interaction.
//!
//! Each surface window owns a top-down 32bpp DIBSection managed by
//! [`super::paint`]; `Present` writes `BlitOp` rows into its memory and
//! invalidates only the touched client rectangles, and `WM_PAINT` copies the
//! DIB 1:1 (or anchored with a matching background fill during a live resize).
#![expect(
    unsafe_code,
    reason = "Win32 window procedures, message queries and window positioning are unsafe by their APIs; every block carries a SAFETY comment"
)]

use std::sync::Arc;
use std::sync::mpsc::Sender;

use reims_stream::layout::{SurfacePlacement, WindowRole};
use reims_stream::types::{Rect, SurfaceId};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    DragDetect, GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, DefWindowProcW, GWLP_USERDATA, GetClientRect, GetSystemMetrics,
    GetWindowLongPtrW, HCURSOR, HICON, HTBORDER, HTCAPTION, HTCLIENT, HTMAXBUTTON, HTMINBUTTON,
    IsIconic, IsZoomed, KillTimer, SC_SIZE, SIZE_MINIMIZED, SM_SWAPBUTTON, SW_MINIMIZE,
    SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW, SetCursor, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE,
    WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_KEYDOWN, WM_KEYUP,
    WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_MOVE, WM_NCCREATE, WM_NCDESTROY, WM_NCHITTEST,
    WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMBUTTONDBLCLK, WM_NCMBUTTONDOWN,
    WM_NCMBUTTONUP, WM_NCMOUSEMOVE, WM_NCRBUTTONDBLCLK, WM_NCRBUTTONDOWN, WM_NCRBUTTONUP, WM_PAINT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SIZE, WM_SIZING, WM_SYSCHAR,
    WM_SYSCOMMAND, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
};

use super::super::mapping;
use super::super::{HostInputEvent, PointerButton, PresentEvent, PresentedRect};
use super::drag;
use super::drop::SurfaceDrop;
use super::host;
use super::input;
use super::input::WM_MOUSELEAVE;
use super::paint::{self, Dib};
use super::resize;
use super::system;
use super::titlebar::{self, TitlebarHit};

/// Surface-window timer that drains pending Present commands while a native
/// modal move/size loop owns the message pump.
const HOST_PUMP_TIMER_ID: usize = 2;
const HOST_PUMP_INTERVAL_MS: u32 = 8;

/// State owned by one host surface window.
pub(super) struct Window {
    pub(super) surface: SurfaceId,
    pub(super) hwnd: HWND,
    pub(super) style: WINDOW_STYLE,
    pub(super) ex_style: WINDOW_EX_STYLE,
    pub(super) focusable: bool,
    pub(super) placement: Option<SurfacePlacement>,
    pub(super) applied_logical_size: (u32, u32),
    pub(super) applied_logical_origin: (i32, i32),
    /// Guest-derived placement rectangle in host logical pixels, without the
    /// per-window host offset.
    pub(super) desired_logical: Option<Rect>,
    /// Per-window host offset in logical pixels (used by App windows and
    /// inherited from the owner by sheets/popups).
    pub(super) offset_logical: (i32, i32),
    /// Offset before the guest window was zoomed to fill the display, restored
    /// when the guest reports the unzoomed bounds again.
    pub(super) pre_zoom_offset: Option<(i32, i32)>,
    /// Last physical content target this window was positioned to.
    pub(super) last_target_phys: Option<Rect>,
    /// Whether a native Windows move/size loop or a capture-driven fallback
    /// drag owns the interaction.
    pub(super) in_move: bool,
    /// Cursor offset from the window origin while a capture-driven move owns
    /// the interaction (Windows full-drag setting off).
    pub(super) custom_move_grab: Option<(i32, i32)>,
    /// Edge or corner currently being resized from the host border.
    pub(super) sizing_edge: Option<resize::ResizeEdge>,
    /// Left-edge resize: keep the 1:1 frame aligned with the right client edge
    /// while the host window runs ahead of the guest window.
    pub(super) anchor_right: bool,
    /// Top-edge resize: align the 1:1 frame with the bottom client edge.
    pub(super) anchor_bottom: bool,
    /// Host logical window rectangle when the resize began.
    pub(super) resize_start_host: Option<Rect>,
    /// Cursor screen position (host logical) when a capture-driven resize
    /// began.
    pub(super) resize_start_cursor: Option<(i32, i32)>,
    /// Whether the synthetic guest pointer is held for this resize.
    pub(super) resize_pointer_down: bool,
    /// Initial guest pointer grab point captured when the resize began.
    pub(super) resize_grab_guest: Option<(f64, f64)>,
    /// Last guest point sent to the synthetic resize drag.
    pub(super) resize_last_guest: Option<(f64, f64)>,
    /// Reconciliation guard deadline after a host resize ends.
    pub(super) resize_guard_until: Option<std::time::Instant>,
    /// When this window last received host focus (used to keep a just
    /// focused window on top while guest stacking catches up).
    pub(super) focused_at: Option<std::time::Instant>,
    /// A deferred synthetic zoom click timer is armed for this window.
    pub(super) zoom_timer_pending: bool,
    /// Borderless rounded surface (DWM attributes and window region).
    pub(super) rounded: bool,
    /// Owned sheet/popup windows that move with this window.
    pub(super) owned: Vec<*mut Window>,
    pub(super) client_phys: (u32, u32),
    pub(super) presented: Rect,
    pub(super) title: String,
    pub(super) bundle: String,
    pub(super) app: String,
    pub(super) icon_big: Option<HICON>,
    pub(super) icon_small: Option<HICON>,
    pub(super) dib: Option<Dib>,
    pub(super) suppress_user_events: bool,
    pub(super) pointer_tracked: bool,
    pub(super) wheel_dy: i32,
    pub(super) wheel_dx: i32,
    pub(super) cursor: HCURSOR,
    pub(super) host_scale: f32,
    pub(super) events: Sender<PresentEvent>,
    pub(super) drop: Option<Arc<SurfaceDrop>>,
    pub(super) drop_registered: bool,
    pub(super) visible: bool,
}

impl Window {
    /// Drops capture-move bookkeeping without touching Win32 capture state.
    pub(super) fn clear_custom_move(&mut self) -> bool {
        if self.custom_move_grab.take().is_none() {
            return false;
        }
        self.in_move = false;
        true
    }

    /// Reports the settled host origin after a move drag or user move
    /// without flooding the engine with one event per `WM_MOVE` step.
    pub(super) fn emit_move_event(&self) {
        let (x, y) = self.applied_logical_origin;
        self.emit(PresentEvent::MovedByUser {
            surface: self.surface,
            x,
            y,
        });
    }

    pub(super) fn emit(&self, event: PresentEvent) {
        let _ = self.events.send(event);
    }

    /// Ensures the DIB matches `width x height`, replacing it when the size
    /// changed. Returns whether a buffer exists afterwards.
    pub(super) fn ensure_dib(&mut self, width: u32, height: u32) -> bool {
        if self
            .dib
            .as_ref()
            .is_some_and(|dib| dib.width() == width && dib.height() == height)
        {
            return true;
        }
        self.dib = Dib::new(width, height);
        self.dib.is_some()
    }

    /// Current presented geometry for drag coordinate normalization.
    pub(super) fn drop_presented(&self) -> PresentedRect {
        let (w, h) = self.client_phys;
        PresentedRect {
            image_rect: Rect::new(
                0,
                0,
                i32::try_from(w).unwrap_or(i32::MAX),
                i32::try_from(h).unwrap_or(i32::MAX),
            ),
            presented: self.presented,
        }
    }

    pub(super) fn is_app(&self) -> bool {
        matches!(
            self.placement.as_ref().map(|placement| &placement.role),
            Some(WindowRole::App)
        )
    }

    fn emit_pointer_move(&self, x: f64, y: f64) {
        let (surface_w, surface_h) = self.client_phys;
        self.emit(PresentEvent::Input(HostInputEvent::PointerMove {
            surface: self.surface,
            x,
            y,
            surface_w,
            surface_h,
        }));
    }

    fn emit_pointer_button(&self, button: PointerButton, down: bool) {
        self.emit(PresentEvent::Input(HostInputEvent::PointerButton {
            surface: self.surface,
            button,
            down,
        }));
    }

    /// Synthesizes `clicks` left-button click pairs at client `(x, y)` through
    /// the normal input flow.
    fn emit_client_clicks(&self, x: f64, y: f64, clicks: usize) {
        self.emit_pointer_move(x, y);
        for _ in 0..clicks {
            self.emit_pointer_button(PointerButton::Left, true);
            self.emit_pointer_button(PointerButton::Left, false);
        }
    }
}

pub(super) use super::super::mapping::client_to_guest_local;

impl Drop for Window {
    fn drop(&mut self) {
        if let Some(icon) = self.icon_big.take() {
            system::destroy_icon(icon);
        }
        if let Some(icon) = self.icon_small.take() {
            system::destroy_icon(icon);
        }
    }
}

fn handle_size(win: &mut Window, hwnd: HWND, wparam: WPARAM, lparam: LPARAM) {
    let kind = mapping::low_word(wparam.0);
    let packed = usize::try_from(lparam.0).unwrap_or(0);
    let width = mapping::low_word(packed);
    let height = mapping::low_word(packed >> 16);
    if kind == SIZE_MINIMIZED || width == 0 || height == 0 {
        return;
    }
    win.client_phys = (width, height);
    if win.rounded && win.sizing_edge.is_none() && !win.in_move {
        system::apply_rounded_region(hwnd, win.host_scale, width, height);
    }
    let presented = win.drop_presented();
    if let Some(drop) = win.drop.as_ref() {
        drop.update_presented(presented);
    }
    if win.suppress_user_events {
        return;
    }
    let scale = mapping::sanitize_scale(win.host_scale);
    let Ok(width_i) = i32::try_from(width) else {
        return;
    };
    let Ok(height_i) = i32::try_from(height) else {
        return;
    };
    let logical_w = u32::try_from(mapping::physical_to_logical(width_i, scale)).unwrap_or(0);
    let logical_h = u32::try_from(mapping::physical_to_logical(height_i, scale)).unwrap_or(0);
    if logical_w == 0 || logical_h == 0 || (logical_w, logical_h) == win.applied_logical_size {
        return;
    }
    win.applied_logical_size = (logical_w, logical_h);
    if win.sizing_edge.is_some() {
        return;
    }
    win.emit(PresentEvent::ResizedByUser {
        surface: win.surface,
        w: logical_w,
        h: logical_h,
        scale,
    });
}

fn primary_button_down() -> bool {
    // SAFETY: querying system metrics and async key state have no pointer
    // preconditions.
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    let vk = if swapped { VK_RBUTTON.0 } else { VK_LBUTTON.0 };
    // SAFETY: plain key-state query for a fixed virtual-key code.
    let state = unsafe { GetAsyncKeyState(i32::from(vk)) };
    (u16::from_ne_bytes(state.to_ne_bytes()) & 0x8000) != 0
}

fn handle_move(win: &mut Window, hwnd: HWND) {
    if win.suppress_user_events {
        return;
    }
    // Edge resizing from the left/top moves the window; the per-window offset
    // stays fixed while the guest window catches up to the same edges.
    if win.sizing_edge.is_some() {
        return;
    }
    // SAFETY: `hwnd` is live; minimized windows have stale move geometry.
    if unsafe { IsIconic(hwnd) }.as_bool() {
        return;
    }
    let mut origin = POINT { x: 0, y: 0 };
    // SAFETY: `hwnd` is live and `origin` is a valid POINT.
    if !unsafe { ClientToScreen(hwnd, &mut origin) }.as_bool() {
        return;
    }
    let scale = mapping::sanitize_scale(win.host_scale);
    let logical_x = mapping::physical_to_logical(origin.x, scale);
    let logical_y = mapping::physical_to_logical(origin.y, scale);
    if win.is_app()
        && let Some(desired) = win.desired_logical
    {
        let new_offset = drag::anchored_offset((logical_x, logical_y), desired);
        if new_offset != win.offset_logical {
            let old_target = win.last_target_phys;
            win.offset_logical = new_offset;
            win.pre_zoom_offset = None;
            let target_logical = Rect::new(
                desired.x.saturating_add(new_offset.0),
                desired.y.saturating_add(new_offset.1),
                desired.w,
                desired.h,
            );
            let target_phys = mapping::logical_rect_to_physical(target_logical, scale);
            win.last_target_phys = Some(target_phys);
            if let Some(old) = old_target {
                let dx = target_phys.x.saturating_sub(old.x);
                let dy = target_phys.y.saturating_sub(old.y);
                drag::move_owned_windows(win, dx, dy);
            }
        }
    }
    if (logical_x, logical_y) == win.applied_logical_origin {
        return;
    }
    win.applied_logical_origin = (logical_x, logical_y);
    if !win.in_move {
        // Native modal moves and capture moves report once their drag ends
        // instead of emitting (and logging) an event for every WM_MOVE.
        win.emit(PresentEvent::MovedByUser {
            surface: win.surface,
            x: logical_x,
            y: logical_y,
        });
    }
}

fn handle_dpi_changed(win: &mut Window, hwnd: HWND, lparam: LPARAM) {
    if lparam.0 == 0 {
        return;
    }
    // SAFETY: OLE/Win32 passes a valid suggested RECT pointer in lParam.
    let suggested = unsafe { *(lparam.0 as *const RECT) };
    win.suppress_user_events = true;
    // SAFETY: `hwnd` is a live window and the suggested rectangle comes from
    // the system; no z-order or activation change is requested.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            suggested.left,
            suggested.top,
            suggested.right - suggested.left,
            suggested.bottom - suggested.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    win.suppress_user_events = false;
    let mut rect = RECT::default();
    // SAFETY: `hwnd` is live and `rect` is a valid output RECT.
    if unsafe { GetClientRect(hwnd, &mut rect) }.is_ok() {
        let width = u32::try_from(rect.right - rect.left).unwrap_or(0);
        let height = u32::try_from(rect.bottom - rect.top).unwrap_or(0);
        if width > 0 && height > 0 {
            win.client_phys = (width, height);
            if win.rounded {
                system::apply_rounded_region(hwnd, win.host_scale, width, height);
            }
        }
    }
}

pub(super) fn client_point_from_screen(hwnd: HWND, lparam: LPARAM) -> Option<(f64, f64)> {
    let (screen_x, screen_y) = mapping::split_lparam(lparam.0);
    system::screen_to_client(hwnd, screen_x, screen_y)
}

fn nc_caption_hit(win: &Window, hwnd: HWND, lparam: LPARAM) -> bool {
    if !win.is_app() {
        return false;
    }
    let Some(placement) = win.placement.as_ref() else {
        return false;
    };
    let (w, h) = win.client_phys;
    if w == 0 || h == 0 {
        return false;
    }
    let Some((client_x, client_y)) = client_point_from_screen(hwnd, lparam) else {
        return false;
    };
    let (guest_x, guest_y) =
        client_to_guest_local(client_x, client_y, (w, h), placement.visible_rect);
    titlebar::app_titlebar_hit(guest_x, guest_y, placement.traffic_lights) == TitlebarHit::Caption
}

fn forward_screen_click(
    win: &Window,
    hwnd: HWND,
    lparam: LPARAM,
    button: PointerButton,
    clicks: usize,
) -> bool {
    let Some((client_x, client_y)) = client_point_from_screen(hwnd, lparam) else {
        return false;
    };
    if button == PointerButton::Left {
        win.emit_client_clicks(client_x, client_y, clicks);
    } else {
        win.emit_pointer_move(client_x, client_y);
        for _ in 0..clicks.max(1) {
            win.emit_pointer_button(button, true);
            win.emit_pointer_button(button, false);
        }
    }
    true
}

fn handle_nc_lbutton_down(
    win: &mut Window,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    if !win.is_app() {
        return None;
    }
    let hit = mapping::low_word(wparam.0);
    if let Some(edge) = resize::edge_from_hit(hit) {
        drag::activate_window(hwnd);
        let maximized = unsafe { IsZoomed(hwnd) }.as_bool();
        if !maximized && resize::prepare_resize(win, hwnd, edge, lparam) {
            if system::drag_full_windows() {
                // Start Windows' native modal size loop for this edge: it runs
                // the host window at native frame rate, sends WM_SIZING for each
                // proposal (which drives the synthetic guest edge drag) and keeps
                // the pointer captured without a custom SetWindowPos loop.
                let command = SC_SIZE.saturating_add(hit.saturating_sub(9));
                // SAFETY: `hwnd` is live; SC_SIZE with WMSZ_* in the low word
                // enters the default sizing loop for the hit-tested edge.
                let _ = unsafe {
                    SendMessageW(
                        hwnd,
                        WM_SYSCOMMAND,
                        Some(WPARAM(command as usize)),
                        Some(lparam),
                    )
                };
            } else {
                // Windows only draws an outline while resizing when "Show
                // window contents while dragging" is off; drive the host
                // rectangle live with mouse capture instead.
                let (press_x, press_y) = mapping::split_lparam(lparam.0);
                resize::start_capture_resize(win, hwnd, (press_x, press_y));
            }
        }
        return Some(LRESULT(0));
    }
    if hit == HTMINBUTTON {
        // SAFETY: `hwnd` is a live window; minimizing is handled by the host
        // taskbar and never forwarded to the guest.
        let _ = unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
        return Some(LRESULT(0));
    }
    if hit == HTMAXBUTTON {
        // Option-click on the green button performs a zoom/fill inside the
        // current desktop instead of entering a fullscreen Space. The click
        // is deferred briefly so a focus activation raised by the same click
        // reaches the guest before the synthetic zoom click.
        let _ = resize::schedule_zoom_option_click(win, hwnd);
        return Some(LRESULT(0));
    }
    if hit == HTBORDER {
        // Unclassified traffic-light cluster point: swallow it so it cannot
        // reach a guest button as a raw click.
        return Some(LRESULT(0));
    }
    if hit == HTCAPTION {
        let (screen_x, screen_y) = mapping::split_lparam(lparam.0);
        let point = POINT {
            x: screen_x,
            y: screen_y,
        };
        // SAFETY: `hwnd` is live; DragDetect blocks until the mouse moves
        // past the drag threshold or the button is released.
        drag::activate_window(hwnd);
        let dragged = unsafe { DragDetect(hwnd, point) }.as_bool();
        if dragged && primary_button_down() {
            if system::drag_full_windows() {
                // SAFETY: the button is still held after DragDetect: let the
                // default procedure run Windows' native modal move loop.
                // Nothing is sent to the guest first, so macOS cannot start a
                // competing window drag. The guest window stays in place and
                // the host offset is updated from WM_MOVE.
                return Some(unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) });
            }
            // With the full-drag setting off the native loop only draws an
            // outline; follow the pointer with mouse capture instead.
            let (press_x, press_y) = mapping::split_lparam(lparam.0);
            if drag::begin_custom_move(win, hwnd, (press_x, press_y)) {
                return Some(LRESULT(0));
            }
        }
        forward_screen_click(win, hwnd, lparam, PointerButton::Left, 1);
        return Some(LRESULT(0));
    }
    None
}

fn handle_nc_other_button(win: &Window, hwnd: HWND, msg: u32, lparam: LPARAM) -> Option<LRESULT> {
    if !nc_caption_hit(win, hwnd, lparam) {
        return None;
    }
    let (button, down, double) = match msg {
        WM_NCRBUTTONDOWN => (PointerButton::Right, true, false),
        WM_NCRBUTTONUP => (PointerButton::Right, false, false),
        WM_NCRBUTTONDBLCLK => (PointerButton::Right, true, true),
        WM_NCMBUTTONDOWN => (PointerButton::Middle, true, false),
        WM_NCMBUTTONUP => (PointerButton::Middle, false, false),
        WM_NCMBUTTONDBLCLK => (PointerButton::Middle, true, true),
        _ => return None,
    };
    let Some((client_x, client_y)) = client_point_from_screen(hwnd, lparam) else {
        return Some(LRESULT(0));
    };
    win.emit_pointer_move(client_x, client_y);
    if double {
        win.emit_pointer_button(button, true);
        win.emit_pointer_button(button, false);
    } else {
        win.emit_pointer_button(button, down);
    }
    Some(LRESULT(0))
}

/// Handles one message for a live surface window.
unsafe fn handle_message(
    raw: *mut Window,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        // SAFETY: `raw` points to the live Window until DestroyWindow returns.
        unsafe {
            let _ = KillTimer(Some(hwnd), HOST_PUMP_TIMER_ID);
            drag::cancel_custom_move(&mut *raw);
            resize::cancel_resize(&mut *raw);
        }
        // SAFETY: clears the user-data slot before the window is freed.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }
        // SAFETY: forwards the message to the default window procedure.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // Pumping Present commands inside the modal move/size loop can destroy
    // this or another surface; run the pump before borrowing the Window and
    // re-check that this window is still alive afterwards.
    if msg == WM_SIZING || (msg == WM_TIMER && wparam.0 == HOST_PUMP_TIMER_ID) {
        host::pump_host_commands();
        // SAFETY: reading the user-data slot is valid for any window handle;
        // a destroyed window reports zero.
        let stored = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
        if stored == 0 || stored as *mut Window != raw {
            return LRESULT(0);
        }
    }
    // SAFETY: `raw` points to the Window owned by the host until after
    // DestroyWindow returns; the window procedure only runs on that thread
    // while the Window is alive.
    let win = unsafe { &mut *raw };
    match msg {
        WM_PAINT => {
            // SAFETY: `raw` is valid for the duration of this call.
            unsafe { paint::paint(win, hwnd) };
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            handle_size(win, hwnd, wparam, lparam);
            // SAFETY: lets the default procedure apply any standard sizing
            // side effects after the surface handled the message.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOVE => {
            handle_move(win, hwnd);
            LRESULT(0)
        }
        WM_ENTERSIZEMOVE => {
            win.in_move = true;
            // SAFETY: `hwnd` is live; the timer drains queued Present
            // commands while the nested modal move/size loop runs.
            let _ =
                unsafe { SetTimer(Some(hwnd), HOST_PUMP_TIMER_ID, HOST_PUMP_INTERVAL_MS, None) };
            // SAFETY: forwards the notification to the default procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CAPTURECHANGED => {
            if !drag::capture_lost_custom_move(win) {
                resize::capture_lost_custom_resize(win, hwnd);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == HOST_PUMP_TIMER_ID {
                // Commands were already pumped before borrowing the window.
                LRESULT(0)
            } else if resize::handle_zoom_timer(win, hwnd, wparam.0).is_some() {
                LRESULT(0)
            } else {
                // SAFETY: forwards the timer message to the default procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_EXITSIZEMOVE => {
            win.in_move = false;
            // SAFETY: `hwnd` is live; clears the modal-loop pump timer.
            let _ = unsafe { KillTimer(Some(hwnd), HOST_PUMP_TIMER_ID) };
            if win.sizing_edge.is_some() {
                resize::finish_resize(win, hwnd);
            } else {
                win.anchor_right = false;
                win.anchor_bottom = false;
                win.emit_move_event();
            }
            // SAFETY: forwards the notification to the default procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SIZING => {
            resize::handle_sizing(win, lparam);
            // SAFETY: lets the default procedure complete the proposal.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_NCHITTEST => {
            if win.is_app()
                && let Some(placement) = win.placement.as_ref()
            {
                let (w, h) = win.client_phys;
                if w > 0
                    && h > 0
                    && let Some((client_x, client_y)) = client_point_from_screen(hwnd, lparam)
                {
                    // SAFETY: `hwnd` is live; IsZoomed has no pointer
                    // preconditions.
                    let maximized = unsafe { IsZoomed(hwnd) }.as_bool();
                    if !maximized
                        && let Some(edge) =
                            resize::edge_resize_hit(client_x, client_y, w, h, win.host_scale)
                    {
                        return LRESULT(isize::try_from(resize::hit_code(edge)).unwrap_or(0));
                    }
                    let (guest_x, guest_y) =
                        client_to_guest_local(client_x, client_y, (w, h), placement.visible_rect);
                    let hit = match titlebar::app_titlebar_hit(
                        guest_x,
                        guest_y,
                        placement.traffic_lights,
                    ) {
                        TitlebarHit::Client => HTCLIENT,
                        TitlebarHit::Cluster => HTBORDER,
                        TitlebarHit::Caption => HTCAPTION,
                        TitlebarHit::Minimize => HTMINBUTTON,
                        TitlebarHit::Zoom => HTMAXBUTTON,
                    };
                    return LRESULT(isize::try_from(hit).unwrap_or(0));
                }
            }
            // SAFETY: forwards the message to the default procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_NCLBUTTONDOWN => {
            if let Some(result) = handle_nc_lbutton_down(win, hwnd, msg, wparam, lparam) {
                result
            } else {
                // SAFETY: forwards the message to the default procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_NCLBUTTONDBLCLK => {
            let hit = mapping::low_word(wparam.0);
            if win.is_app() && hit == HTCAPTION {
                forward_screen_click(win, hwnd, lparam, PointerButton::Left, 1);
                LRESULT(0)
            } else if win.is_app() && hit == HTBORDER {
                LRESULT(0)
            } else {
                // SAFETY: forwards the message to the default procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_NCLBUTTONUP => {
            if drag::finish_custom_move(win)
                || resize::finish_custom_resize(win, hwnd)
                || (win.is_app() && mapping::low_word(wparam.0) == HTBORDER)
            {
                LRESULT(0)
            } else {
                // SAFETY: forwards the message to the default procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_NCRBUTTONDOWN | WM_NCRBUTTONUP | WM_NCRBUTTONDBLCLK | WM_NCMBUTTONDOWN
        | WM_NCMBUTTONUP | WM_NCMBUTTONDBLCLK => {
            if let Some(result) = handle_nc_other_button(win, hwnd, msg, lparam) {
                result
            } else {
                // SAFETY: forwards the message to the default procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_CLOSE => {
            win.emit(PresentEvent::ClosedByUser(win.surface));
            LRESULT(0)
        }
        WM_SETFOCUS => {
            win.focused_at = Some(std::time::Instant::now());
            win.emit(PresentEvent::Input(super::super::HostInputEvent::Focus {
                surface: win.surface,
            }));
            win.emit(PresentEvent::SurfaceFocused(win.surface));
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            win.emit(PresentEvent::Input(super::super::HostInputEvent::Blur {
                surface: win.surface,
            }));
            win.emit(PresentEvent::SurfaceBlurred(win.surface));
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if let Some(edge) = win.sizing_edge
                && let Some(cursor) = resize::load_cursor(resize::resize_cursor_for_edge(edge))
            {
                // SAFETY: sets a shared system cursor loaded above; capture
                // can report arbitrary hit codes while the drag is active.
                let _ = unsafe { SetCursor(Some(cursor)) };
                return LRESULT(1);
            }
            let packed = usize::try_from(lparam.0).unwrap_or(0);
            let hit = mapping::low_word(packed);
            if win.is_app()
                && let Some(kind) = resize::resize_cursor_for_hit(hit)
                && let Some(cursor) = resize::load_cursor(kind)
            {
                // SAFETY: sets a shared system cursor loaded above.
                let _ = unsafe { SetCursor(Some(cursor)) };
                return LRESULT(1);
            }
            if hit == HTCLIENT {
                let cursor = if win.cursor.0.is_null() {
                    None
                } else {
                    Some(win.cursor)
                };
                // SAFETY: sets the cursor for this window's current client
                // area; a null cursor is not passed.
                let _ = unsafe { SetCursor(cursor) };
                return LRESULT(1);
            }
            // SAFETY: forwards non-client cursor handling to the default
            // window procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEMOVE => {
            if drag::update_custom_move(win, hwnd)
                || resize::update_custom_resize(win, hwnd)
                || win.in_move
                || input::handle_mouse(win, hwnd, msg, wparam, lparam)
            {
                LRESULT(0)
            } else {
                // SAFETY: forwards the message to the default procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_LBUTTONUP => {
            if drag::finish_custom_move(win)
                || resize::finish_custom_resize(win, hwnd)
                || win.in_move
                || input::handle_mouse(win, hwnd, msg, wparam, lparam)
            {
                LRESULT(0)
            } else {
                // SAFETY: forwards the message to the default procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN
        | WM_MBUTTONUP | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            if win.in_move || input::handle_mouse(win, hwnd, msg, wparam, lparam) {
                LRESULT(0)
            } else {
                // SAFETY: forwards the message to the default procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_NCMOUSEMOVE => {
            if input::handle_nc_mouse(win, hwnd, msg, lparam) {
                LRESULT(0)
            } else {
                // SAFETY: forwards the message to the default procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            if let Some(result) = input::handle_key(win, msg, wparam, lparam) {
                result
            } else {
                // SAFETY: forwards the message to the default procedure.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_CHAR | WM_SYSCHAR => LRESULT(0),
        WM_DPICHANGED => {
            handle_dpi_changed(win, hwnd, lparam);
            LRESULT(0)
        }
        _ => {
            // SAFETY: forwards the message to the default procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

/// The shared window procedure for all surface windows.
///
/// # Safety
///
/// Win32 invokes this only on the Surface Host Thread for windows created
/// with a valid `Window` pointer in `lpCreateParams`.
pub(super) unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        // SAFETY: Windows passes a valid CREATESTRUCTW pointer in lParam for
        // WM_NCCREATE; `lpCreateParams` is the Window pointer supplied to
        // CreateWindowExW.
        let create = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        // SAFETY: stores the Window pointer in the window's user-data slot
        // for later messages.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        // SAFETY: forwards WM_NCCREATE to the default window procedure.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: reads the user-data slot set at WM_NCCREATE; it is null only
    // for windows not created by this backend.
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Window;
    if raw.is_null() {
        // SAFETY: forwards the message to the default procedure.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: the pointer was stored at creation and remains alive until
    // after DestroyWindow returns.
    unsafe { handle_message(raw, hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_to_guest_local_scales_by_visible_rect() {
        let visible = Rect::new(100, 80, 400, 300);
        let (x, y) = client_to_guest_local(200.0, 150.0, (800, 600), visible);
        assert!((x - 100.0).abs() < 1e-9);
        assert!((y - 75.0).abs() < 1e-9);
        let (x, y) = client_to_guest_local(10.0, 20.0, (0, 0), visible);
        assert_eq!((x, y), (0.0, 0.0));
    }
}
