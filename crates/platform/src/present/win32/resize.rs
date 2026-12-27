//! App-window edge resize geometry, synthetic guest pointer drag and paint
//! helpers.
//!
//! Limitations: the synthetic edge drag relies on the guest pointer landing
//! inside the guest window's resize band (clipped/offscreen windows can
//! miss), guest minimum/maximum sizes can reject the host rectangle (the
//! engine reconciliation then snaps the host window back to guest bounds),
//! and Windows snap/maximize shortcuts are not forwarded to the guest.
#![expect(
    unsafe_code,
    reason = "GDI blits and system-cursor loading used during app window resizing are Win32 APIs; every block carries a SAFETY comment"
)]

use std::time::{Duration, Instant};

use reims_stream::input::PointerButton;
use reims_stream::layout::TrafficLights;
use reims_stream::types::{Rect, SurfaceId};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{BLACKNESS, BitBlt, HDC, PatBlt, SRCCOPY};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, HCURSOR, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTRIGHT, HTTOP,
    HTTOPLEFT, HTTOPRIGHT, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, KillTimer,
    LoadCursorW, SC_SIZE, SWP_NOACTIVATE, SWP_NOZORDER, SetTimer, SetWindowPos,
};

use super::super::mapping;
use super::super::{HostInputEvent, PresentEvent};
use super::window::{Dib, Window};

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

/// `WM_SYSCOMMAND` `SC_SIZE` argument for `edge` (`SC_SIZE + 1..=8`).
pub(super) fn sc_size_command(edge: ResizeEdge) -> usize {
    let offset = match edge {
        ResizeEdge::Left => 1,
        ResizeEdge::Right => 2,
        ResizeEdge::Top => 3,
        ResizeEdge::TopLeft => 4,
        ResizeEdge::TopRight => 5,
        ResizeEdge::Bottom => 6,
        ResizeEdge::BottomLeft => 7,
        ResizeEdge::BottomRight => 8,
    };
    (SC_SIZE as usize).saturating_add(offset)
}

