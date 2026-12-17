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
//!   Showing first primes the window class background brush with the UI
//!   background color: winit registers its class with no brush, so the
//!   client area erased while iced prepares the first frame would show
//!   the unpainted surface (a white flash) instead of the theme color.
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
        let wayland_display =
            std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty());
        let x11_display = std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty());
        linux_hide_supported(
            crate::session::guest_window_session_is_wayland(wayland_display, x11_display),
            x11_display,
        )
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

/// The Linux gate as a pure table: an X11 display must exist and the
/// session must not be native Wayland (a Wayland-native winit window
/// has no XID to address, and there is no cross-client protocol to
/// hide it with). Under XWayland `DISPLAY` exists and the session is
/// not native Wayland, so the X11 route applies.
#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "only the Linux support probe uses it in production; compiled everywhere so tests cover it"
    )
)]
fn linux_hide_supported(wayland_native: bool, x11_display: bool) -> bool {
    x11_display && !wayland_native
}

/// Hides the main window named by `raw_handle`. Returns whether the
/// window ended up hidden (Windows) or the skip-taskbar message was
/// delivered (Linux/X11). `false` for a null handle and on unsupported
/// platforms/sessions.
pub fn hide_main_window(raw_handle: u64) -> bool {
    #[cfg(windows)]
    {
        windows_impl::hide(raw_handle)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::set_skip_taskbar(raw_handle, true)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = raw_handle;
        false
    }
}

/// Primes the main window's background without changing its visibility:
/// on Windows `background` becomes the window class background brush, so
/// the next erase - a show after true-hide, a restore from minimized, or
/// the first frame - paints the theme color instead of white. Cheap and
/// idempotent: the brush is cached per color. Returns whether the brush
/// was installed; always `false` off Windows (there is no class brush).
pub fn prime_main_window_background(raw_handle: u64, background: [u8; 3]) -> bool {
    #[cfg(windows)]
    {
        windows_impl::prime(raw_handle, background)
    }
    #[cfg(not(windows))]
    {
        let _ = (raw_handle, background);
        false
    }
}

/// Shows the main window named by `raw_handle`; the mirror of
/// [`hide_main_window`].
///
/// `background` is the opaque sRGB color the UI paints behind its whole
/// content (the active theme's page color). On Windows it becomes the
/// window class background brush before showing, so the client area
/// erased while iced prepares its first frame is the theme background
/// (dark or light) instead of white. Linux/X11 ignores it: the window
/// keeps its own surface there.
pub fn show_main_window(raw_handle: u64, background: [u8; 3]) -> bool {
    #[cfg(windows)]
    {
        windows_impl::show(raw_handle, background)
    }
    #[cfg(target_os = "linux")]
    {
        // The X11 path only edits _NET_WM_STATE; there is no Win32
        // class brush to prime.
        let _ = background;
        linux_impl::set_skip_taskbar(raw_handle, false)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (raw_handle, background);
        false
    }
}

/// `SIZE_RESTORED`: the `WM_SIZE` `wparam` winit maps to a restored
/// window (the Win32 value, spelled locally so the pure packing below
/// compiles off Windows).
#[cfg(any(windows, test))]
const SIZE_RESTORED: i32 = 0;
/// `SIZE_MAXIMIZED`: the `WM_SIZE` `wparam` winit maps to a maximized
/// window.
#[cfg(any(windows, test))]
const SIZE_MAXIMIZED: i32 = 3;

