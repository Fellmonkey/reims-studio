//! Custom capture-driven host window move with a synchronized synthetic
//! guest title-bar drag.
//!
//! Moving a window host-side only leaves the guest window in place, so the
//! guest compositor never repaints the windows uncovered underneath and the
//! host shows stale or duplicated strips while dragging. This module moves the
//! host window with mouse capture (keeping the message pump live) and drives
//! the matching guest window move with a synthetic pointer drag on a caption
//! point that is known to be topmost in the guest.
//!
//! The per-window host offset is re-anchored to the dropped position while the
//! guest window catches up (or when the guest clamps or the surface is not
//! draggable), so placement updates never snap the host window back.
#![expect(
    unsafe_code,
    reason = "Win32 capture, cursor and window positioning used during app window moves are Win32 APIs; every block carries a SAFETY comment"
)]

use std::time::{Duration, Instant};

use reims_stream::layout::{SurfacePlacement, WindowRole};
use reims_stream::types::Rect;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowRect, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow,
    SetWindowPos,
};

use super::super::PresentEvent;
use super::super::mapping;
use super::host::HostState;
use super::resize::{emit_guest_pointer_move, emit_pointer_button};
use super::window::{Window, client_to_guest_local};

/// How long a dropped host window stays anchored at its position after the
/// last guest placement update while the guest window finishes catching up.
const MOVE_QUIET_MS: u64 = 350;
/// Upper bound on how long a dropped host window stays anchored even if the
/// guest keeps reporting new bounds.
const MOVE_ANCHOR_MAX_MS: u64 = 2500;
/// Distance in guest points the synthetic move pointer keeps from the guest
/// display edges, so a host drag across monitors does not park the pointer in
/// the macOS edge-tiling zone and resize the guest window on release.
const MOVE_EDGE_SAFE_PT: f64 = 16.0;

/// Safe guest title-bar point for a window in `placements` at `index` that is
/// not covered by any window in front of it in the guest stacking order.
///
/// The synthetic guest drag must start at a point where a pointer press lands
/// on this exact window; clicking a host-visible region that is occluded in
/// the guest (different host offsets) would otherwise drag the occluding
/// window. Returns `None` for windows without a caption area right of the
/// traffic-light cluster or with no uncovered caption point.
pub(super) fn safe_guest_grab(placements: &[SurfacePlacement], index: usize) -> Option<(f64, f64)> {
    let target = placements.get(index)?;
    if !matches!(target.role, WindowRole::App) {
        return None;
    }
    let visible = target.visible_rect;
    let width = f64::from(visible.w);
    let height = f64::from(visible.h);
    if width <= 104.0 || height < 16.0 {
        return None;
    }
    let left = f64::from(visible.x);
    let top = f64::from(visible.y);
    let x0 = left + 96.0;
    let x1 = left + width - 8.0;
    let y = top + 12.0_f64.min(height * 0.5);
    let fractions = [0.5, 0.75, 0.25, 1.0, 0.0];
    let front = &placements[..index];
    for fraction in fractions {
        let x = x0 + (x1 - x0) * fraction;
        let covered = front
            .iter()
            .any(|placement| rect_contains(placement.visible_rect, x, y));
        if !covered {
            return Some((x, y));
        }
    }
    None
}

fn rect_contains(rect: Rect, x: f64, y: f64) -> bool {
    !rect.is_empty()
        && x >= f64::from(rect.x)
        && x < f64::from(rect.right())
        && y >= f64::from(rect.y)
        && y < f64::from(rect.bottom())
}

