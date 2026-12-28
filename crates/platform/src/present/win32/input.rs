//! Pointer and keyboard message translation for surface windows.
//!
//! The backend maps raw Win32 messages into the platform-neutral
//! `HostInputEvent` shapes; keymap and modifier policy stay in the stream
//! engine.
#![expect(
    unsafe_code,
    reason = "Win32 input queries and message helpers are unsafe by their APIs; every block carries a SAFETY comment"
)]

use std::mem::size_of;

use reims_stream::input::{HostInputEvent, PointerButton};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardState, MAPVK_VSC_TO_VK_EX, MapVirtualKeyW, ReleaseCapture, SetCapture,
    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_F4, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCMOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use super::super::mapping;
use super::window::Window;

/// `WM_MOUSELEAVE` is not exposed by the generated bindings.
pub(super) const WM_MOUSELEAVE: u32 = 0x02A3;
use super::super::PresentEvent;

fn pointer_button(msg: u32) -> Option<(PointerButton, bool)> {
    match msg {
        WM_LBUTTONDOWN => Some((PointerButton::Left, true)),
        WM_LBUTTONUP => Some((PointerButton::Left, false)),
        WM_RBUTTONDOWN => Some((PointerButton::Right, true)),
        WM_RBUTTONUP => Some((PointerButton::Right, false)),
        WM_MBUTTONDOWN => Some((PointerButton::Middle, true)),
        WM_MBUTTONUP => Some((PointerButton::Middle, false)),
        _ => None,
    }
}

