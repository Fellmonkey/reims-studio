//! App-window edge resize geometry and synthetic guest pointer drag.
//!
//! A resize runs inside Windows' native modal size loop (`SC_SIZE` via
//! `WM_SYSCOMMAND`) on the surface host thread. Each `WM_SIZING` proposal is
//! streamed to a synthetic guest edge/corner drag, so the guest window
//! resizes live with the host rectangle. A window timer and `WM_SIZING` drain
//! queued Present commands during the modal loop so fresh guest frames keep
//! arriving.
//!
//! Limitations: the synthetic edge drag relies on the guest pointer landing
//! inside the guest window's resize band (clipped/offscreen windows can
//! miss), and guest minimum/maximum sizes or display edges can reject the
//! host rectangle (the engine reconciliation then snaps the host window back
//! to guest bounds).
#![expect(
    unsafe_code,
    reason = "Win32 capture, cursor and window positioning used during app window resizing are Win32 APIs; every block carries a SAFETY comment"
)]

use std::time::{Duration, Instant};

use reims_stream::input::{HostInputEvent, PointerButton};
use reims_stream::layout::TrafficLights;
use reims_stream::types::{Rect, SurfaceId};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowRect, HCURSOR, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTRIGHT,
    HTTOP, HTTOPLEFT, HTTOPRIGHT, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, KillTimer,
    LoadCursorW, SWP_NOACTIVATE, SWP_NOZORDER, SetTimer, SetWindowPos,
};

use super::super::PresentEvent;
use super::super::mapping;
use super::system;
use super::window::{Window, client_point_from_screen, client_to_guest_local};

/// How long an app window keeps its user rectangle after a host resize ends
/// before engine reconciliation may position it again.
pub(super) const RESIZE_GUARD_MS: u64 = 120;
/// Minimum resize band width in client pixels at 100% scale.
const EDGE_BAND_MIN_PX: f64 = 5.0;
/// Resize band width per host scale factor.
const EDGE_BAND_SCALE: f64 = 4.0;
/// Minimum corner diagonal budget in client pixels at 100% scale.
const CORNER_MIN_PX: f64 = 12.0;
/// Corner diagonal budget per host scale factor.
const CORNER_SCALE: f64 = 12.0;
/// Inset from both window edges for corner grab points (guest points).
const CORNER_GRAB_INSET_PT: f64 = 4.0;
/// Inset from the dragged edge for edge grab points (guest points).
const EDGE_GRAB_INSET_PT: f64 = 1.0;
/// Minimum logical width and height of a host window during a resize.
pub(super) const MIN_HOST_SIZE_PT: i32 = 64;

/// Edge or corner of an app window that the user grabbed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResizeEdge {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl ResizeEdge {
    fn moves_left(self) -> bool {
        matches!(self, Self::Left | Self::TopLeft | Self::BottomLeft)
    }

    fn moves_right(self) -> bool {
        matches!(self, Self::Right | Self::TopRight | Self::BottomRight)
    }

    fn moves_top(self) -> bool {
        matches!(self, Self::Top | Self::TopLeft | Self::TopRight)
    }

    fn moves_bottom(self) -> bool {
        matches!(self, Self::Bottom | Self::BottomLeft | Self::BottomRight)
    }
}

/// System cursor shape for a resize edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResizeCursorKind {
    We,
    Ns,
    Nwse,
    Nesw,
}

/// Classifies a client point against an app window's resize band and corner
/// diagonal zones. Returns `None` when the point is outside the band.
///
/// The corner budget is `corner + band` where `corner = max(12, 12 * scale)`
/// and `band = max(5, 4 * scale)`; the traffic-light point `(16, 14)` at 100%
/// scale has `16 + 14 > 17`, so it never becomes a corner.
pub(super) fn edge_resize_hit(
    x: f64,
    y: f64,
    width: u32,
    height: u32,
    scale: f32,
) -> Option<ResizeEdge> {
    if width == 0 || height == 0 || !x.is_finite() || !y.is_finite() {
        return None;
    }
    let w = f64::from(width);
    let h = f64::from(height);
    if x < 0.0 || y < 0.0 || x > w || y > h {
        return None;
    }
    let scale = f64::from(mapping::sanitize_scale(scale));
    let band = (EDGE_BAND_SCALE * scale).max(EDGE_BAND_MIN_PX);
    let corner = (CORNER_SCALE * scale).max(CORNER_MIN_PX);
    let diagonal = corner + band;
    let left = x;
    let right = w - x;
    let top = y;
    let bottom = h - y;
    if left + top <= diagonal {
        return Some(ResizeEdge::TopLeft);
    }
    if right + top <= diagonal {
        return Some(ResizeEdge::TopRight);
    }
    if left + bottom <= diagonal {
        return Some(ResizeEdge::BottomLeft);
    }
    if right + bottom <= diagonal {
        return Some(ResizeEdge::BottomRight);
    }
    if top <= band {
        return Some(ResizeEdge::Top);
    }
    if bottom <= band {
        return Some(ResizeEdge::Bottom);
    }
    if left <= band {
        return Some(ResizeEdge::Left);
    }
    if right <= band {
        return Some(ResizeEdge::Right);
    }
    None
}

