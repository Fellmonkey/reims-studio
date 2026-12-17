//! True hide/show of the launcher's own main window.
//!
//! The app layer hands over the raw window handle it obtained from iced
//! (`iced::window::run` + `window_handle()`, extracted to a `u64`: a Win32
//! `HWND` on Windows, an X11 window id on Linux) and this module performs
//! the platform call:
//!
//! - Windows: `ShowWindow(hwnd, SW_HIDE/SW_SHOW)`, verified against
//!   `IsWindow`/`IsWindowVisible` afterwards. `ShowWindow`'s own return
//!   value is the *previous* visibility, so it cannot report success.
//! - Linux/X11: real unmapping would fight winit's event loop, so hide is
//!   the C′ variant from the tray plan — the app layer minimizes via iced
//!   and this module only sends the EWMH `_NET_WM_STATE` client message
//!   adding/removing `_NET_WM_STATE_SKIP_TASKBAR` on the root window,
//!   which takes the minimized window out of the taskbar/pager. A fresh
//!   `x11rb` connection is opened per call (the `guest_window`
//!   precedent): no connection state is shared or leaked between calls.
//! - Wayland-native sessions and every other platform: unsupported.
//!   [`main_window_hide_supported`] reports that up front so the app
//!   falls back to a plain minimize instead of attempting a hide that
//!   cannot land.

/// Whether true main-window hide is available on this platform/session.
pub fn main_window_hide_supported() -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(target_os = "linux")]
    {
        linux_hide_supported(
            std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty()),
            std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty()),
        )
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

/// The Linux gate as a pure table: an X11 display must exist and a
/// Wayland display must not (a Wayland-native winit window has no XID to
/// address, and there is no cross-client protocol to hide it with).
#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "only the Linux support probe uses it in production; compiled everywhere so tests cover it"
    )
)]
fn linux_hide_supported(wayland_display: bool, x11_display: bool) -> bool {
    x11_display && !wayland_display
}

/// Hides the main window named by `raw_handle`. Returns whether the
/// window ended up hidden (Windows) or the skip-taskbar message was
/// delivered (Linux/X11). `false` for a null handle and on unsupported
/// platforms/sessions.
pub fn hide_main_window(raw_handle: u64) -> bool {
    set_main_window_hidden(raw_handle, true)
}

/// Shows the main window named by `raw_handle`; the mirror of
/// [`hide_main_window`].
pub fn show_main_window(raw_handle: u64) -> bool {
    set_main_window_hidden(raw_handle, false)
}

fn set_main_window_hidden(raw_handle: u64, hidden: bool) -> bool {
    #[cfg(windows)]
    {
        windows_impl::set_hidden(raw_handle, hidden)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::set_skip_taskbar(raw_handle, hidden)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (raw_handle, hidden);
        false
    }
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "ShowWindow on an iced-owned HWND is the whole point of this module; the handle is checked with IsWindow first"
)]
mod windows_impl {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, IsIconic, IsWindow, IsWindowVisible, IsZoomed, PostMessageW, SIZE_MAXIMIZED,
        SIZE_RESTORED, SW_HIDE, SW_SHOW, ShowWindow, WM_SIZE,
    };

    /// `ShowWindow` the window hidden/shown, then read the fact back:
    /// success means the visibility now matches the request.
    pub(super) fn set_hidden(raw_handle: u64, hidden: bool) -> bool {
        if raw_handle == 0 {
            return false;
        }
        let hwnd = raw_handle as HWND;
        // SAFETY: `hwnd` comes from iced's own window handle for this
        // process's main window; `IsWindow` rejects a stale/recycled
        // value before any state-changing call. `ShowWindow` on a live
        // window needs no further precondition.
        unsafe {
            if IsWindow(hwnd) == 0 {
                return false;
            }
            ShowWindow(hwnd, if hidden { SW_HIDE } else { SW_SHOW });
            let visible = IsWindowVisible(hwnd) != 0;
            if !hidden && visible {
                request_full_redraw(hwnd);
            }
            visible != hidden
        }
    }

    /// Force iced to treat the re-shown window as freshly resized so it
    /// reconfigures the softbuffer surface (which drops `vello-cpu`'s frame
    /// history) and paints a full frame.
    ///
    /// A raw `ShowWindow(SW_SHOW)` bypasses winit, so no `Resized` or
    /// `RedrawRequested` event is generated; and even a redraw request is
    /// skipped by the compositor's damage tracking when the UI layers are
    /// unchanged since the last frame (the hidden window comes back blank).
    /// Posting `WM_SIZE` with the *current* client size is processed by
    /// winit's window procedure as a genuine `Resized` event with the same
    /// dimensions: iced bumps its surface version, which clears the frame
    /// history and schedules a redraw, without resizing or flickering the
    /// window. Posting is asynchronous, so it cannot re-enter the message
    /// loop from inside iced's action handling.
    ///
    /// # Safety
    ///
    /// `hwnd` must be a live window owned by the current thread (already
    /// checked with `IsWindow` by the caller).
    unsafe fn request_full_redraw(hwnd: HWND) {
        // SAFETY: `hwnd` is live and thread-owned per the caller's contract;
        // all calls are read-only queries except the final posted message.
        unsafe {
            // A minimized window has no meaningful client rect; restoring it
            // emits its own real `WM_SIZE` through winit.
            if IsIconic(hwnd) != 0 {
                return;
            }
            let mut rect = std::mem::zeroed::<RECT>();
            if GetClientRect(hwnd, &mut rect) == 0 {
                return;
            }
            let Ok(width) = u32::try_from(rect.right - rect.left) else {
                return;
            };
            let Ok(height) = u32::try_from(rect.bottom - rect.top) else {
                return;
            };
            let Some((wparam, lparam)) = wm_size_params(IsZoomed(hwnd) != 0, width, height) else {
                return;
            };
            PostMessageW(hwnd, WM_SIZE, wparam, lparam);
        }
    }

    /// The `wparam`/`lparam` of the synthetic `WM_SIZE`: `lparam` packs the
    /// current client width/height exactly as winit's `loword`/`hiword`
    /// unpack it, and `wparam` preserves the maximized flag winit derives
    /// from `SIZE_MAXIMIZED`/`SIZE_RESTORED`.
    pub(super) fn wm_size_params(
        zoomed: bool,
        width: u32,
        height: u32,
    ) -> Option<(WPARAM, LPARAM)> {
        let width = u16::try_from(width).ok().filter(|&value| value > 0)?;
        let height = u16::try_from(height).ok().filter(|&value| value > 0)?;
        let kind = if zoomed {
            SIZE_MAXIMIZED
        } else {
            SIZE_RESTORED
        };
        let wparam = usize::try_from(kind).ok()?;
        let packed = i64::from(width) | (i64::from(height) << 16);
        let lparam = isize::try_from(packed).ok()?;
        Some((wparam, lparam))
    }
}