fn track_pointer_leave(win: &mut Window, hwnd: HWND) {
    if win.pointer_tracked {
        return;
    }
    let mut track = TRACKMOUSEEVENT {
        cbSize: u32::try_from(size_of::<TRACKMOUSEEVENT>()).unwrap_or(0),
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    // SAFETY: `track` is a fully initialized TRACKMOUSEEVENT for this live
    // window; failure only means no leave notification will arrive.
    if unsafe { TrackMouseEvent(&mut track) }.is_ok() {
        win.pointer_tracked = true;
    }
}

/// Handles `WM_NCMOUSEMOVE` over caption, border and corner hit zones so the
/// guest pointer keeps following the cursor across window boundaries instead
/// of freezing in the last client point and jumping when the pointer re-enters
/// a client area.
pub(super) fn handle_nc_mouse(win: &mut Window, hwnd: HWND, msg: u32, lparam: LPARAM) -> bool {
    if msg != WM_NCMOUSEMOVE {
        return false;
    }
    if win.sizing_edge.is_some() || win.move_active || win.in_move {
        return true;
    }
    let Some((x, y)) = super::window::client_point_from_screen(hwnd, lparam) else {
        return true;
    };
    track_pointer_leave(win, hwnd);
    let (w, h) = win.client_phys;
    win.emit(nc_pointer_event(win.surface, x, y, w, h));
    true
}

fn nc_pointer_event(
    surface: reims_stream::types::SurfaceId,
    x: f64,
    y: f64,
    surface_w: u32,
    surface_h: u32,
) -> PresentEvent {
    PresentEvent::Input(HostInputEvent::PointerMove {
        surface,
        x,
        y,
        surface_w,
        surface_h,
    })
}

/// Handles pointer, button and wheel messages. Returns `true` when the
/// message was consumed.
pub(super) fn handle_mouse(
    win: &mut Window,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> bool {
    if msg == WM_MOUSEMOVE {
        let (x, y) = mapping::split_lparam(lparam.0);
        track_pointer_leave(win, hwnd);
        let (w, h) = win.client_phys;
        win.emit(PresentEvent::Input(HostInputEvent::PointerMove {
            surface: win.surface,
            x: f64::from(x),
            y: f64::from(y),
            surface_w: w,
            surface_h: h,
        }));
        return true;
    }
    if msg == WM_MOUSELEAVE {
        win.pointer_tracked = false;
        win.emit(PresentEvent::Input(HostInputEvent::Leave {
            surface: win.surface,
        }));
        return true;
    }
    if let Some((button, down)) = pointer_button(msg) {
        if down {
            // SAFETY: `hwnd` is the live window receiving this message.
            unsafe {
                SetCapture(hwnd);
            }
        } else {
            // SAFETY: releases this thread's mouse capture, if any.
            let _ = unsafe { ReleaseCapture() };
        }
        win.emit(PresentEvent::Input(HostInputEvent::PointerButton {
            surface: win.surface,
            button,
            down,
        }));
        return true;
    }
    if msg == WM_MOUSEWHEEL {
        let delta = mapping::high_word_i16(wparam.0);
        let notches = mapping::wheel_notches(delta, &mut win.wheel_dy);
        if notches != 0 {
            win.emit(PresentEvent::Input(HostInputEvent::Wheel {
                surface: win.surface,
                dx: 0,
                dy: notches,
            }));
        }
        return true;
    }
    if msg == WM_MOUSEHWHEEL {
        let delta = mapping::high_word_i16(wparam.0);
        let notches = mapping::wheel_notches(delta, &mut win.wheel_dx);
        if notches != 0 {
            win.emit(PresentEvent::Input(HostInputEvent::Wheel {
                surface: win.surface,
                dx: notches,
                dy: 0,
            }));
        }
        return true;
    }
    false
}

fn text_of_key(vk: u16, scancode: u32) -> Option<char> {
    let mut keys = [0_u8; 256];
    // SAFETY: `keys` is a valid 256-byte keyboard-state buffer.
    if unsafe { GetKeyboardState(&mut keys) }.is_err() {
        return None;
    }
    let mut buffer = [0_u16; 8];
    // SAFETY: `keys` and `buffer` are valid for the call; ToUnicode does not
    // require an HKL and uses the thread's active layout.
    let count = unsafe {
        windows::Win32::UI::Input::KeyboardAndMouse::ToUnicode(
            u32::from(vk),
            scancode,
            Some(&keys),
            &mut buffer,
            0,
        )
    };
    let Ok(count) = usize::try_from(count) else {
        return None;
    };
    if count == 0 || count > buffer.len() {
        return None;
    }
    let mut decoded = char::decode_utf16(buffer[..count].iter().copied());
    let ch = decoded.next()?.ok()?;
    (!ch.is_control()).then_some(ch)
}

/// Handles key down/up messages. Returns `Some(result)` when the message was
/// consumed, or `None` to pass it to `DefWindowProcW`.
pub(super) fn handle_key(
    win: &mut Window,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
    let up = matches!(msg, WM_KEYUP | WM_SYSKEYUP);
    if !down && !up {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the virtual-key code occupies the low 16 bits of wParam"
    )]
    let vk = (wparam.0 & 0xFFFF) as u16;
    let extended = (lparam.0 & (1 << 24)) != 0;
    let repeat = down && (lparam.0 & (1 << 30)) != 0;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the scan code occupies lParam bits 16..24 and is unsigned"
    )]
    let scancode = ((lparam.0 >> 16) & 0xFF) as u32;
    if down && vk == VK_F4.0 && unsafe { GetKeyState(i32::from(VK_MENU.0)) } < 0 {
        return None;
    }
    let shift_side = if vk == VK_SHIFT.0 {
        // SAFETY: plain scan-code translation query, no pointers.
        let mapped = unsafe { MapVirtualKeyW(scancode, MAPVK_VSC_TO_VK_EX) };
        Some((mapped & 0xFFFF) as u16)
    } else {
        None
    };
    let key = mapping::host_key_from_vk(vk, extended, shift_side)?;
    let text = if down {
        text_of_key(vk, scancode)
    } else {
        None
    };
    win.emit(PresentEvent::Input(HostInputEvent::Key {
        surface: win.surface,
        key,
        down,
        repeat,
        text,
    }));
    Some(LRESULT(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reims_stream::types::app_surface_id;

    #[test]
    fn nonclient_pointer_moves_forward_continuous_positions() {
        let surface = app_surface_id(42);
        match nc_pointer_event(surface, 12.0, 3.0, 800, 600) {
            PresentEvent::Input(HostInputEvent::PointerMove {
                surface: s,
                x,
                y,
                surface_w,
                surface_h,
            }) => {
                assert_eq!(s, surface);
                assert_eq!((x, y), (12.0, 3.0));
                assert_eq!((surface_w, surface_h), (800, 600));
            }
            other => panic!("expected pointer move, got {other:?}"),
        }
    }
}