/// Hit-test code (`HTLEFT` ... `HTBOTTOMRIGHT`) for `edge`.
pub(super) fn hit_code(edge: ResizeEdge) -> u32 {
    match edge {
        ResizeEdge::Left => HTLEFT,
        ResizeEdge::Right => HTRIGHT,
        ResizeEdge::Top => HTTOP,
        ResizeEdge::Bottom => HTBOTTOM,
        ResizeEdge::TopLeft => HTTOPLEFT,
        ResizeEdge::TopRight => HTTOPRIGHT,
        ResizeEdge::BottomLeft => HTBOTTOMLEFT,
        ResizeEdge::BottomRight => HTBOTTOMRIGHT,
    }
}

/// Inverse of [`hit_code`].
pub(super) fn edge_from_hit(hit: u32) -> Option<ResizeEdge> {
    match hit {
        HTLEFT => Some(ResizeEdge::Left),
        HTRIGHT => Some(ResizeEdge::Right),
        HTTOP => Some(ResizeEdge::Top),
        HTBOTTOM => Some(ResizeEdge::Bottom),
        HTTOPLEFT => Some(ResizeEdge::TopLeft),
        HTTOPRIGHT => Some(ResizeEdge::TopRight),
        HTBOTTOMLEFT => Some(ResizeEdge::BottomLeft),
        HTBOTTOMRIGHT => Some(ResizeEdge::BottomRight),
        _ => None,
    }
}

/// Cursor shape for a resize edge.
pub(super) fn resize_cursor_for_edge(edge: ResizeEdge) -> ResizeCursorKind {
    match edge {
        ResizeEdge::Left | ResizeEdge::Right => ResizeCursorKind::We,
        ResizeEdge::Top | ResizeEdge::Bottom => ResizeCursorKind::Ns,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => ResizeCursorKind::Nwse,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => ResizeCursorKind::Nesw,
    }
}

/// Cursor shape for a resize hit-test code.
pub(super) fn resize_cursor_for_hit(hit: u32) -> Option<ResizeCursorKind> {
    edge_from_hit(hit).map(resize_cursor_for_edge)
}

/// Loads the shared system cursor for `kind`.
pub(super) fn load_cursor(kind: ResizeCursorKind) -> Option<HCURSOR> {
    let id = match kind {
        ResizeCursorKind::We => IDC_SIZEWE,
        ResizeCursorKind::Ns => IDC_SIZENS,
        ResizeCursorKind::Nwse => IDC_SIZENWSE,
        ResizeCursorKind::Nesw => IDC_SIZENESW,
    };
    // SAFETY: loading a shared system cursor needs no preconditions and the
    // returned handle must not be destroyed.
    unsafe { LoadCursorW(None, id) }.ok()
}

/// Guest window-local point used to grab a corner of a guest window described
/// by `rect` (guest display points): four points inside each edge at a rounded
/// corner, close enough to register as a diagonal resize without landing
/// outside the rounded shape.
pub(super) fn guest_corner_grab(edge: ResizeEdge, rect: Rect) -> (f64, f64) {
    let x = f64::from(rect.x);
    let y = f64::from(rect.y);
    let w = f64::from(rect.w.max(1));
    let h = f64::from(rect.h.max(1));
    match edge {
        ResizeEdge::TopLeft => (x + CORNER_GRAB_INSET_PT, y + CORNER_GRAB_INSET_PT),
        ResizeEdge::TopRight => (x + w - CORNER_GRAB_INSET_PT, y + CORNER_GRAB_INSET_PT),
        ResizeEdge::BottomLeft => (x + CORNER_GRAB_INSET_PT, y + h - CORNER_GRAB_INSET_PT),
        ResizeEdge::BottomRight => (x + w - CORNER_GRAB_INSET_PT, y + h - CORNER_GRAB_INSET_PT),
        _ => (x + w * 0.5, y + h * 0.5),
    }
}

/// Maps a real host click to a guest display point for `edge`, so the
/// synthetic drag starts where the user actually pressed instead of jumping
/// to the edge midpoint. Edges stay 1 pt inside the dragged edge and at least
/// 4 pt away from the perpendicular edges; corners use the fixed 4 pt inset.
pub(super) fn guest_resize_grab_from_click(
    edge: ResizeEdge,
    rect: Rect,
    client_x: f64,
    client_y: f64,
    client_size: (u32, u32),
) -> (f64, f64) {
    if !edge.moves_left() && !edge.moves_right() && !edge.moves_top() && !edge.moves_bottom() {
        return guest_corner_grab(edge, rect);
    }
    let (local_x, local_y) = client_to_guest_local(client_x, client_y, client_size, rect);
    let abs_x = f64::from(rect.x) + local_x;
    let abs_y = f64::from(rect.y) + local_y;
    let left = f64::from(rect.x);
    let top = f64::from(rect.y);
    let right = f64::from(rect.right());
    let bottom = f64::from(rect.bottom());
    let min_x = left + CORNER_GRAB_INSET_PT;
    let max_x = (right - CORNER_GRAB_INSET_PT).max(min_x);
    let min_y = top + CORNER_GRAB_INSET_PT;
    let max_y = (bottom - CORNER_GRAB_INSET_PT).max(min_y);
    match edge {
        ResizeEdge::Left => (left + EDGE_GRAB_INSET_PT, abs_y.clamp(min_y, max_y)),
        ResizeEdge::Right => (right - EDGE_GRAB_INSET_PT, abs_y.clamp(min_y, max_y)),
        ResizeEdge::Top => (abs_x.clamp(min_x, max_x), top + EDGE_GRAB_INSET_PT),
        ResizeEdge::Bottom => (abs_x.clamp(min_x, max_x), bottom - EDGE_GRAB_INSET_PT),
        _ => guest_corner_grab(edge, rect),
    }
}

