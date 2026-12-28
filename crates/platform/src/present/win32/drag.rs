//! Host window move helpers shared by the Win32 presentation backend.
//!
//! Moving an App window is a native Windows move loop (`DefWindowProcW` on
//! `HTCAPTION`); the host window follows the cursor at OS frame rate while the
//! per-window host offset is updated from `WM_MOVE`, so the guest window stays
//! in place and every host surface keeps its own complete frame buffer.
//! Owned sheets/popups are carried along by [`move_owned_windows`].
#![expect(
    unsafe_code,
    reason = "Win32 window activation and geometry calls used during app window moves are Win32 APIs; every block carries a SAFETY comment"
)]

use reims_stream::types::Rect;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowRect, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow,
    SetWindowPos,
};

use super::window::Window;

/// Per-surface host offset that places a guest placement of `desired` at
/// `anchor` in host logical pixels. Negative multi-monitor anchors are kept
/// as-is without clamping to the primary work area.
pub(super) fn anchored_offset(anchor: (i32, i32), desired: Rect) -> (i32, i32) {
    (
        anchor.0.saturating_sub(desired.x),
        anchor.1.saturating_sub(desired.y),
    )
}

/// Moves owned sheet/popup windows along with their owner when the owner moves
/// natively, keeping each child's position relative to it.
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

fn cursor_screen_pos() -> Option<(i32, i32)> {
    let mut point = POINT::default();
    // SAFETY: `point` is a valid POINT output; no preconditions.
    if unsafe { GetCursorPos(&mut point) }.is_ok() {
        Some((point.x, point.y))
    } else {
        None
    }
}

fn move_custom_to_cursor(hwnd: HWND, grab: (i32, i32)) {
    let Some((cursor_x, cursor_y)) = cursor_screen_pos() else {
        return;
    };
    let x = cursor_x.saturating_sub(grab.0);
    let y = cursor_y.saturating_sub(grab.1);
    // SAFETY: `hwnd` is live; only the position changes, size and z-order are
    // preserved and the window is not activated again.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}

/// Starts a capture-driven live move after `DragDetect` confirmed a drag while
/// Windows' "Show window contents while dragging" setting is off. The window
/// jumps to follow the current cursor relative to the original press point.
pub(super) fn begin_custom_move(win: &mut Window, hwnd: HWND, press_screen: (i32, i32)) -> bool {
    if win.in_move || win.sizing_edge.is_some() || win.custom_move_grab.is_some() {
        return false;
    }
    let mut rect = RECT::default();
    // SAFETY: `hwnd` is live and `rect` is a valid RECT output.
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return false;
    }
    let grab = (
        press_screen.0.saturating_sub(rect.left),
        press_screen.1.saturating_sub(rect.top),
    );
    win.custom_move_grab = Some(grab);
    win.in_move = true;
    // SAFETY: captures mouse input for this live window while the button is
    // still held down.
    unsafe {
        let _ = SetCapture(hwnd);
    }
    move_custom_to_cursor(hwnd, grab);
    true
}

/// Follows the cursor while a capture-driven move is active. Returns `true`
/// when the move owns the interaction so the message is consumed.
pub(super) fn update_custom_move(win: &mut Window, hwnd: HWND) -> bool {
    let Some(grab) = win.custom_move_grab else {
        return false;
    };
    move_custom_to_cursor(hwnd, grab);
    true
}

/// Ends a capture-driven move at the current position.
pub(super) fn finish_custom_move(win: &mut Window) -> bool {
    if !win.clear_custom_move() {
        return false;
    }
    win.emit_move_event();
    // SAFETY: releases this thread's mouse capture if still held.
    let _ = unsafe { ReleaseCapture() };
    true
}

/// Clears a capture-driven move when the window is being destroyed; the
/// window stays where it is.
pub(super) fn cancel_custom_move(win: &mut Window) -> bool {
    let active = win.clear_custom_move();
    if active {
        // SAFETY: releases this thread's mouse capture if still held.
        let _ = unsafe { ReleaseCapture() };
    }
    active
}

/// Clears a capture-driven move after capture was already taken away (do not
/// call `ReleaseCapture`, it could release the new owner's capture).
pub(super) fn capture_lost_custom_move(win: &mut Window) -> bool {
    win.clear_custom_move()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchored_offset_keeps_negative_monitor_positions() {
        let desired = Rect::new(100, 80, 400, 300);
        assert_eq!(anchored_offset((-1500, 250), desired), (-1600, 170));
        assert_eq!(anchored_offset((100, 80), desired), (0, 0));
    }

    #[test]
    fn native_move_offset_follows_host_origin_without_synthetic_guest_drag() {
        // A native move updates only the host offset: the guest rectangle
        // stays fixed and the host position is recovered from offset + rect.
        let guest = Rect::new(43, 73, 603, 505);
        let dropped_host = (274, 208);
        let offset = anchored_offset(dropped_host, guest);
        assert_eq!(offset, (231, 135));
        assert_eq!(
            (guest.x + offset.0, guest.y + offset.1),
            dropped_host,
            "host stays where Windows moved it even though the guest did not move"
        );
    }
}