/// Cursor shape for a resize hit-test code.
pub(super) fn resize_cursor_for_hit(hit: u32) -> Option<ResizeCursorKind> {
    match hit {
        HTLEFT | HTRIGHT => Some(ResizeCursorKind::We),
        HTTOP | HTBOTTOM => Some(ResizeCursorKind::Ns),
        HTTOPLEFT | HTBOTTOMRIGHT => Some(ResizeCursorKind::Nwse),
        HTTOPRIGHT | HTBOTTOMLEFT => Some(ResizeCursorKind::Nesw),
        _ => None,
    }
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

/// Guest window-local point used to grab `edge` of a guest window described
/// by `rect` (guest display points): one point inside an edge or four points
/// inside each edge at a rounded corner (close enough to the corner to
/// register as a diagonal resize without landing outside the rounded shape).
pub(super) fn guest_resize_grab(edge: ResizeEdge, rect: Rect) -> (f64, f64) {
    let x = f64::from(rect.x);
    let y = f64::from(rect.y);
    let w = f64::from(rect.w.max(1));
    let h = f64::from(rect.h.max(1));
    match edge {
        ResizeEdge::Left => (x + EDGE_GRAB_INSET_PT, y + h * 0.5),
        ResizeEdge::Right => (x + w - EDGE_GRAB_INSET_PT, y + h * 0.5),
        ResizeEdge::Top => (x + w * 0.5, y + EDGE_GRAB_INSET_PT),
        ResizeEdge::Bottom => (x + w * 0.5, y + h - EDGE_GRAB_INSET_PT),
        ResizeEdge::TopLeft => (x + CORNER_GRAB_INSET_PT, y + CORNER_GRAB_INSET_PT),
        ResizeEdge::TopRight => (x + w - CORNER_GRAB_INSET_PT, y + CORNER_GRAB_INSET_PT),
        ResizeEdge::BottomLeft => (x + CORNER_GRAB_INSET_PT, y + h - CORNER_GRAB_INSET_PT),
        ResizeEdge::BottomRight => (x + w - CORNER_GRAB_INSET_PT, y + h - CORNER_GRAB_INSET_PT),
    }
}

/// Projects a new host logical rectangle (offset preserved) onto the guest
/// window rectangle in guest points, starting from the guest/host rectangles
/// captured when the resize began.
pub(super) fn guest_resize_rect(start_guest: Rect, start_host: Rect, new_host: Rect) -> Rect {
    let left = start_guest
        .x
        .saturating_add(new_host.x.saturating_sub(start_host.x));
    let top = start_guest
        .y
        .saturating_add(new_host.y.saturating_sub(start_host.y));
    let right = start_guest
        .right()
        .saturating_add(new_host.right().saturating_sub(start_host.right()));
    let bottom = start_guest
        .bottom()
        .saturating_add(new_host.bottom().saturating_sub(start_host.bottom()));
    Rect::new(
        left,
        top,
        (right.saturating_sub(left)).max(1),
        (bottom.saturating_sub(top)).max(1),
    )
}

/// Destination/source crop for painting a stale DIB 1:1 into a resized client,
/// anchored to the right and/or bottom edges. Returns
/// `(dst_x, dst_y, src_x, src_y, width, height)`.
pub(super) fn anchored_blit_geometry(
    dib_w: u32,
    dib_h: u32,
    client_w: u32,
    client_h: u32,
    anchor_right: bool,
    anchor_bottom: bool,
) -> Option<(i32, i32, i32, i32, i32, i32)> {
    if dib_w == 0 || dib_h == 0 || client_w == 0 || client_h == 0 {
        return None;
    }
    let raw_dx = if anchor_right {
        i64::from(client_w) - i64::from(dib_w)
    } else {
        0
    };
    let raw_dy = if anchor_bottom {
        i64::from(client_h) - i64::from(dib_h)
    } else {
        0
    };
    let dst_x = raw_dx.max(0);
    let dst_y = raw_dy.max(0);
    let src_x = (-raw_dx).max(0);
    let src_y = (-raw_dy).max(0);
    let width = (i64::from(client_w) - dst_x).min(i64::from(dib_w) - src_x);
    let height = (i64::from(client_h) - dst_y).min(i64::from(dib_h) - src_y);
    if width <= 0 || height <= 0 {
        return None;
    }
    Some((
        i32::try_from(dst_x).ok()?,
        i32::try_from(dst_y).ok()?,
        i32::try_from(src_x).ok()?,
        i32::try_from(src_y).ok()?,
        i32::try_from(width).ok()?,
        i32::try_from(height).ok()?,
    ))
}

fn guest_pointer_move(surface: SurfaceId, guest_x: f64, guest_y: f64) -> PresentEvent {
    PresentEvent::Input(HostInputEvent::PointerMoveGuest {
        surface,
        x: guest_x,
        y: guest_y,
    })
}

fn emit_pointer_move(win: &Window, guest_x: f64, guest_y: f64) {
    win.emit(guest_pointer_move(win.surface, guest_x, guest_y));
}

fn emit_pointer_button(win: &Window, down: bool) {
    win.emit(PresentEvent::Input(HostInputEvent::PointerButton {
        surface: win.surface,
        button: PointerButton::Left,
        down,
    }));
}

/// Captures the starting geometry for an app-window edge resize.
pub(super) fn begin_resize(win: &mut Window, hwnd: HWND, edge: ResizeEdge) -> bool {
    if !win.is_app() {
        return false;
    }
    let Some(visible) = win.placement.as_ref().map(|p| p.visible_rect) else {
        return false;
    };
    let mut rect = RECT::default();
    // SAFETY: `hwnd` is the live app window of this surface and `rect` is a
    // valid RECT output.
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
    win.sizing_edge = Some(edge);
    win.app_resize_transition = true;
    win.resize_pointer_down = false;
    win.resize_last_guest = None;
    win.resize_start_guest = Some(visible);
    win.resize_start_host = Some(start_host);
    win.paint_anchor_right = matches!(
        edge,
        ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft
    );
    win.paint_anchor_bottom = matches!(
        edge,
        ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight
    );
    true
}

/// Handles one `WM_SIZING` step: on the first step presses the guest pointer
/// at the grabbed edge, then moves it to the edge point of the proposed
/// window rectangle.
pub(super) fn handle_sizing(win: &mut Window, lparam: LPARAM) {
    let Some(edge) = win.sizing_edge else {
        return;
    };
    if lparam.0 == 0 {
        return;
    }
    // SAFETY: WM_SIZING passes a valid RECT pointer in lParam; the window
    // procedure copies it immediately.
    let proposed = unsafe { *(lparam.0 as *const RECT) };
    let scale = mapping::sanitize_scale(win.host_scale);
    let new_host = Rect::from_corners(
        mapping::physical_to_logical(proposed.left, scale),
        mapping::physical_to_logical(proposed.top, scale),
        mapping::physical_to_logical(proposed.right, scale),
        mapping::physical_to_logical(proposed.bottom, scale),
    );
    let (Some(start_guest), Some(start_host)) = (win.resize_start_guest, win.resize_start_host)
    else {
        return;
    };
    if !win.resize_pointer_down {
        let (grab_x, grab_y) = guest_resize_grab(edge, start_guest);
        emit_pointer_move(win, grab_x, grab_y);
        emit_pointer_button(win, true);
        win.resize_pointer_down = true;
        win.resize_last_guest = Some((grab_x, grab_y));
    }
    let target = guest_resize_rect(start_guest, start_host, new_host);
    let (guest_x, guest_y) = guest_resize_grab(edge, target);
    if win.resize_last_guest != Some((guest_x, guest_y)) {
        emit_pointer_move(win, guest_x, guest_y);
        win.resize_last_guest = Some((guest_x, guest_y));
    }
    // Borderless popups have no sizing frame, so the default sizing loop
    // proposes rectangles without moving the window. Apply the proposed
    // rectangle ourselves while suppressing user-geometry events; the guest
    // follows through the synthetic pointer drag above.
    let previous_suppress = win.suppress_user_events;
    win.suppress_user_events = true;
    // SAFETY: `win.hwnd` is the live window currently in its size loop; the
    // rectangle comes from the WM_SIZING proposal and no z-order/activation
    // change is requested.
    let _ = unsafe {
        SetWindowPos(
            win.hwnd,
            None,
            proposed.left,
            proposed.top,
            proposed.right.saturating_sub(proposed.left),
            proposed.bottom.saturating_sub(proposed.top),
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    win.suppress_user_events = previous_suppress;
}

/// Releases the synthetic guest pointer when a host resize loop ends and
/// starts the reconciliation grace window.
pub(super) fn finish_resize(win: &mut Window) {
    if win.sizing_edge.is_none() {
        return;
    }
    if win.resize_pointer_down {
        emit_pointer_button(win, false);
        win.resize_pointer_down = false;
    }
    win.sizing_edge = None;
    win.resize_last_guest = None;
    win.resize_start_guest = None;
    win.resize_start_host = None;
    win.last_target_phys = None;
    win.resize_guard_until = Some(Instant::now() + Duration::from_millis(RESIZE_GUARD_MS));
    win.emit(PresentEvent::GeometrySettled {
        surface: win.surface,
    });
}

/// Drops an edge-resize state that never entered a Windows size loop.
pub(super) fn cancel_resize(win: &mut Window) {
    if win.sizing_edge.is_none() {
        return;
    }
    if win.resize_pointer_down {
        emit_pointer_button(win, false);
        win.resize_pointer_down = false;
    }
    win.sizing_edge = None;
    win.resize_last_guest = None;
    win.resize_start_guest = None;
    win.resize_start_host = None;
    win.app_resize_transition = false;
    win.paint_anchor_right = false;
    win.paint_anchor_bottom = false;
}

/// Whether the post-resize reconciliation guard is still active.
pub(super) fn reconcile_guard_active(win: &Window) -> bool {
    win.resize_guard_until
        .is_some_and(|until| Instant::now() < until)
}

/// Paints the old DIB 1:1 anchored inside a resized client area, leaving any
/// newly exposed area black without stretching the stale frame.
pub(super) fn paint_anchored(
    hdc: HDC,
    dib: &Dib,
    client_w: u32,
    client_h: u32,
    anchor_right: bool,
    anchor_bottom: bool,
) {
    let (Ok(width), Ok(height)) = (i32::try_from(client_w), i32::try_from(client_h)) else {
        return;
    };
    // SAFETY: `hdc` is the paint DC for the live window; BLACKNESS needs no
    // GDI object and the rectangle is the client area.
    let _ = unsafe { PatBlt(hdc, 0, 0, width, height, BLACKNESS) };
    let Some((dst_x, dst_y, src_x, src_y, copy_w, copy_h)) = anchored_blit_geometry(
        dib.width(),
        dib.height(),
        client_w,
        client_h,
        anchor_right,
        anchor_bottom,
    ) else {
        return;
    };
    // SAFETY: `hdc` is the paint DC and `dib.hdc()` is the memory DC holding
    // a DIB of `dib.width() x dib.height()`; the crop lies inside it.
    let _ = unsafe {
        BitBlt(
            hdc,
            dst_x,
            dst_y,
            copy_w,
            copy_h,
            Some(dib.hdc()),
            src_x,
            src_y,
            SRCCOPY,
        )
    };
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
        SC_SIZE,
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
    fn resize_hits_map_to_codes_cursors_and_sc_size_commands() {
        let cases = [
            (ResizeEdge::Left, HTLEFT, ResizeCursorKind::We, 1),
            (ResizeEdge::Right, HTRIGHT, ResizeCursorKind::We, 2),
            (ResizeEdge::Top, HTTOP, ResizeCursorKind::Ns, 3),
            (ResizeEdge::Bottom, HTBOTTOM, ResizeCursorKind::Ns, 6),
            (ResizeEdge::TopLeft, HTTOPLEFT, ResizeCursorKind::Nwse, 4),
            (
                ResizeEdge::BottomRight,
                HTBOTTOMRIGHT,
                ResizeCursorKind::Nwse,
                8,
            ),
            (ResizeEdge::TopRight, HTTOPRIGHT, ResizeCursorKind::Nesw, 5),
            (
                ResizeEdge::BottomLeft,
                HTBOTTOMLEFT,
                ResizeCursorKind::Nesw,
                7,
            ),
        ];
        for (edge, code, cursor, offset) in cases {
            assert_eq!(hit_code(edge), code);
            assert_eq!(edge_from_hit(code), Some(edge));
            assert_eq!(resize_cursor_for_hit(code), Some(cursor));
            assert_eq!(sc_size_command(edge), SC_SIZE as usize + offset);
        }
        assert_eq!(resize_cursor_for_hit(HTLEFT), Some(ResizeCursorKind::We));
        assert_eq!(edge_from_hit(0), None);
        assert_eq!(resize_cursor_for_hit(1), None);
    }

    #[test]
    fn resize_grab_points_inset_edges_and_rounded_corners() {
        let rect = Rect::new(100, 80, 400, 300);
        assert_eq!(guest_resize_grab(ResizeEdge::Left, rect), (101.0, 230.0));
        assert_eq!(guest_resize_grab(ResizeEdge::Right, rect), (499.0, 230.0));
        assert_eq!(guest_resize_grab(ResizeEdge::Top, rect), (300.0, 81.0));
        assert_eq!(guest_resize_grab(ResizeEdge::Bottom, rect), (300.0, 379.0));
        assert_eq!(guest_resize_grab(ResizeEdge::TopLeft, rect), (104.0, 84.0));
        assert_eq!(guest_resize_grab(ResizeEdge::TopRight, rect), (496.0, 84.0));
        assert_eq!(
            guest_resize_grab(ResizeEdge::BottomLeft, rect),
            (104.0, 376.0)
        );
        assert_eq!(
            guest_resize_grab(ResizeEdge::BottomRight, rect),
            (496.0, 376.0)
        );
    }

    #[test]
    fn resize_rect_follows_new_host_edges_with_constant_offset() {
        let start_guest = Rect::new(100, 80, 400, 300);
        let start_host = Rect::new(150, 130, 400, 300);
        // Drag right edge 40 px right.
        let right = guest_resize_rect(start_guest, start_host, Rect::new(150, 130, 440, 300));
        assert_eq!(right, Rect::new(100, 80, 440, 300));
        // Drag left edge 30 px left: left moves, right stays fixed.
        let left = guest_resize_rect(start_guest, start_host, Rect::new(120, 130, 430, 300));
        assert_eq!(left, Rect::new(70, 80, 430, 300));
        // Drag top-left corner up and left.
        let corner = guest_resize_rect(start_guest, start_host, Rect::new(130, 110, 420, 320));
        assert_eq!(corner, Rect::new(80, 60, 420, 320));
        // Guest can shrink to a different minimum than the host.
        let shrunk = guest_resize_rect(start_guest, start_host, Rect::new(200, 200, 200, 150));
        assert_eq!(shrunk, Rect::new(150, 150, 200, 150));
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
    fn anchored_paint_geometry_keeps_content_at_the_grab_edge() {
        // Top-left anchor: old frame at (0, 0), new area stays black.
        assert_eq!(
            anchored_blit_geometry(400, 300, 500, 350, false, false),
            Some((0, 0, 0, 0, 400, 300))
        );
        // Left edge dragged: anchor right/bottom, old frame stays at the far edge.
        assert_eq!(
            anchored_blit_geometry(400, 300, 500, 350, true, true),
            Some((100, 50, 0, 0, 400, 300))
        );
        // Shrinking with right anchor crops the old frame from the right.
        assert_eq!(
            anchored_blit_geometry(400, 300, 300, 200, true, false),
            Some((0, 0, 100, 0, 300, 200))
        );
        // Top-only anchor keeps the bottom edge anchored horizontally? No: y anchored bottom.
        assert_eq!(
            anchored_blit_geometry(400, 300, 500, 300, false, true),
            Some((0, 0, 0, 0, 400, 300))
        );
        assert_eq!(
            anchored_blit_geometry(400, 300, 400, 350, false, true),
            Some((0, 50, 0, 0, 400, 300))
        );
        assert_eq!(anchored_blit_geometry(0, 300, 100, 100, false, false), None);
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