/// Computes the host logical rectangle for a drag of `edge` by `(dx, dy)`
/// logical pixels from `start`, keeping the anchored edges stable and
/// enforcing [`MIN_HOST_SIZE_PT`] on both axes.
pub(super) fn proposed_host_rect(edge: ResizeEdge, start: Rect, dx: i32, dy: i32) -> Rect {
    let left = start.x;
    let top = start.y;
    let right = start.right().max(left.saturating_add(MIN_HOST_SIZE_PT));
    let bottom = start.bottom().max(top.saturating_add(MIN_HOST_SIZE_PT));
    let mut new_left = left;
    let mut new_top = top;
    let mut new_right = right;
    let mut new_bottom = bottom;
    if edge.moves_left() {
        new_left = left
            .saturating_add(dx)
            .min(right.saturating_sub(MIN_HOST_SIZE_PT));
    }
    if edge.moves_right() {
        new_right = right
            .saturating_add(dx)
            .max(new_left.saturating_add(MIN_HOST_SIZE_PT));
    }
    if edge.moves_top() {
        new_top = top
            .saturating_add(dy)
            .min(bottom.saturating_sub(MIN_HOST_SIZE_PT));
    }
    if edge.moves_bottom() {
        new_bottom = bottom
            .saturating_add(dy)
            .max(new_top.saturating_add(MIN_HOST_SIZE_PT));
    }
    Rect::from_corners(new_left, new_top, new_right, new_bottom)
}

/// Moves the grabbed guest point by the host logical displacement of the
/// edges driven by `edge`, so the guest resize follows the host 1:1 without
/// jumping when the window is clamped at its minimum size.
pub(super) fn guest_pointer_target(
    edge: ResizeEdge,
    grab: (f64, f64),
    start_host: Rect,
    new_host: Rect,
) -> (f64, f64) {
    let dx = if edge.moves_left() {
        new_host.x - start_host.x
    } else if edge.moves_right() {
        new_host.right() - start_host.right()
    } else {
        0
    };
    let dy = if edge.moves_top() {
        new_host.y - start_host.y
    } else if edge.moves_bottom() {
        new_host.bottom() - start_host.bottom()
    } else {
        0
    };
    (grab.0 + f64::from(dx), grab.1 + f64::from(dy))
}

fn guest_pointer_move(surface: SurfaceId, guest_x: f64, guest_y: f64) -> PresentEvent {
    PresentEvent::Input(HostInputEvent::PointerMoveGuest {
        surface,
        x: guest_x,
        y: guest_y,
    })
}

pub(super) fn emit_guest_pointer_move(win: &Window, guest_x: f64, guest_y: f64) {
    win.emit(guest_pointer_move(win.surface, guest_x, guest_y));
}

pub(super) fn emit_pointer_button(win: &Window, down: bool) {
    win.emit(PresentEvent::Input(HostInputEvent::PointerButton {
        surface: win.surface,
        button: PointerButton::Left,
        down,
    }));
}

/// Whether the 1:1 frame stays glued to the right and/or bottom client edge
/// for the edge currently being resized.
pub(super) fn resize_anchor_flags(edge: ResizeEdge) -> (bool, bool) {
    (edge.moves_left(), edge.moves_top())
}

/// Prepares a native Windows modal resize loop (`WM_SYSCOMMAND`/`SC_SIZE`)
/// from the actual click point. The guest pointer press happens on the first
/// `WM_SIZING` proposal so the synthetic guest drag starts with the loop.
pub(super) fn prepare_resize(
    win: &mut Window,
    hwnd: HWND,
    edge: ResizeEdge,
    lparam: LPARAM,
) -> bool {
    if !win.is_app() {
        return false;
    }
    let Some(visible) = win.placement.as_ref().map(|p| p.visible_rect) else {
        return false;
    };
    let Some((client_x, client_y)) = client_point_from_screen(hwnd, lparam) else {
        return false;
    };
    let mut rect = RECT::default();
    // SAFETY: `hwnd` is the live app window and `rect` is a valid RECT output.
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return false;
    }
    let scale = mapping::sanitize_scale(win.host_scale);
    let start_host = Rect::from_corners(
        mapping::physical_to_logical(rect.left, scale),
        mapping::physical_to_logical(rect.top, scale),
        mapping::physical_to_logical(rect.right, scale),
        mapping::physical_to_logical(rect.bottom, scale),
    );
    let grab = guest_resize_grab_from_click(edge, visible, client_x, client_y, win.client_phys);
    win.sizing_edge = Some(edge);
    win.resize_start_host = Some(start_host);
    win.resize_start_cursor = None;
    win.resize_pointer_down = false;
    win.resize_grab_guest = Some(grab);
    win.resize_last_guest = None;
    win.anchor_right = false;
    win.anchor_bottom = false;
    win.pre_zoom_offset = None;
    win.in_move = true;
    true
}