/// Guest caption point at the user's actual click position when it is not
/// covered by a presented front surface. Unlike the fallback scan this keeps
/// the synthetic drag where the user pressed (important when another guest
/// panel covers part of the title bar).
fn clicked_guest_grab(win: &Window, click_client: Option<(f64, f64)>) -> Option<(f64, f64)> {
    let (client_x, client_y) = click_client?;
    let visible = win.placement.as_ref()?.visible_rect;
    let width = f64::from(visible.w);
    let height = f64::from(visible.h);
    if width <= 104.0 || height < 16.0 {
        return None;
    }
    let (local_x, local_y) = client_to_guest_local(client_x, client_y, win.client_phys, visible);
    let x = local_x.clamp(96.0, width - 8.0);
    let min_y = 8.0_f64.min(height * 0.5);
    let max_y = 20.0_f64.min(height - 4.0).max(min_y);
    let y = local_y.clamp(min_y, max_y);
    let point = (f64::from(visible.x) + x, f64::from(visible.y) + y);
    if win
        .move_front_rects
        .iter()
        .any(|rect| rect_contains(*rect, point.0, point.1))
    {
        return None;
    }
    Some(point)
}

/// Refreshes the stored safe caption point and front occluders for every
/// surface window from the currently presented front-to-back placements.
pub(super) fn update_safe_points(state: &mut HostState, placements: &[SurfacePlacement]) {
    for (index, placement) in placements.iter().enumerate() {
        let Some(&raw) = state.windows.get(&placement.surface) else {
            continue;
        };
        let point = safe_guest_grab(placements, index);
        let front_rects: Vec<Rect> = placements[..index]
            .iter()
            .map(|front| front.visible_rect)
            .filter(|rect| !rect.is_empty())
            .collect();
        let display = (state.display.w, state.display.h);
        // SAFETY: `raw` is a live Window owned by `state.windows`; only this
        // thread touches its fields and no reference is held across calls.
        unsafe {
            (*raw).move_safe_point = point;
            (*raw).move_front_rects = front_rects;
            (*raw).move_display_points = display;
        }
    }
}

/// Guest pointer delta that places a fully visible guest window at the host
/// window's new origin, clamped to the guest display. Moving toward another
/// monitor stops the guest window at the display edge (keeping it full size in
/// guest and host); dragging back follows the host window until both align
/// again. Returns `None` for clipped or oversized windows, where the caller
/// falls back to the raw pointer delta.
fn guest_move_delta_for_host(
    start_guest: Option<Rect>,
    host_origin: (i32, i32),
    display: (u32, u32),
) -> Option<(i32, i32)> {
    let start = start_guest?;
    let width = i32::try_from(display.0).ok()?;
    let height = i32::try_from(display.1).ok()?;
    if width <= 0
        || height <= 0
        || start.w <= 0
        || start.h <= 0
        || start.w > width
        || start.h > height
        || start.x < 0
        || start.y < 0
        || start.right() > width
        || start.bottom() > height
    {
        return None;
    }
    let max_x = width - start.w;
    let max_y = height - start.h;
    let target_x = host_origin.0.clamp(0, max_x);
    let target_y = host_origin.1.clamp(0, max_y);
    Some((target_x - start.x, target_y - start.y))
}

/// Keeps the synthetic guest pointer at least [`MOVE_EDGE_SAFE_PT`] from the
/// guest display edges, never pushing it further toward an edge than where the
/// drag started (a titlebar grab point already close to an edge stays usable).
fn safe_move_target(grab: (f64, f64), target: (f64, f64), display: (u32, u32)) -> (f64, f64) {
    if display.0 == 0 || display.1 == 0 {
        return target;
    }
    let width = f64::from(display.0);
    let height = f64::from(display.1);
    let min_x = grab.0.min(MOVE_EDGE_SAFE_PT);
    let max_x = grab.0.max(width - MOVE_EDGE_SAFE_PT);
    let min_y = grab.1.min(MOVE_EDGE_SAFE_PT);
    let max_y = grab.1.max(height - MOVE_EDGE_SAFE_PT);
    (target.0.clamp(min_x, max_x), target.1.clamp(min_y, max_y))
}

