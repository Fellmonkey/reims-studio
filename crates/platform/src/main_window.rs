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
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsWindow, IsWindowVisible, SW_HIDE, SW_SHOW, ShowWindow,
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
            visible != hidden
        }
    }
}

/// Linux/X11: the `_NET_WM_STATE_SKIP_TASKBAR` add/remove client message.
#[cfg(target_os = "linux")]
mod linux_impl {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::ConnectionExt as _;
    use x11rb::rust_connection::RustConnection;

    /// Opens a connection via `$DISPLAY` and returns it with the default
    /// screen's root window. `None` when no display is reachable.
    fn connect() -> Option<(RustConnection, u32)> {
        let (conn, screen) = RustConnection::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        Some((conn, root))
    }

    /// Interns (creating if needed) the atom named `name`.
    fn intern(conn: &RustConnection, name: &[u8]) -> Option<u32> {
        conn.intern_atom(false, name)
            .ok()?
            .reply()
            .ok()
            .map(|reply| reply.atom)
    }

    /// Sends the EWMH `_NET_WM_STATE` client message (`action` 1 = add,
    /// 0 = remove) for `_NET_WM_STATE_SKIP_TASKBAR` to the root window
    /// for `xid`. Best effort: the window manager decides whether to
    /// honour it, exactly like the fullscreen message in `guest_window`.
    fn send_skip_taskbar(
        conn: &RustConnection,
        root: u32,
        xid: u32,
        state_atom: u32,
        skip_atom: u32,
        add: bool,
    ) -> bool {
        use x11rb::protocol::xproto::{
            CLIENT_MESSAGE_EVENT, ClientMessageData, ClientMessageEvent, EventMask,
        };
        let event = ClientMessageEvent {
            response_type: CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window: xid,
            type_: state_atom,
            data: ClientMessageData::from([u32::from(add), skip_atom, 0, 0, 0]),
        };
        let cookie = match conn.send_event(
            false,
            root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        ) {
            Ok(cookie) => cookie,
            Err(_) => return false,
        };
        if conn.flush().is_err() {
            return false;
        }
        cookie.check().is_ok()
    }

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
        send_skip_taskbar(&conn, root, xid, state_atom, skip_atom, hidden)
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
}