/// Starts the capture-driven resize fallback used when Windows'
/// "Show window contents while dragging" setting is off.
pub(super) fn start_capture_resize(win: &mut Window, hwnd: HWND, press_screen: (i32, i32)) {
    let scale = mapping::sanitize_scale(win.host_scale);
    win.resize_start_cursor = Some((
        mapping::physical_to_logical(press_screen.0, scale),
        mapping::physical_to_logical(press_screen.1, scale),
    ));
    // SAFETY: captures mouse input for this live window while the button is
    // still held down.
    unsafe {
        let _ = SetCapture(hwnd);
    }
}

/// Shared per-proposal work for native and custom resizes: sets the paint
/// anchors, starts the synthetic guest pointer drag lazily, and streams the
/// moved edge/corner to the guest.
fn apply_sizing_target(
    win: &mut Window,
    edge: ResizeEdge,
    grab: (f64, f64),
    start_host: Rect,
    new_host: Rect,
) {
    let (anchor_right, anchor_bottom) = resize_anchor_flags(edge);
    win.anchor_right = anchor_right;
    win.anchor_bottom = anchor_bottom;
    if !win.resize_pointer_down {
        // Drop the rounded region while the native frame is stretched; it is
        // restored on exit so resizing does not rebuild a GDI region per step.
        system::clear_rounded_region(win.hwnd);
        emit_guest_pointer_move(win, grab.0, grab.1);
        emit_pointer_button(win, true);
        win.resize_pointer_down = true;
        win.resize_last_guest = Some(grab);
        win.emit(PresentEvent::ResizeActive {
            surface: win.surface,
            active: true,
        });
    }
    let target = guest_pointer_target(edge, grab, start_host, new_host);
    if win.resize_last_guest != Some(target) {
        emit_guest_pointer_move(win, target.0, target.1);
        win.resize_last_guest = Some(target);
    }
}

/// Streams one `WM_SIZING` proposal to the synthetic guest edge/corner drag.
/// The host window geometry is owned by Windows' native size loop; the frame
/// is drawn 1:1 anchored to the fixed edges while the guest catches up.
pub(super) fn handle_sizing(win: &mut Window, lparam: LPARAM) {
    let Some(edge) = win.sizing_edge else {
        return;
    };
    let (Some(grab), Some(start_host)) = (win.resize_grab_guest, win.resize_start_host) else {
        return;
    };
    if lparam.0 == 0 {
        return;
    }
    // SAFETY: `lparam` points to a valid RECT for the duration of WM_SIZING.
    let proposed = unsafe { *(lparam.0 as *const RECT) };
    let scale = mapping::sanitize_scale(win.host_scale);
    let new_host = Rect::from_corners(
        mapping::physical_to_logical(proposed.left, scale),
        mapping::physical_to_logical(proposed.top, scale),
        mapping::physical_to_logical(proposed.right, scale),
        mapping::physical_to_logical(proposed.bottom, scale),
    );
    apply_sizing_target(win, edge, grab, start_host, new_host);
}

fn cursor_screen_pos() -> Option<(i32, i32)> {
    let mut point = POINT::default();
    // SAFETY: `point` is a valid POINT output; no preconditions.
    if unsafe { GetCursorPos(&mut point) }.is_ok() {
        Some((point.x, point.y))
    } else {
        None
    }
}

/// Follows the cursor while a capture-driven resize is active and moves the
/// host window with it. Returns `true` when the resize owns the interaction.
pub(super) fn update_custom_resize(win: &mut Window, hwnd: HWND) -> bool {
    if win.resize_start_cursor.is_none() {
        return false;
    }
    let Some(edge) = win.sizing_edge else {
        return true;
    };
    let (Some(grab), Some(start_host), Some(start_cursor)) = (
        win.resize_grab_guest,
        win.resize_start_host,
        win.resize_start_cursor,
    ) else {
        return true;
    };
    let Some((cursor_x, cursor_y)) = cursor_screen_pos() else {
        return true;
    };
    let scale = mapping::sanitize_scale(win.host_scale);
    let cursor = (
        mapping::physical_to_logical(cursor_x, scale),
        mapping::physical_to_logical(cursor_y, scale),
    );
    let new_host = proposed_host_rect(
        edge,
        start_host,
        cursor.0.saturating_sub(start_cursor.0),
        cursor.1.saturating_sub(start_cursor.1),
    );
    apply_sizing_target(win, edge, grab, start_host, new_host);
    let content = mapping::logical_rect_to_physical(new_host, scale);
    if content.w <= 0 || content.h <= 0 {
        return true;
    }
    let outer = system::outer_rect_for_content(
        content,
        win.style,
        win.ex_style,
        mapping::dpi_for_scale(scale),
    );
    let mut current = RECT::default();
    // SAFETY: `hwnd` is live and `current` is a valid RECT output.
    if unsafe { GetWindowRect(hwnd, &mut current) }.is_err()
        || current.left != outer.x
        || current.top != outer.y
        || current.right != outer.right()
        || current.bottom != outer.bottom()
    {
        // SAFETY: `hwnd` is live; position/size only, z-order and activation
        // are unchanged.
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                outer.x,
                outer.y,
                outer.w,
                outer.h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }
    true
}

/// Ends a capture-driven resize at the current rectangle.
pub(super) fn finish_custom_resize(win: &mut Window, hwnd: HWND) -> bool {
    if win.resize_start_cursor.is_none() {
        return false;
    }
    finish_resize(win, hwnd);
    // SAFETY: releases this thread's mouse capture if still held.
    let _ = unsafe { ReleaseCapture() };
    true
}