/// The `wparam`/`lparam` of the synthetic `WM_SIZE`: `lparam` packs the
/// current client width/height exactly as winit's `loword`/`hiword`
/// unpack it, and `wparam` preserves the maximized flag winit derives
/// from `SIZE_MAXIMIZED`/`SIZE_RESTORED`. Pure and platform-neutral
/// (the Win32 types are just `usize`/`isize`), so the packing is
/// table-tested on every host; only the Windows caller posts it.
#[cfg(any(windows, test))]
fn wm_size_params(zoomed: bool, width: u32, height: u32) -> Option<(usize, isize)> {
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

/// Packs an opaque sRGB triple into a Win32 `COLORREF` (`0x00BBGGRR`):
/// Win32 stores the bytes reversed from the usual RGB order. Pure and
/// platform-neutral (the value is just a `u32`), so the packing is
/// table-tested on every host; only the Windows caller hands it to GDI.
#[cfg(any(windows, test))]
fn colorref(background: [u8; 3]) -> u32 {
    let [red, green, blue] = background;
    u32::from(blue) << 16 | u32::from(green) << 8 | u32::from(red)
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "ShowWindow and the class background brush on an iced-owned HWND are the whole point of this module; the handle is checked with IsWindow first"
)]
mod windows_impl {
    use std::sync::Mutex;

    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, HBRUSH, UpdateWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GCLP_HBRBACKGROUND, GetClientRect, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
        PostMessageW, SW_HIDE, SW_SHOW, SetClassLongPtrW, ShowWindow, WM_SIZE,
    };

    /// The class background brush last installed by
    /// [`prime_background_brush`], as `(COLORREF, HBRUSH as usize)`.
    ///
    /// The class owns the brush once `SetClassLongPtrW` returns, so it must
    /// outlive every paint of every window of the class; caching it per
    /// color avoids leaking one GDI object per tray restore. A `usize` keeps
    /// the raw handle out of the `Sync` requirement of a static.
    static CLASS_BRUSH: Mutex<Option<(u32, usize)>> = Mutex::new(None);

    pub(super) fn hide(raw_handle: u64) -> bool {
        let Some(hwnd) = live_window(raw_handle) else {
            return false;
        };
        // SAFETY: `hwnd` is a live window owned by this process
        // (`live_window` checked it). `ShowWindow` on a live window needs
        // no further precondition; its return is the *previous*
        // visibility, so the fact is read back below instead.
        unsafe { ShowWindow(hwnd, SW_HIDE) };
        // SAFETY: read-only query on the same live handle.
        unsafe { IsWindowVisible(hwnd) == 0 }
    }

    pub(super) fn prime(raw_handle: u64, background: [u8; 3]) -> bool {
        let Some(hwnd) = live_window(raw_handle) else {
            return false;
        };
        prime_background_brush(hwnd, background)
    }

    pub(super) fn show(raw_handle: u64, background: [u8; 3]) -> bool {
        let Some(hwnd) = live_window(raw_handle) else {
            return false;
        };
        prime_background_brush(hwnd, background);
        // SAFETY: `hwnd` is live; `ShowWindow` paints the class background
        // just primed above and needs no further precondition.
        unsafe { ShowWindow(hwnd, SW_SHOW) };
        // SAFETY: read-only query on the same live handle.
        let visible = unsafe { IsWindowVisible(hwnd) } != 0;
        if visible {
            // Erase synchronously: `UpdateWindow` sends WM_PAINT (and thus
            // WM_ERASEBKGND) right now when the client area is invalid, so
            // the class brush fills it before the compositor can present an
            // unpainted (white) frame. iced's own redraw stays queued.
            // SAFETY: `hwnd` is live and visible; `UpdateWindow` only
            // paints it.
            unsafe { UpdateWindow(hwnd) };
            // SAFETY: `hwnd` is live and belongs to the current (iced
            // event-loop) thread, per the caller's contract.
            unsafe { request_full_redraw(hwnd) };
        }
        visible
    }

    /// The live main window behind `raw_handle`, or `None` for a null,
    /// stale or recycled value.
    fn live_window(raw_handle: u64) -> Option<HWND> {
        if raw_handle == 0 {
            return None;
        }
        let hwnd = raw_handle as HWND;
        // SAFETY: `IsWindow` only reads the handle table; rejecting a
        // stale/recycled value is exactly what it is for.
        (unsafe { IsWindow(hwnd) } != 0).then_some(hwnd)
    }

    /// Installs `background` as the window class background brush.
    ///
    /// winit registers its window class with no background brush, so
    /// `WM_ERASEBKGND` paints nothing and a re-shown window displays the
    /// unpainted surface (a white flash) until iced presents its first
    /// frame. With a brush, `DefWindowProc` fills the invalidated client
    /// area with the theme color instead, making the gap between
    /// `ShowWindow` and the first presented frame invisible.
    ///
    /// The brush is cached per color and only replaced when the color
    /// changes: the class references it until then, so the old brush is
    /// deleted only after the class stopped using it. Runs on the
    /// event-loop thread, like every window paint. Returns whether the
    /// class now erases with `background` (GDI allocation can fail).
    fn prime_background_brush(hwnd: HWND, background: [u8; 3]) -> bool {
        let color = super::colorref(background);
        let mut cached = reims_core::sync::lock_unpoisoned(&CLASS_BRUSH);
        if cached.is_some_and(|(cached_color, _)| cached_color == color) {
            return true;
        }
        // SAFETY: `CreateSolidBrush` allocates an independent GDI object
        // from a plain color value; there are no pointer preconditions.
        let brush = unsafe { CreateSolidBrush(color) };
        if brush.is_null() {
            // GDI out of memory: keep the class as it is; the worst case
            // is the previous erase color.
            return false;
        }
        // SAFETY: `hwnd` is live (the caller checked it) and the class
        // brush slot accepts any HBRUSH. The returned previous value is
        // only compared, never dereferenced.
        let previous = unsafe { SetClassLongPtrW(hwnd, GCLP_HBRBACKGROUND, brush as isize) };
        if let Some((_, old)) = cached.replace((color, brush as usize))
            && old == previous
        {
            // SAFETY: `old` is the brush this cache created and the class
            // no longer references it (the slot now holds `brush`);
            // deleting an unselected GDI object is safe.
            unsafe { DeleteObject(old as HBRUSH) };
        }
        true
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
            let Some((wparam, lparam)) = super::wm_size_params(IsZoomed(hwnd) != 0, width, height)
            else {
                return;
            };
            PostMessageW(hwnd, WM_SIZE, wparam, lparam);
        }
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

    /// X11-only sessions support hide; a native Wayland session does
    /// not; XWayland (both variables set) does, because the window then
    /// is a real X11 window. The table is the shared session predicate
    /// composed with the X11 requirement, so the two spellings can
    /// never drift.
    #[test]
    fn linux_hide_support_composes_the_shared_wayland_predicate() {
        use crate::session::guest_window_session_is_wayland;

        assert!(linux_hide_supported(false, true), "X11-only session");
        assert!(!linux_hide_supported(true, false), "native Wayland");
        assert!(!linux_hide_supported(false, false), "no display");
        assert!(
            linux_hide_supported(guest_window_session_is_wayland(true, true), true),
            "XWayland keeps DISPLAY and is not native Wayland"
        );
        for wayland in [false, true] {
            for display in [false, true] {
                let native = guest_window_session_is_wayland(wayland, display);
                assert_eq!(
                    linux_hide_supported(native, display),
                    display && !native,
                    "wayland={wayland} display={display}"
                );
            }
        }
    }

    /// A null handle can never be hidden/shown/primed anywhere.
    #[test]
    fn null_handle_is_never_hidden_or_shown() {
        assert!(!super::hide_main_window(0));
        assert!(!super::show_main_window(0, [0, 0, 0]));
        assert!(!super::prime_main_window_background(0, [0, 0, 0]));
    }

    /// Win32 `COLORREF` is `0x00BBGGRR`, not `0x00RRGGBB`: a brush built
    /// from the packed value must come out as the theme color, not a
    /// channel-swapped one. Runs on every host (the packing is
    /// platform-neutral).
    #[test]
    fn colorref_packs_bgr_with_the_high_byte_clear() {
        use super::colorref;

        assert_eq!(colorref([0, 0, 0]), 0x0000_0000);
        assert_eq!(colorref([255, 255, 255]), 0x00FF_FFFF);
        assert_eq!(colorref([0x12, 0x34, 0x56]), 0x0056_3412);
        // The extremes spell the byte order out: red is the low byte,
        // blue the high one.
        assert_eq!(colorref([0xFF, 0x00, 0x00]), 0x0000_00FF);
        assert_eq!(colorref([0x00, 0x00, 0xFF]), 0x00FF_0000);
        for (red, green, blue) in [
            (0u8, 0u8, 0u8),
            (1, 2, 3),
            (10, 20, 30),
            (200, 100, 50),
            (255, 128, 0),
        ] {
            let packed = colorref([red, green, blue]);
            assert_eq!(packed & 0xFF, u32::from(red), "red is the low byte");
            assert_eq!((packed >> 8) & 0xFF, u32::from(green));
            assert_eq!((packed >> 16) & 0xFF, u32::from(blue));
            assert_eq!(packed >> 24, 0, "the reserved high byte stays clear");
        }
    }

    /// The synthetic `WM_SIZE` carries the current client size in winit's
    /// `loword`/`hiword` packing and preserves the maximized state; a
    /// zero-sized or over-u16 client cannot produce a useful resize
    /// event. Runs on every host (the packing is platform-neutral).
    #[test]
    fn wm_size_params_packs_client_size_and_state() {
        use super::{SIZE_MAXIMIZED, SIZE_RESTORED, wm_size_params};

        let restored = usize::try_from(SIZE_RESTORED).expect("SIZE_RESTORED fits usize");
        let maximized = usize::try_from(SIZE_MAXIMIZED).expect("SIZE_MAXIMIZED fits usize");
        assert_eq!(
            wm_size_params(false, 1280, 720),
            Some((restored, 720 * 65_536 + 1280))
        );
        assert_eq!(
            wm_size_params(true, 1920, 1080),
            Some((maximized, 1080 * 65_536 + 1920))
        );
        // Boundaries: zero and out-of-u16 dimensions are refused, while
        // the largest packable size is kept (on a 32-bit host the packed
        // value does not fit isize and is refused too - the expectation
        // mirrors that).
        assert_eq!(wm_size_params(false, 0, 720), None);
        assert_eq!(wm_size_params(false, 1280, 0), None);
        assert_eq!(wm_size_params(false, 65_536, 720), None);
        assert_eq!(wm_size_params(false, 1280, 65_536), None);
        assert_eq!(
            wm_size_params(false, u32::from(u16::MAX), u32::from(u16::MAX)),
            isize::try_from(0xFFFF_FFFF_i64)
                .ok()
                .map(|packed| (restored, packed))
        );
    }
}