/// Linux/X11: the `_NET_WM_STATE_SKIP_TASKBAR` add/remove client
/// message, over the shared [`crate::x11`] connect/intern/message
/// plumbing (the same builder the `guest_window` fullscreen message
/// uses, parametrized by atom).
#[cfg(target_os = "linux")]
mod linux_impl {
    use crate::x11::{connect, intern, send_wm_state_client_message};

    /// Adds (hide) or removes (show) `_NET_WM_STATE_SKIP_TASKBAR` for the
    /// window named by `raw_handle`. The accompanying minimize/restore
    /// is the app layer's iced task; this only edits taskbar presence.
    pub(super) fn set_skip_taskbar(raw_handle: u64, hidden: bool) -> bool {
        let Ok(xid) = u32::try_from(raw_handle) else {
            return false;
        };
        if xid == 0 {
            return false;
        }
        let Some((conn, root)) = connect() else {
            return false;
        };
        let (Some(state_atom), Some(skip_atom)) = (
            intern(&conn, b"_NET_WM_STATE"),
            intern(&conn, b"_NET_WM_STATE_SKIP_TASKBAR"),
        ) else {
            return false;
        };
        send_wm_state_client_message(&conn, root, xid, state_atom, skip_atom, hidden)
    }
}

#[cfg(test)]
mod tests {
    use super::linux_hide_supported;

    /// X11-only sessions support hide; a Wayland display (even beside
    /// XWayland's `DISPLAY`) and a display-less session do not.
    #[test]
    fn linux_hide_support_needs_x11_without_wayland() {
        assert!(linux_hide_supported(false, true));
        assert!(!linux_hide_supported(true, true));
        assert!(!linux_hide_supported(true, false));
        assert!(!linux_hide_supported(false, false));
    }

    /// A null handle can never be hidden/shown anywhere.
    #[test]
    fn null_handle_is_never_hidden_or_shown() {
        assert!(!super::hide_main_window(0));
        assert!(!super::show_main_window(0));
    }

    /// The synthetic `WM_SIZE` carries the current client size in winit's
    /// `loword`/`hiword` packing and preserves the maximized state; a
    /// zero-sized client cannot produce a useful resize event.
    #[cfg(windows)]
    #[test]
    fn wm_size_params_packs_client_size_and_state() {
        use super::windows_impl::wm_size_params;
        use windows_sys::Win32::UI::WindowsAndMessaging::{SIZE_MAXIMIZED, SIZE_RESTORED};

        let restored = usize::try_from(SIZE_RESTORED).unwrap_or(usize::MAX);
        let maximized = usize::try_from(SIZE_MAXIMIZED).unwrap_or(usize::MAX);
        assert_eq!(
            wm_size_params(false, 1280, 720),
            Some((restored, 720 * 65_536 + 1280))
        );
        assert_eq!(
            wm_size_params(true, 1920, 1080),
            Some((maximized, 1080 * 65_536 + 1920))
        );
        assert_eq!(wm_size_params(false, 0, 720), None);
        assert_eq!(wm_size_params(false, 1280, 0), None);
    }
}