/// Ends a capture-driven resize after capture was already taken away (do not
/// call `ReleaseCapture`, it could release the new owner's capture).
pub(super) fn capture_lost_custom_resize(win: &mut Window, hwnd: HWND) {
    if win.resize_start_cursor.is_some() {
        finish_resize(win, hwnd);
    }
}

fn clear_resize_state(win: &mut Window) -> bool {
    if win.sizing_edge.is_none() {
        return false;
    }
    win.sizing_edge = None;
    win.resize_start_host = None;
    win.resize_start_cursor = None;
    win.resize_grab_guest = None;
    win.resize_last_guest = None;
    win.anchor_right = false;
    win.anchor_bottom = false;
    true
}

/// Ends a native resize loop after `WM_EXITSIZEMOVE`, releasing the synthetic
/// guest button, restoring the rounded region and starting reconciliation.
pub(super) fn finish_resize(win: &mut Window, hwnd: HWND) {
    if !clear_resize_state(win) {
        return;
    }
    if win.resize_pointer_down {
        emit_pointer_button(win, false);
        win.resize_pointer_down = false;
    }
    win.in_move = false;
    win.last_target_phys = None;
    win.resize_guard_until = Some(Instant::now() + Duration::from_millis(RESIZE_GUARD_MS));
    win.emit(PresentEvent::ResizeActive {
        surface: win.surface,
        active: false,
    });
    win.emit(PresentEvent::GeometrySettled {
        surface: win.surface,
    });
    if win.rounded {
        system::apply_rounded_region(hwnd, win.host_scale, win.client_phys.0, win.client_phys.1);
    }
}

/// Releases the synthetic guest pointer when a resizing window is hidden or
/// destroyed without a normal `WM_EXITSIZEMOVE`.
pub(super) fn cancel_resize(win: &mut Window) {
    if !clear_resize_state(win) {
        return;
    }
    if win.resize_pointer_down {
        emit_pointer_button(win, false);
        win.resize_pointer_down = false;
    }
    win.in_move = false;
    win.last_target_phys = None;
    win.emit(PresentEvent::ResizeActive {
        surface: win.surface,
        active: false,
    });
}

/// Whether the post-resize reconciliation guard is still active.
pub(super) fn reconcile_guard_active(win: &Window) -> bool {
    win.resize_guard_until
        .is_some_and(|until| Instant::now() < until)
}

/// Delay before the synthetic Option-click zoom sequence is emitted so a
/// focus activation raised by the same host click reaches the guest first.
pub(super) const ZOOM_ACTIVATION_DELAY_MS: u32 = 160;
/// Window timer identifier for the deferred zoom click.
const ZOOM_TIMER_ID: usize = 1;

/// Option-click sequence (`AltLeft` down, left click at the zoom button
/// center, `AltLeft` up) for `surface`.
///
/// `lights` carries guest window-local button centers relative to `visible`;
/// the move event uses absolute guest display points so it does not depend on
/// potentially stale host/client geometry.
pub(super) fn zoom_option_click_events(
    surface: SurfaceId,
    visible: Rect,
    lights: TrafficLights,
) -> Vec<PresentEvent> {
    if visible.w <= 0 || visible.h <= 0 {
        return Vec::new();
    }
    let x = f64::from(visible.x) + lights.zoom.0;
    let y = f64::from(visible.y) + lights.zoom.1;
    let key = |down| {
        PresentEvent::Input(HostInputEvent::Key {
            surface,
            key: reims_stream::input::HostKey::AltLeft,
            down,
            repeat: false,
            text: None,
        })
    };
    vec![
        key(true),
        PresentEvent::Input(HostInputEvent::PointerMoveGuest { surface, x, y }),
        PresentEvent::Input(HostInputEvent::PointerButton {
            surface,
            button: PointerButton::Left,
            down: true,
        }),
        PresentEvent::Input(HostInputEvent::PointerButton {
            surface,
            button: PointerButton::Left,
            down: false,
        }),
        key(false),
    ]
}

/// Emits the Option-click zoom sequence for the zoom button without creating
/// a guest fullscreen Space.
pub(super) fn emit_zoom_option_click(win: &Window, surface: SurfaceId) -> usize {
    let Some(placement) = win.placement.as_ref() else {
        return 0;
    };
    let events =
        zoom_option_click_events(surface, placement.visible_rect, placement.traffic_lights);
    for event in &events {
        win.emit(event.clone());
    }
    events.len()
}

/// Schedules the synthetic zoom click after [`ZOOM_ACTIVATION_DELAY_MS`] so a
/// focus activation triggered by clicking an inactive host window is
/// processed before the click. Falls back to emitting immediately if the
/// window timer cannot be armed.
pub(super) fn schedule_zoom_option_click(win: &mut Window, hwnd: HWND) -> bool {
    if win.zoom_timer_pending {
        // SAFETY: `hwnd` is live; cancelling an armed timer for this window is
        // always allowed.
        let _ = unsafe { KillTimer(Some(hwnd), ZOOM_TIMER_ID) };
    }
    // SAFETY: `hwnd` is live and no timer callback is used; the timer is
    // delivered as WM_TIMER to the surface window procedure.
    let timer = unsafe { SetTimer(Some(hwnd), ZOOM_TIMER_ID, ZOOM_ACTIVATION_DELAY_MS, None) };
    if timer != 0 {
        win.zoom_timer_pending = true;
        return true;
    }
    win.zoom_timer_pending = false;
    let _ = emit_zoom_option_click(win, win.surface);
    false
}