/// Moves owned sheet/popup windows by `(dx, dy)` physical pixels so they
/// follow their owner during a custom move.
pub(super) fn move_owned_windows(win: &mut Window, dx: i32, dy: i32) {
    if dx == 0 && dy == 0 {
        return;
    }
    let owned = win.owned.clone();
    for child in owned {
        // SAFETY: every pointer in `owned` is a live owned Window until it is
        // destroyed, and destruction removes it from this list first.
        unsafe {
            let child_win = &mut *child;
            if child_win.hwnd.0.is_null() {
                continue;
            }
            let mut rect = RECT::default();
            // SAFETY: `child_win.hwnd` is live and `rect` is a valid output.
            if GetWindowRect(child_win.hwnd, &mut rect).is_err() {
                continue;
            }
            let previous_suppress = child_win.suppress_user_events;
            child_win.suppress_user_events = true;
            // SAFETY: the owned window is live; moving it by the owner delta
            // keeps its size and z-order without activation.
            let _ = SetWindowPos(
                child_win.hwnd,
                None,
                rect.left.saturating_add(dx),
                rect.top.saturating_add(dy),
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            child_win.suppress_user_events = previous_suppress;
            child_win.last_target_phys = None;
        }
    }
}

/// Brings the surface window to the foreground when the user starts a
/// title-bar or border interaction, matching normal Windows window activation
/// (our custom non-client handlers consume the message before `DefWindowProc`
/// would activate the window).
pub(super) fn activate_window(hwnd: HWND) {
    // SAFETY: `hwnd` is a live surface window and this runs inside a mouse
    // button message from user input, where foreground activation is allowed.
    let _ = unsafe { SetForegroundWindow(hwnd) };
}

/// Per-surface host offset that places a guest placement of `desired` at
/// `anchor` in host logical pixels. Multi-monitor anchors are negative and are
/// kept as-is without clamping to the primary work area.
pub(super) fn anchored_offset(anchor: (i32, i32), desired: Rect) -> (i32, i32) {
    (
        anchor.0.saturating_sub(desired.x),
        anchor.1.saturating_sub(desired.y),
    )
}

/// Starts a custom capture-driven host window move. The host window follows
/// the cursor and, once the surface has an uncovered guest caption point, a
/// synthetic pointer drag moves the guest window by the same delta so the
/// guest compositor repaints the uncovered desktop live.
pub(super) fn begin_move(
    win: &mut Window,
    hwnd: HWND,
    press: (i32, i32),
    click_client: Option<(f64, f64)>,
) -> bool {
    if !win.is_app() || win.placement.is_none() {
        return false;
    }
    let mut rect = RECT::default();
    // SAFETY: `hwnd` is live and `rect` is a valid RECT output.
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
    // SAFETY: `hwnd` is live; capture delivers move/up messages here even when
    // the cursor leaves the window.
    unsafe { SetCapture(hwnd) };
    win.move_active = true;
    win.move_start_cursor = Some(press);
    win.move_start_host = Some(start_host);
    win.move_last_host = Some(start_host);
    win.move_grab_guest = clicked_guest_grab(win, click_client).or(win.move_safe_point);
    win.move_start_guest = win
        .placement
        .as_ref()
        .map(|placement| placement.visible_rect);
    win.move_last_guest = None;
    win.move_pointer_down = false;
    win.move_hold_until = None;
    win.move_anchor_deadline = None;
    win.pre_zoom_offset = None;
    win.in_move = true;
    win.emit(PresentEvent::MoveActive {
        surface: win.surface,
        active: true,
    });
    true
}

/// Handles one `WM_MOUSEMOVE` while the custom move drag owns capture.
pub(super) fn handle_move_mouse(win: &mut Window) {
    if !win.move_active {
        return;
    }
    let (Some(start_cursor), Some(start_host)) = (win.move_start_cursor, win.move_start_host)
    else {
        return;
    };
    let mut cursor = POINT::default();
    // SAFETY: `cursor` is a valid POINT output and GetCursorPos has no
    // preconditions.
    if unsafe { GetCursorPos(&mut cursor) }.is_err() {
        return;
    }
    let scale = mapping::sanitize_scale(win.host_scale);
    let dx = mapping::physical_to_logical(cursor.x.saturating_sub(start_cursor.0), scale);
    let dy = mapping::physical_to_logical(cursor.y.saturating_sub(start_cursor.1), scale);
    let new_host = Rect::new(
        start_host.x.saturating_add(dx),
        start_host.y.saturating_add(dy),
        start_host.w,
        start_host.h,
    );
    if win.move_last_host == Some(new_host) {
        return;
    }
    win.move_last_host = Some(new_host);
    if win.move_grab_guest.is_none() && !win.move_pointer_down {
        win.move_grab_guest = win.move_safe_point;
    }
    if let Some(grab) = win.move_grab_guest {
        if !win.move_pointer_down {
            emit_guest_pointer_move(win, grab.0, grab.1);
            emit_pointer_button(win, true);
            win.move_pointer_down = true;
            win.move_last_guest = Some(grab);
        }
        let (guest_dx, guest_dy) = guest_move_delta_for_host(
            win.move_start_guest,
            (new_host.x, new_host.y),
            win.move_display_points,
        )
        .unwrap_or((dx, dy));
        let target = safe_move_target(
            grab,
            (grab.0 + f64::from(guest_dx), grab.1 + f64::from(guest_dy)),
            win.move_display_points,
        );
        if win.move_last_guest != Some(target) {
            emit_guest_pointer_move(win, target.0, target.1);
            win.move_last_guest = Some(target);
        }
    }
    let phys = mapping::logical_rect_to_physical(new_host, scale);
    let mut old = RECT::default();
    // SAFETY: `hwnd` is live and `old` is a valid RECT output.
    let _ = unsafe { GetWindowRect(win.hwnd, &mut old) };
    let previous_suppress = win.suppress_user_events;
    win.suppress_user_events = true;
    // SAFETY: `win.hwnd` is live; the move keeps size and z-order without
    // activation or user-geometry events.
    let _ = unsafe {
        SetWindowPos(
            win.hwnd,
            None,
            phys.x,
            phys.y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    win.suppress_user_events = previous_suppress;
    let moved_x = phys.x.saturating_sub(old.left);
    let moved_y = phys.y.saturating_sub(old.top);
    move_owned_windows(win, moved_x, moved_y);
}

fn clear_move_state(win: &mut Window) -> bool {
    if !win.move_active {
        return false;
    }
    win.move_active = false;
    win.move_start_cursor = None;
    win.move_start_host = None;
    win.move_grab_guest = None;
    win.move_start_guest = None;
    win.move_last_guest = None;
    true
}

/// Whether the post-drop move hold is still active.
pub(super) fn move_hold_active(win: &Window) -> bool {
    win.move_hold_until
        .is_some_and(|until| Instant::now() < until)
}

/// Anchor origin (host logical client origin) while a custom move drag is
/// active or the dropped window is still settling.
pub(super) fn move_anchor(win: &Window) -> Option<(i32, i32)> {
    if !win.move_active && !move_hold_active(win) {
        return None;
    }
    win.move_last_host.map(|host| (host.x, host.y))
}

/// Extends the quiet hold after a guest placement update arrives while the
/// dropped host window is still anchored, bounded by the overall anchor cap.
pub(super) fn extend_move_hold(win: &mut Window) {
    if win.move_active {
        return;
    }
    let Some(hard) = win.move_anchor_deadline else {
        return;
    };
    let quiet = Instant::now() + Duration::from_millis(MOVE_QUIET_MS);
    win.move_hold_until = Some(quiet.min(hard));
}

/// Ends a custom move drag after button release, releases the synthetic guest
/// pointer, re-anchors the host window and starts the settle guard.
pub(super) fn finish_move(win: &mut Window) {
    handle_move_mouse(win);
    if !clear_move_state(win) {
        return;
    }
    if win.move_pointer_down {
        emit_pointer_button(win, false);
        win.move_pointer_down = false;
    }
    win.in_move = false;
    win.last_target_phys = None;
    let now = Instant::now();
    if win.move_last_host.is_some() {
        win.move_hold_until = Some(now + Duration::from_millis(MOVE_QUIET_MS));
        win.move_anchor_deadline = Some(now + Duration::from_millis(MOVE_ANCHOR_MAX_MS));
    }
    win.emit(PresentEvent::MoveActive {
        surface: win.surface,
        active: false,
    });
    win.emit(PresentEvent::GeometrySettled {
        surface: win.surface,
    });
    publish_host_origin(win);
    // SAFETY: `hwnd` is live; state was cleared before releasing capture so
    // the resulting `WM_CAPTURECHANGED` cannot end the move twice.
    let _ = unsafe { ReleaseCapture() };
}

/// Updates the per-window offset to the dropped host position and emits one
/// `MovedByUser` event for the completed move.
fn publish_host_origin(win: &mut Window) {
    let mut origin = POINT { x: 0, y: 0 };
    // SAFETY: `origin` is a valid POINT output and `win.hwnd` is a live app
    // window.
    if !unsafe { ClientToScreen(win.hwnd, &mut origin) }.as_bool() {
        return;
    }
    let scale = mapping::sanitize_scale(win.host_scale);
    let logical_x = mapping::physical_to_logical(origin.x, scale);
    let logical_y = mapping::physical_to_logical(origin.y, scale);
    win.pre_zoom_offset = None;
    if let Some(desired) = win.desired_logical {
        win.offset_logical = anchored_offset((logical_x, logical_y), desired);
    }
    if win.applied_logical_origin != (logical_x, logical_y) {
        win.applied_logical_origin = (logical_x, logical_y);
        win.emit(PresentEvent::MovedByUser {
            surface: win.surface,
            x: logical_x,
            y: logical_y,
        });
    }
}

/// Ends a custom move when mouse capture is lost (alt-tab, focus change).
pub(super) fn handle_capture_changed(win: &mut Window) {
    if win.move_active {
        finish_move(win);
    }
}

/// Releases the synthetic guest pointer when a moving window is destroyed
/// without a normal button release.
pub(super) fn cancel_move(win: &mut Window) {
    if !clear_move_state(win) {
        return;
    }
    if win.move_pointer_down {
        emit_pointer_button(win, false);
        win.move_pointer_down = false;
    }
    win.in_move = false;
    win.last_target_phys = None;
    win.move_last_host = None;
    win.move_hold_until = None;
    win.move_anchor_deadline = None;
    win.emit(PresentEvent::MoveActive {
        surface: win.surface,
        active: false,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use reims_stream::layout::{PlacementGeometry, TrafficLights, WindowKey};
    use reims_stream::types::SurfaceId;

    fn placement(surface: SurfaceId, z: u32, rect: Rect) -> SurfacePlacement {
        SurfacePlacement {
            surface,
            key: WindowKey {
                window_id: 1,
                pid: 1,
                bundle: "com.example.App".to_owned(),
                app: "App".to_owned(),
            },
            role: WindowRole::App,
            z,
            visible_rect: rect,
            fb_rect: rect,
            geometry: PlacementGeometry::Mirrored { rect },
            focusable: true,
            show_in_taskbar: true,
            traffic_lights: TrafficLights::STANDARD,
        }
    }

    #[test]
    fn safe_grab_skips_caption_points_covered_by_front_windows() {
        let back = placement(1, 1, Rect::new(100, 100, 500, 300));
        let front = placement(2, 0, Rect::new(100, 100, 260, 300));
        let placements = vec![front, back];
        let point = safe_guest_grab(&placements, 1).expect("uncovered caption area");
        assert!(point.0 > 360.0, "{point:?}");
        assert!(point.1 >= 108.0 && point.1 <= 120.0, "{point:?}");
        assert!(safe_guest_grab(&placements, 0).is_some());
    }

    #[test]
    fn safe_grab_returns_none_when_caption_is_fully_covered() {
        let back = placement(1, 1, Rect::new(0, 0, 400, 300));
        let front = placement(2, 0, Rect::new(0, 0, 400, 300));
        assert_eq!(safe_guest_grab(&[front, back], 1), None);
    }

    #[test]
    fn safe_grab_ignores_tiny_windows_and_non_app_roles() {
        let tiny = placement(1, 0, Rect::new(0, 0, 100, 40));
        assert_eq!(safe_guest_grab(&[tiny], 0), None);
        let mut sheet = placement(2, 0, Rect::new(0, 0, 300, 200));
        sheet.role = WindowRole::Sheet {
            owner: 2,
            owner_pid: 1,
        };
        assert_eq!(safe_guest_grab(&[sheet], 0), None);
    }

    #[test]
    fn guest_move_stays_inside_the_guest_display_so_host_keeps_full_size() {
        let start = Some(Rect::new(593, 330, 877, 499));
        // Dragging for a second monitor stops the guest window at the left
        // edge instead of clipping half of it offscreen.
        assert_eq!(
            guest_move_delta_for_host(start, (-1000, 200), (1920, 1080)),
            Some((-593, -130))
        );
        // Dragging back from the secondary monitor realigns guest and host.
        assert_eq!(
            guest_move_delta_for_host(Some(Rect::new(0, 200, 877, 499)), (250, 180), (1920, 1080)),
            Some((250, -20))
        );
        assert_eq!(
            guest_move_delta_for_host(start, (1500, 0), (1920, 1080)),
            Some((450, -330))
        );
        // Windows already clipped or larger than the display keep the pointer
        // delta fallback.
        assert_eq!(
            guest_move_delta_for_host(Some(Rect::new(-10, 30, 400, 300)), (0, 0), (1920, 1080)),
            None
        );
        assert_eq!(guest_move_delta_for_host(None, (0, 0), (1920, 1080)), None);
    }

    #[test]
    fn safe_move_target_keeps_pointer_away_from_guest_edges() {
        let display = (1920, 1080);
        let grab = (500.0, 250.0);
        assert_eq!(
            safe_move_target(grab, (-800.0, 250.0), display),
            (16.0, 250.0)
        );
        assert_eq!(
            safe_move_target(grab, (2600.0, 1400.0), display),
            (1904.0, 1064.0)
        );
        // A grab point already near an edge stays there but never moves
        // closer to the edge than it started.
        assert_eq!(
            safe_move_target((5.0, 250.0), (-5.0, 250.0), display),
            (5.0, 250.0)
        );
        assert_eq!(
            safe_move_target((5.0, 250.0), (400.0, 250.0), display),
            (400.0, 250.0)
        );
        assert_eq!(
            safe_move_target(grab, (-20.0, -30.0), (0, 0)),
            (-20.0, -30.0)
        );
    }

    #[test]
    fn anchored_offset_keeps_negative_monitor_positions() {
        let desired = Rect::new(100, 80, 400, 300);
        assert_eq!(anchored_offset((-1500, 250), desired), (-1600, 170));
        assert_eq!(anchored_offset((100, 80), desired), (0, 0));
    }

    #[test]
    fn placements_are_not_mutated_by_safe_grab_lookup() {
        let first = placement(1, 0, Rect::new(0, 0, 400, 300));
        let second = placement(2, 1, Rect::new(10, 10, 400, 300));
        let snapshot = vec![first, second];
        let placements = snapshot.clone();
        let _ = safe_guest_grab(&placements, 1);
        assert_eq!(placements, snapshot);
    }
}