/// Handles `WM_TIMER`; returns `Some(emitted)` when the deferred zoom click
/// fired and the message was consumed.
pub(super) fn handle_zoom_timer(win: &mut Window, hwnd: HWND, timer_id: usize) -> Option<usize> {
    if timer_id != ZOOM_TIMER_ID || !win.zoom_timer_pending {
        return None;
    }
    // SAFETY: `hwnd` is live; the timer id belongs to this window.
    let _ = unsafe { KillTimer(Some(hwnd), ZOOM_TIMER_ID) };
    win.zoom_timer_pending = false;
    Some(emit_zoom_option_click(win, win.surface))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reims_stream::input::HostKey;
    use reims_stream::types::app_surface_id;
    use windows::Win32::UI::WindowsAndMessaging::{
        HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT,
    };

    #[test]
    fn resize_band_and_corner_zone_cover_edges_without_swallowing_traffic_lights() {
        assert_eq!(
            edge_resize_hit(1.0, 1.0, 400, 300, 1.0),
            Some(ResizeEdge::TopLeft)
        );
        assert_eq!(
            edge_resize_hit(399.0, 1.0, 400, 300, 1.0),
            Some(ResizeEdge::TopRight)
        );
        assert_eq!(
            edge_resize_hit(1.0, 299.0, 400, 300, 1.0),
            Some(ResizeEdge::BottomLeft)
        );
        assert_eq!(
            edge_resize_hit(399.0, 299.0, 400, 300, 1.0),
            Some(ResizeEdge::BottomRight)
        );
        assert_eq!(
            edge_resize_hit(200.0, 2.0, 400, 300, 1.0),
            Some(ResizeEdge::Top)
        );
        assert_eq!(
            edge_resize_hit(200.0, 298.0, 400, 300, 1.0),
            Some(ResizeEdge::Bottom)
        );
        assert_eq!(
            edge_resize_hit(2.0, 150.0, 400, 300, 1.0),
            Some(ResizeEdge::Left)
        );
        assert_eq!(
            edge_resize_hit(398.0, 150.0, 400, 300, 1.0),
            Some(ResizeEdge::Right)
        );
        // Traffic lights: close (16, 14), minimize (35, 14), zoom (55, 14).
        assert_eq!(edge_resize_hit(16.0, 14.0, 400, 300, 1.0), None);
        assert_eq!(edge_resize_hit(35.0, 14.0, 400, 300, 1.0), None);
        assert_eq!(edge_resize_hit(55.0, 14.0, 400, 300, 1.0), None);
        assert_eq!(
            edge_resize_hit(16.0, 0.5, 400, 300, 1.0),
            Some(ResizeEdge::TopLeft)
        );
        // Scaled bands stay proportional.
        let band_hit = edge_resize_hit(7.0, 150.0, 800, 600, 2.0);
        assert_eq!(band_hit, Some(ResizeEdge::Left));
        assert_eq!(edge_resize_hit(20.0, 150.0, 800, 600, 2.0), None);
    }

    #[test]
    fn edge_resize_hit_is_symmetrical_across_all_four_edges() {
        for scale in [1.0_f32, 1.5, 2.0] {
            let (width, height) = (400_u32, 300_u32);
            let band = (EDGE_BAND_SCALE * f64::from(scale)).max(EDGE_BAND_MIN_PX);
            for distance in [0.0, 0.5, band * 0.5, band, band + 0.5, band + 2.0] {
                let mid_x = f64::from(width) * 0.5;
                let mid_y = f64::from(height) * 0.5;
                let left = edge_resize_hit(distance, mid_y, width, height, scale);
                let right =
                    edge_resize_hit(f64::from(width) - distance, mid_y, width, height, scale);
                let top = edge_resize_hit(mid_x, distance, width, height, scale);
                let bottom =
                    edge_resize_hit(mid_x, f64::from(height) - distance, width, height, scale);
                assert_eq!(
                    left.is_some(),
                    right.is_some(),
                    "left/right symmetry at distance {distance}"
                );
                assert_eq!(
                    top.is_some(),
                    bottom.is_some(),
                    "top/bottom symmetry at distance {distance}"
                );
                assert_eq!(
                    left.map(|edge| edge.moves_left()),
                    right.map(|edge| edge.moves_right()),
                    "opposite horizontal edges at distance {distance}"
                );
                assert_eq!(
                    top.map(|edge| edge.moves_top()),
                    bottom.map(|edge| edge.moves_bottom()),
                    "opposite vertical edges at distance {distance}"
                );
                assert_eq!(
                    left.is_some(),
                    top.is_some(),
                    "horizontal/vertical band widths at distance {distance}"
                );
                if distance <= band {
                    assert_eq!(left, Some(ResizeEdge::Left));
                    assert_eq!(right, Some(ResizeEdge::Right));
                    assert_eq!(top, Some(ResizeEdge::Top));
                    assert_eq!(bottom, Some(ResizeEdge::Bottom));
                }
            }
        }
    }

    #[test]
    fn resize_hits_map_to_codes_cursors_and_edge_kinds() {
        let cases = [
            (ResizeEdge::Left, HTLEFT, ResizeCursorKind::We),
            (ResizeEdge::Right, HTRIGHT, ResizeCursorKind::We),
            (ResizeEdge::Top, HTTOP, ResizeCursorKind::Ns),
            (ResizeEdge::Bottom, HTBOTTOM, ResizeCursorKind::Ns),
            (ResizeEdge::TopLeft, HTTOPLEFT, ResizeCursorKind::Nwse),
            (
                ResizeEdge::BottomRight,
                HTBOTTOMRIGHT,
                ResizeCursorKind::Nwse,
            ),
            (ResizeEdge::TopRight, HTTOPRIGHT, ResizeCursorKind::Nesw),
            (ResizeEdge::BottomLeft, HTBOTTOMLEFT, ResizeCursorKind::Nesw),
        ];
        for (edge, code, cursor) in cases {
            assert_eq!(hit_code(edge), code);
            assert_eq!(edge_from_hit(code), Some(edge));
            assert_eq!(resize_cursor_for_hit(code), Some(cursor));
            assert_eq!(resize_cursor_for_edge(edge), cursor);
        }
        assert_eq!(resize_cursor_for_hit(HTLEFT), Some(ResizeCursorKind::We));
        assert_eq!(edge_from_hit(0), None);
        assert_eq!(resize_cursor_for_hit(1), None);
    }

    #[test]
    fn native_resize_anchors_follow_dragged_edges() {
        assert_eq!(resize_anchor_flags(ResizeEdge::Left), (true, false));
        assert_eq!(resize_anchor_flags(ResizeEdge::Top), (false, true));
        assert_eq!(resize_anchor_flags(ResizeEdge::TopLeft), (true, true));
        assert_eq!(resize_anchor_flags(ResizeEdge::BottomRight), (false, false));
        assert_eq!(resize_anchor_flags(ResizeEdge::TopRight), (false, true));
        assert_eq!(resize_anchor_flags(ResizeEdge::BottomLeft), (true, false));
    }

    #[test]
    fn corner_grab_points_inset_rounded_corners() {
        let rect = Rect::new(100, 80, 400, 300);
        assert_eq!(guest_corner_grab(ResizeEdge::TopLeft, rect), (104.0, 84.0));
        assert_eq!(guest_corner_grab(ResizeEdge::TopRight, rect), (496.0, 84.0));
        assert_eq!(
            guest_corner_grab(ResizeEdge::BottomLeft, rect),
            (104.0, 376.0)
        );
        assert_eq!(
            guest_corner_grab(ResizeEdge::BottomRight, rect),
            (496.0, 376.0)
        );
    }

    #[test]
    fn edge_grab_uses_the_clicked_point_and_avoids_midpoints_and_corners() {
        let rect = Rect::new(100, 80, 400, 300);
        let client = (800, 600);
        // Bottom edge pressed far from center (client x = 720 -> guest x = 460).
        let bottom = guest_resize_grab_from_click(ResizeEdge::Bottom, rect, 720.0, 598.0, client);
        assert_eq!(bottom.1, 379.0);
        assert!((bottom.0 - 460.0).abs() < 1e-9);
        assert_ne!(bottom.0, 300.0, "must not jump to the edge midpoint");
        // Top edge pressed near the left corner; symmetric clamping.
        let top = guest_resize_grab_from_click(ResizeEdge::Top, rect, 0.0, 2.0, client);
        assert_eq!(top.1, 81.0);
        assert_eq!(top.0, 104.0, "clamped 4 pt away from the left corner");
        // Left/right edges keep the clicked y, clamped away from corners.
        let left = guest_resize_grab_from_click(ResizeEdge::Left, rect, 1.0, 590.0, client);
        assert_eq!(left.0, 101.0);
        assert_eq!(left.1, 375.0);
        let right = guest_resize_grab_from_click(ResizeEdge::Right, rect, 799.0, 4.0, client);
        assert_eq!(right.0, 499.0);
        assert_eq!(right.1, 84.0);
        // Corners use the fixed 4 pt inset regardless of click position.
        assert_eq!(
            guest_resize_grab_from_click(ResizeEdge::TopLeft, rect, 0.0, 0.0, client),
            (104.0, 84.0)
        );
        assert_eq!(
            guest_resize_grab_from_click(ResizeEdge::BottomRight, rect, 800.0, 600.0, client),
            (496.0, 376.0)
        );
    }

    #[test]
    fn proposed_host_rect_follows_each_edge_and_clamps_minimum_size() {
        let start = Rect::new(150, 130, 400, 300);
        assert_eq!(
            proposed_host_rect(ResizeEdge::Right, start, 40, 0),
            Rect::new(150, 130, 440, 300)
        );
        assert_eq!(
            proposed_host_rect(ResizeEdge::Left, start, -30, 0),
            Rect::new(120, 130, 430, 300)
        );
        assert_eq!(
            proposed_host_rect(ResizeEdge::Top, start, 0, -25),
            Rect::new(150, 105, 400, 325)
        );
        assert_eq!(
            proposed_host_rect(ResizeEdge::Bottom, start, 0, 50),
            Rect::new(150, 130, 400, 350)
        );
        assert_eq!(
            proposed_host_rect(ResizeEdge::TopLeft, start, -20, -10),
            Rect::new(130, 120, 420, 310)
        );
        assert_eq!(
            proposed_host_rect(ResizeEdge::BottomRight, start, 20, 10),
            Rect::new(150, 130, 420, 310)
        );
        // Anchored edges stay stable when the dragged edge hits the minimum.
        assert_eq!(
            proposed_host_rect(ResizeEdge::Right, start, -1000, 0),
            Rect::new(150, 130, MIN_HOST_SIZE_PT, 300)
        );
        assert_eq!(
            proposed_host_rect(ResizeEdge::Left, start, 1000, 0),
            Rect::new(start.right() - MIN_HOST_SIZE_PT, 130, MIN_HOST_SIZE_PT, 300)
        );
        assert_eq!(
            proposed_host_rect(ResizeEdge::Top, start, 0, 1000),
            Rect::new(
                150,
                start.bottom() - MIN_HOST_SIZE_PT,
                400,
                MIN_HOST_SIZE_PT
            )
        );
        assert_eq!(
            proposed_host_rect(ResizeEdge::Bottom, start, 0, -1000),
            Rect::new(150, 130, 400, MIN_HOST_SIZE_PT)
        );
        assert_eq!(
            proposed_host_rect(ResizeEdge::BottomRight, start, -1000, -1000),
            Rect::new(150, 130, MIN_HOST_SIZE_PT, MIN_HOST_SIZE_PT)
        );
    }

    #[test]
    fn guest_pointer_target_moves_only_along_dragged_edges() {
        let start = Rect::new(150, 130, 400, 300);
        let grab = (420.0, 350.0);
        assert_eq!(
            guest_pointer_target(
                ResizeEdge::Bottom,
                grab,
                start,
                Rect::new(150, 130, 400, 350)
            ),
            (420.0, 400.0)
        );
        assert_eq!(
            guest_pointer_target(ResizeEdge::Top, grab, start, Rect::new(150, 110, 400, 320)),
            (420.0, 330.0)
        );
        assert_eq!(
            guest_pointer_target(
                ResizeEdge::Right,
                grab,
                start,
                Rect::new(150, 130, 420, 300)
            ),
            (440.0, 350.0)
        );
        assert_eq!(
            guest_pointer_target(
                ResizeEdge::TopLeft,
                grab,
                start,
                Rect::new(130, 100, 420, 330)
            ),
            (400.0, 320.0)
        );
        // Minimum-size clamp keeps the pointer target at the clamped edge.
        let clamped = proposed_host_rect(ResizeEdge::Bottom, start, 0, -1000);
        assert_eq!(
            guest_pointer_target(ResizeEdge::Bottom, grab, start, clamped),
            (420.0, 114.0)
        );
    }

    #[test]
    fn resize_drags_emit_guest_display_absolute_moves() {
        let surface = app_surface_id(42);
        let event = guest_pointer_move(surface, 300.0, 230.0);
        match event {
            PresentEvent::Input(HostInputEvent::PointerMoveGuest { surface: s, x, y }) => {
                assert_eq!(s, surface);
                assert!((x - 300.0).abs() < 1e-9);
                assert!((y - 230.0).abs() < 1e-9);
            }
            other => panic!("expected guest-absolute pointer move, got {other:?}"),
        }
    }

    #[test]
    fn zoom_option_click_sequence_presses_and_releases_alt_around_the_click() {
        let surface = app_surface_id(42);
        let visible = Rect::new(100, 80, 400, 300);
        let lights = TrafficLights::STANDARD;
        let events = zoom_option_click_events(surface, visible, lights);
        assert_eq!(events.len(), 5);
        assert_eq!(
            events[0],
            PresentEvent::Input(HostInputEvent::Key {
                surface,
                key: HostKey::AltLeft,
                down: true,
                repeat: false,
                text: None,
            })
        );
        match &events[1] {
            PresentEvent::Input(HostInputEvent::PointerMoveGuest { surface: s, x, y }) => {
                assert_eq!(*s, surface);
                assert!((*x - (f64::from(visible.x) + lights.zoom.0)).abs() < 1e-9);
                assert!((*y - (f64::from(visible.y) + lights.zoom.1)).abs() < 1e-9);
            }
            other => panic!("expected guest-absolute pointer move, got {other:?}"),
        }
        assert_eq!(
            events[2],
            PresentEvent::Input(HostInputEvent::PointerButton {
                surface,
                button: PointerButton::Left,
                down: true,
            })
        );
        assert_eq!(
            events[3],
            PresentEvent::Input(HostInputEvent::PointerButton {
                surface,
                button: PointerButton::Left,
                down: false,
            })
        );
        assert_eq!(
            events[4],
            PresentEvent::Input(HostInputEvent::Key {
                surface,
                key: HostKey::AltLeft,
                down: false,
                repeat: false,
                text: None,
            })
        );
        assert!(zoom_option_click_events(surface, Rect::EMPTY, lights).is_empty());
    }

    #[test]
    fn zoom_option_click_targets_the_detected_zoom_center() {
        let surface = app_surface_id(42);
        let visible = Rect::new(50, 30, 800, 600);
        let lights = TrafficLights {
            close: (25.5, 25.5),
            minimize: (48.5, 25.5),
            zoom: (71.5, 25.5),
        };
        let events = zoom_option_click_events(surface, visible, lights);
        match &events[1] {
            PresentEvent::Input(HostInputEvent::PointerMoveGuest { surface: s, x, y }) => {
                assert_eq!(*s, surface);
                assert!((*x - 121.5).abs() < 1e-9);
                assert!((*y - 55.5).abs() < 1e-9);
            }
            other => panic!("expected guest-absolute pointer move, got {other:?}"),
        }
    }
}
