//! Guest-window lookup and borderless/resize helpers (Windows, Linux/X11).
//!
//! The guest's own window is found by owner process id, then framed
//! without a caption. On Windows that means stripping
//! `WS_CAPTION | WS_THICKFRAME` and moving the window onto its nearest
//! monitor's full rectangle; the original style and placement are
//! remembered (per window handle, in this process) so borderless mode
//! can be undone. On Linux/X11 the same contract is served over the
//! X11 protocol (see below).
//!
//! Linux (X11 only) goes through the pure-Rust `x11rb` crate — a
//! target-gated dependency with no C libraries and no subprocesses
//! (spawning tools such as `wmctrl`/`xdotool` from this crate is
//! barred by the architecture spawn ratchet). The guest window is
//! found from the root window's `_NET_CLIENT_LIST` by matching each
//! window's `_NET_WM_PID` property; the client size comes from
//! `GetGeometry`; borderless mode sets the `_MOTIF_WM_HINTS`
//! decorations hint — the portable client-set message that
//! Mutter/KWin/Metacity honour, though the effect is still the
//! window manager's to apply — and, when the root geometry is
//! readable, moves the window onto the full root rectangle via
//! `ConfigureWindow` (restoring hints and geometry on "off"),
//! mirroring the Windows monitor-fill; aspect-resizing issues
//! `ConfigureWindow`. Every operation opens a fresh X11 connection
//! (honouring `$DISPLAY`), uses it, and drops it, so the handle stays
//! an opaque integer like Windows' `HWND` and no connection state is
//! kept between calls. The cost is one connect plus a few protocol
//! round-trips per call — negligible next to the app's discovery-loop
//! retry cadence, but not free. Any failure (no `$DISPLAY`,
//! unreachable server, absent properties) degrades to the stub
//! answers (`None` / `false`): the discovery loop simply keeps
//! retrying with backoff and nothing pretends a window was found or
//! manipulated.
//!
//! Wayland-native sessions are deliberately unsupported: the
//! Wayland compositor security model exposes no protocol for
//! enumerating other clients' windows or manipulating them by pid,
//! so there is nothing honest to find and every operation reports
//! "no window". (Under XWayland only X11 clients appear in
//! `_NET_CLIENT_LIST`; a Wayland-native QEMU window is invisible
//! even there.)
//!
//! Off Windows and Linux (e.g. macOS) every platform call is a stub
//! (`None` / `false`); `corrected_outer_size` is pure and runs
//! everywhere.

use crate::fullscreen::FullscreenError;
pub use crate::fullscreen::WindowRect;

/// An opaque guest window handle: a Win32 `HWND` on Windows, an X11
/// window id (XID) on Linux/X11, stored as `usize` either way.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GuestWindowHandle(
    /// The raw window handle value; 0 is never a valid window.
    pub(crate) usize,
);

impl GuestWindowHandle {
    /// Wraps a raw window handle value (0 is never a valid window).
    pub(crate) fn from_raw(raw: usize) -> Self {
        Self(raw)
    }

    /// Whether this is the never-valid null handle.
    pub(crate) fn is_null(&self) -> bool {
        self.0 == 0
    }
}

/// Finds the largest visible guest window owned by `pid`.
///
/// A window qualifies when it is visible, belongs to `pid`, and has a
/// non-zero client area. On Linux/X11 the largest visible
/// `_NET_CLIENT_LIST` window whose `_NET_WM_PID` matches wins (the
/// fast path under any window manager, mirroring Windows); when that
/// list is absent, has no match, or has no visible match (bare
/// Xvfb/WSLg without a window manager), a bounded walk of the X tree
/// looks for mapped top-level windows owned by `pid` and picks the
/// largest visible one (see the module docs). Returns `None` for
/// `pid == 0`, when no window qualifies,
/// when no X11 display is reachable on Linux, and on platforms
/// without an implementation — guessing a handle from the pid would
/// be worse than `None`, because callers would cache and act on a
/// value that names no window.
pub fn find_guest_window(pid: u32) -> Option<GuestWindowHandle> {
    #[cfg(windows)]
    {
        windows_impl::find_guest_window(pid)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::find_guest_window(pid)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = pid;
        None
    }
}

/// Forgets any style/placement saved for `handle` by
/// [`set_borderless`], when present. Idempotent and never panics, for
/// unknown and null handles included. On Linux/X11 this drops the
/// original `_MOTIF_WM_HINTS` and geometry saved on the first
/// borderless "on", so a later "off" falls back to the generic
/// decorated hint (and leaves the geometry alone) instead of
/// restoring a stale value. Callers that drop a cached window handle
/// for a dead or restarted guest use this so a stale entry cannot leak
/// (or be restored onto a recycled window id) later.
pub fn forget_saved_window_style(handle: &GuestWindowHandle) {
    #[cfg(windows)]
    {
        windows_impl::forget_saved_window_style(handle);
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::forget_saved_window_style(handle);
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = handle;
    }
}

/// Switches a guest window between borderless and windowed styling.
///
/// Turning borderless on saves the current style and placement
/// (replacing any entry saved earlier for this window — a stale entry
/// for a since-destroyed window is pruned on entry when the handle no
/// longer names a window), strips `WS_CAPTION | WS_THICKFRAME`, and
/// moves the window onto the full rectangle of its nearest monitor.
/// Turning it off restores the saved style and placement. On
/// Linux/X11 the first "on" saves the window's original
/// `_MOTIF_WM_HINTS` property and `GetGeometry` rectangle and moves
/// the window to `(0, 0)` at the root window's size; "off" restores
/// the hints byte for byte (or removes them again when the window
/// had none) and the saved geometry. When a geometry read fails the
/// Linux path degrades to hints-only (best effort); a window with
/// nothing saved gets the generic `MWM_DECOR_ALL` decorated hint
/// instead. The
/// borderless hint itself is 0 decorations; whether the window manager
/// honours it is WM-dependent (see the module docs). Returns `false`
/// on any failure, for a null handle, when there is nothing saved to
/// restore (Windows), and on platforms without an implementation.
pub fn set_borderless(handle: &GuestWindowHandle, on: bool) -> bool {
    #[cfg(windows)]
    {
        windows_impl::set_borderless(handle, on)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::set_borderless(handle, on)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (handle, on);
        false
    }
}

/// Returns the client-area size `(width, height)` of a guest window.
///
/// On Linux/X11 this is the window's own drawable size from
/// `GetGeometry` (the window-manager frame, when any, is a separate
/// parent window and not counted). Returns `None` for a null handle,
/// on failure, and on platforms without an implementation.
pub fn client_size(handle: &GuestWindowHandle) -> Option<(u32, u32)> {
    #[cfg(windows)]
    {
        windows_impl::client_size(handle)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::client_size(handle)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = handle;
        None
    }
}

/// Returns the screen rectangle of a guest window (Win32 `GetWindowRect`
/// on Windows; `GetGeometry` on Linux/X11). `None` for a null handle, on
/// failure, and on platforms without an implementation.
pub fn window_rect(handle: &GuestWindowHandle) -> Option<WindowRect> {
    #[cfg(windows)]
    {
        windows_impl::window_rect(handle)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::window_rect(handle)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = handle;
        None
    }
}

/// Whether a guest window currently reads as borderless fullscreen:
/// caption/thickframe stripped and covering its monitor (Windows), or the
/// `_NET_WM_STATE_FULLSCREEN` flag set (Linux/X11). This is the *fact*
/// check callers derive their applied state from — it also picks up a
/// fullscreen another actor (the engine, a headless CLI) set. `false` for
/// a null handle and on failure.
pub fn is_fullscreen(handle: &GuestWindowHandle) -> bool {
    #[cfg(windows)]
    {
        windows_impl::is_fullscreen(handle)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::is_fullscreen(handle)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = handle;
        false
    }
}

/// Whether `handle` is the foreground window. The hotkey service registers
/// its chord only while the guest window holds focus (see
/// `crate::hotkey`). `false` for a null handle and off Windows/Linux.
pub fn window_is_foreground(handle: &GuestWindowHandle) -> bool {
    #[cfg(windows)]
    {
        windows_impl::window_is_foreground(handle)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::window_is_foreground(handle)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = handle;
        false
    }
}

/// Toggles a guest window between borderless fullscreen and windowed.
///
/// Entering saves the current style/ex-style/placement (a second enter
/// never overwrites the original windowed state), strips the frame style
/// bits, and moves the window onto its monitor's full rectangle; a
/// minimised window is restored first. Exiting restores the saved state
/// when one was gathered windowed, and otherwise returns the frame style
/// at 85% of the work area (the `fullscreen` module's fallback rule). On
/// Linux/X11 the decorations hint goes off, the window moves onto its
/// monitor (from `enumerate_monitors`), and the EWMH fullscreen client
/// message is sent best-effort; Wayland-native sessions answer
/// [`FullscreenError::Unsupported`]. The returned bool is the fullscreen
/// state *re-read after applying*: an engine that resists the move
/// reports its fact, not the requested state, so callers must set their
/// applied flag from it.
pub fn toggle_fullscreen(handle: &GuestWindowHandle) -> Result<bool, FullscreenError> {
    #[cfg(windows)]
    {
        windows_impl::toggle_fullscreen(handle)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::toggle_fullscreen(handle)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = handle;
        Err(FullscreenError::Unsupported)
    }
}

/// Returns the window's `GWL_STYLE` bitmask (`WS_CAPTION`, `WS_THICKFRAME`,
/// …), or `None` for a null handle and off Windows.
///
/// Test-only: lets the in-crate probe verify borderless transitions from
/// the window's own style bits instead of trusting the setter's return
/// value. No production caller reads style bits back.
#[cfg(test)]
pub(crate) fn window_style(handle: &GuestWindowHandle) -> Option<u32> {
    #[cfg(windows)]
    {
        windows_impl::window_style(handle)
    }
    #[cfg(not(windows))]
    {
        let _ = handle;
        None
    }
}

/// Computes the outer window size that preserves the guest aspect ratio.
///
/// Pure model: the frame is whatever `outer - client` currently is
/// (saturating at zero). The target client width stays `client_w`; the
/// target client height is `round(client_w * guest_h / guest_w)` clamped
/// to at least 300 pixels. The returned outer size is frame plus target
/// client. Zero guest dimensions return the outer size unchanged.
pub(crate) fn corrected_outer_size(
    client_w: u32,
    client_h: u32,
    outer_w: u32,
    outer_h: u32,
    guest_w: u32,
    guest_h: u32,
) -> (u32, u32) {
    if guest_w == 0 || guest_h == 0 {
        return (outer_w, outer_h);
    }
    let frame_w = outer_w.saturating_sub(client_w);
    let frame_h = outer_h.saturating_sub(client_h);
    let numerator = u64::from(client_w) * u64::from(guest_h) + u64::from(guest_w) / 2;
    let target_height_raw = numerator / u64::from(guest_w);
    let target_height = u32::try_from(target_height_raw)
        .unwrap_or(u32::MAX)
        .max(300);
    (
        frame_w.saturating_add(client_w),
        frame_h.saturating_add(target_height),
    )
}

/// Resizes a guest window so its client area matches the guest aspect.
///
/// Uses `corrected_outer_size` with the window's current outer and
/// client rectangles, then `SetWindowPos` with
/// `SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE`. On Linux/X11
/// `ConfigureWindow` sizes the client window itself (the frame is a
/// separate parent window), so the outer size passed to
/// `corrected_outer_size` equals the client size and the frame term
/// is zero. Returns `false` for a null handle, zero guest dimensions,
/// on failure, and on platforms without an implementation.
pub fn resize_preserving_aspect(handle: &GuestWindowHandle, guest_w: u32, guest_h: u32) -> bool {
    #[cfg(windows)]
    {
        windows_impl::resize_preserving_aspect(handle, guest_w, guest_h)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::resize_preserving_aspect(handle, guest_w, guest_h)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (handle, guest_w, guest_h);
        false
    }
}

/// `MWM_HINTS_DECORATIONS`: the `_MOTIF_WM_HINTS` flags bit that says
/// the decorations field is meaningful.
#[cfg(any(target_os = "linux", test))]
const MWM_HINTS_DECORATIONS: u32 = 1 << 1;

/// `MWM_DECOR_ALL`: every decoration (border, resize handles, title,
/// menu, minimise/maximise buttons).
#[cfg(any(target_os = "linux", test))]
const MWM_DECOR_ALL: u32 = 1;

/// `MWM_FUNC_ALL`: every window function (resize, move, minimise,
/// maximise, close).
#[cfg(any(target_os = "linux", test))]
const MWM_FUNC_ALL: u32 = 0x1F;

/// The `_MOTIF_WM_HINTS` value (format-32 quintuple
/// `[flags, functions, decorations, input_mode, status]`) that turns
/// decorations off (`borderless`) or back on. Only the decorations
/// hint flag is set, so window managers that honour Motif hints act
/// on the decorations field alone.
#[cfg(any(target_os = "linux", test))]
fn motif_hints(borderless: bool) -> [u32; 5] {
    if borderless {
        [MWM_HINTS_DECORATIONS, 0, 0, 0, 0]
    } else {
        [MWM_HINTS_DECORATIONS, MWM_FUNC_ALL, MWM_DECOR_ALL, 0, 0]
    }
}

/// Encodes the Motif hints quintuple as the little-endian 20-byte
/// payload a format-32 `_MOTIF_WM_HINTS` property carries.
#[cfg(any(target_os = "linux", test))]
fn encode_motif_hints(hints: &[u32; 5]) -> Vec<u8> {
    hints.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// Decodes a format-32 `_MOTIF_WM_HINTS` payload into its quintuple.
/// `None` unless at least five 32-bit words are present; words past the
/// fifth are ignored (the hint is defined as exactly five). Test-only
/// helper, used to prove the encoder's round-trip.
#[cfg(test)]
fn decode_motif_hints(bytes: &[u8]) -> Option<[u32; 5]> {
    let mut words = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| u32::from_le_bytes(*chunk));
    Some([
        words.next()?,
        words.next()?,
        words.next()?,
        words.next()?,
        words.next()?,
    ])
}

/// Largest-area candidate wins; ties keep the earlier window, matching
/// the Windows enumeration's `area > best_area` rule.
#[cfg(any(target_os = "linux", test))]
fn select_largest(candidates: &[(u32, u64)]) -> Option<u32> {
    let mut best: Option<(u32, u64)> = None;
    for &(window, area) in candidates {
        if best.is_none_or(|(_, best_area)| area > best_area) {
            best = Some((window, area));
        }
    }
    best.map(|(window, _)| window)
}

/// Picks the largest visible window for `pid` from Windows-enumeration
/// candidates `(hwnd, pid, visible, area)`, mirroring [`select_largest`]
/// semantics: candidates owned by another pid, invisible candidates and
/// non-positive areas are skipped, the largest remaining area wins, and
/// ties keep the first candidate. `pid == 0` never matches. Pure so the
/// `EnumWindows` selection in `windows_impl` is testable without a
/// desktop.
#[cfg(any(windows, test))]
fn select_largest_visible_for_pid(candidates: &[(u64, u32, bool, i64)], pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    let mut best: Option<(u64, i64)> = None;
    for &(hwnd, owner, visible, area) in candidates {
        if owner != pid || !visible || area <= 0 {
            continue;
        }
        if best.is_none_or(|(_, best_area)| area > best_area) {
            best = Some((hwnd, area));
        }
    }
    best.map(|(hwnd, _)| hwnd)
}

/// Picks the first `(window_id, owner_pid)` candidate whose owner is
/// `pid`. Candidates without a readable pid (`None`) never match.
/// Pure so the X11 client-list scan in `linux_impl` is testable
/// without a server.
#[cfg(any(target_os = "linux", test))]
fn select_window_by_pid(candidates: &[(u32, Option<u32>)], pid: u32) -> Option<u32> {
    if pid == 0 {
        return None;
    }
    candidates
        .iter()
        .find(|(_, owner)| *owner == Some(pid))
        .map(|(window, _)| *window)
}

/// Converts `GetGeometry` dimensions to a client size, rejecting the
/// zero-area a dead or never-mapped window reports.
#[cfg(any(target_os = "linux", test))]
fn geometry_size(width: u16, height: u16) -> Option<(u32, u32)> {
    match (width, height) {
        (0, _) | (_, 0) => None,
        (width, height) => Some((u32::from(width), u32::from(height))),
    }
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32/X11 FFI edge; every block carries a SAFETY comment"
)]
mod windows_impl {
    use std::sync::{Mutex, MutexGuard};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GWL_STYLE, GetClientRect, GetForegroundWindow, GetWindowLongPtrW,
        GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, SW_RESTORE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPlacement,
        SetWindowPos, ShowWindow, WINDOWPLACEMENT, WS_CAPTION, WS_THICKFRAME,
    };
    use windows_sys::core::BOOL;

    use crate::fullscreen::{
        SavedFullscreenState, WINDOW_FRAME_EX_STYLES, WINDOW_FRAME_STYLES, WindowRect,
        fullscreen_exit_restores_saved, fullscreen_fallback_rect, fullscreen_state_on_enter,
        is_borderless_fullscreen_rect, minimized_rect_for_detection,
    };
    use crate::guest_window::{GuestWindowHandle, select_largest_visible_for_pid};

    /// Style and placement saved when borderless mode is turned on.
    #[derive(Clone, Copy)]
    struct SavedState {
        /// Owning process at save time; a recycled handle value under a
        /// new pid must not restore this entry.
        pid: u32,
        /// Original `GWL_STYLE` value.
        style: u32,
        /// Original `GWL_EXSTYLE` value.
        ex_style: u32,
        /// `WINDOWPLACEMENT.flags`.
        flags: u32,
        /// `WINDOWPLACEMENT.showCmd`.
        show_cmd: u32,
        /// Minimised position.
        min_position: POINT,
        /// Maximised position.
        max_position: POINT,
        /// Normal (windowed) outer rectangle.
        normal_position: RECT,
        /// Monitor rectangle the window was placed on when fullscreen
        /// (or borderless) mode was entered.
        fullscreen_rect: RECT,
        /// Whether the window already read as fullscreen at save time.
        was_fullscreen: bool,
    }

    /// Saved states keyed by raw window handle value.
    static SAVED_STATES: Mutex<Vec<(usize, SavedState)>> = Mutex::new(Vec::new());

    /// Converts a handle wrapper to an `HWND`.
    fn hwnd_of(handle: &GuestWindowHandle) -> HWND {
        handle.0 as HWND
    }

    /// Locks the saved-state table, recovering the inner value from a
    /// poisoned lock: the operations under this lock are plain
    /// retain/find/push on a `Vec`, so a panicking holder cannot leave
    /// the table inconsistent beyond what recovery can safely reuse.
    fn saved_lock() -> MutexGuard<'static, Vec<(usize, SavedState)>> {
        SAVED_STATES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Drops a saved entry for `raw`, when present.
    fn forget_saved(raw: usize) {
        saved_lock().retain(|(key, _)| *key != raw);
    }

    /// Forgets any saved entry for `handle`; see the public wrapper.
    pub(super) fn forget_saved_window_style(handle: &GuestWindowHandle) {
        forget_saved(handle.0);
    }

    /// Whether a saved entry exists for `raw`.
    fn has_saved(raw: usize) -> bool {
        saved_lock().iter().any(|(key, _)| *key == raw)
    }

    /// Span of a rectangle side as a positive pixel count.
    fn positive_span(start: i32, end: i32) -> Option<u32> {
        let span = end.checked_sub(start)?;
        u32::try_from(span).ok().filter(|value| *value > 0)
    }

    /// Finds the largest visible top-level window of `pid`.
    pub(super) fn find_guest_window(pid: u32) -> Option<GuestWindowHandle> {
        if pid == 0 {
            return None;
        }
        struct Search {
            candidates: Vec<(u64, u32, bool, i64)>,
        }
        // SAFETY: `visit` is only ever passed to `EnumWindows` below,
        // which invokes it synchronously on this thread with the LPARAM
        // supplied there while the `Search` it names is alive; the cast
        // back to `*mut Search` therefore points at a live struct for
        // the whole enumeration, and `hwnd` is a valid top-level window
        // handle for the duration of the callback. The callback never
        // stores the pointer beyond the call.
        unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
            if hwnd.is_null() || data == 0 {
                return 1;
            }
            let search = data as *mut Search;
            if search.is_null() {
                return 1;
            }
            // SAFETY: per the contract above, `search` points at the
            // live `Search` owned by `find_guest_window` for the whole
            // `EnumWindows` call and is exclusively borrowed by this
            // callback, so the push cannot race or alias; `hwnd` is a
            // valid window supplied by the OS for this callback.
            unsafe {
                let visible = IsWindowVisible(hwnd) != 0;
                let mut owner: u32 = 0;
                GetWindowThreadProcessId(hwnd, &mut owner);
                let mut area: i64 = 0;
                let mut client = RECT::default();
                if GetClientRect(hwnd, &mut client) != 0 {
                    let width = i64::from(client.right.saturating_sub(client.left));
                    let height = i64::from(client.bottom.saturating_sub(client.top));
                    if width > 0 && height > 0 {
                        area = width * height;
                    }
                }
                let raw = u64::try_from(hwnd as usize).unwrap_or(0);
                (*search).candidates.push((raw, owner, visible, area));
            }
            1
        }
        let mut search = Search {
            candidates: Vec::new(),
        };
        // SAFETY: `search` lives on this stack frame until after
        // `EnumWindows` returns, and the callback only dereferences
        // the pointer synchronously during the call (see `visit`).
        let ok = unsafe { EnumWindows(Some(visit), (&mut search as *mut Search) as LPARAM) };
        if ok == 0 {
            return None;
        }
        let raw = select_largest_visible_for_pid(&search.candidates, pid)?;
        let raw_usize = usize::try_from(raw).ok()?;
        Some(GuestWindowHandle::from_raw(raw_usize))
    }

    /// Turns borderless mode on or off; see the public wrapper.
    pub(super) fn set_borderless(handle: &GuestWindowHandle, on: bool) -> bool {
        if handle.is_null() {
            return false;
        }
        // Prune-on-use: an entry saved for a window that has since been
        // destroyed is stale (and its HWND value may be recycled), so
        // drop it before doing anything else with this handle.
        // SAFETY: `handle` was checked non-null above, and `IsWindow`
        // only queries the value (returning 0 for an invalid handle),
        // so the probe cannot cause UB.
        if has_saved(handle.0) && unsafe { IsWindow(handle.0 as HWND) } == 0 {
            forget_saved(handle.0);
        }
        let hwnd = hwnd_of(handle);
        if on {
            set_borderless_on(handle, hwnd)
        } else {
            set_borderless_off(handle, hwnd)
        }
    }

    /// Strips the caption frame and fills the nearest monitor.
    fn set_borderless_on(handle: &GuestWindowHandle, hwnd: HWND) -> bool {
        // Gather everything needed before mutating the window.
        let mut placement = WINDOWPLACEMENT {
            length: u32::try_from(core::mem::size_of::<WINDOWPLACEMENT>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: `hwnd` comes from a non-null handle (checked by the
        // caller); `placement` is a valid `WINDOWPLACEMENT` with its
        // `length` field set before the call, as the API requires.
        if unsafe { GetWindowPlacement(hwnd, &mut placement) } == 0 {
            return false;
        }
        // SAFETY: `hwnd` is the same validated non-null handle;
        // `MONITOR_DEFAULTTONEAREST` covers every window, and the
        // (possibly null) result is checked below before use.
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        if monitor.is_null() {
            return false;
        }
        let mut info = MONITORINFO {
            cbSize: u32::try_from(core::mem::size_of::<MONITORINFO>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: `monitor` was checked non-null just above; `info`
        // is a valid `MONITORINFO` with `cbSize` set to its size
        // before the call, as the API requires.
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return false;
        }
        let rect = info.rcMonitor;
        let (Some(width), Some(height)) = (
            positive_span(rect.left, rect.right),
            positive_span(rect.top, rect.bottom),
        ) else {
            return false;
        };
        // SAFETY: `hwnd` is the validated non-null handle; reading
        // `GWL_STYLE` from an existing window needs no other pointer.
        let style_raw = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "GWL_STYLE is a 32-bit DWORD mask returned in LONG_PTR; its low 32 bits are the window style"
        )]
        let style = style_raw as u32;
        // SAFETY: `hwnd` is the validated non-null handle; `GWL_EXSTYLE`
        // reads the extended style mask the same way `GWL_STYLE` did.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "GWL_EXSTYLE is a 32-bit DWORD mask returned in LONG_PTR; its low 32 bits are the extended style"
        )]
        let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
        let pid = window_pid(hwnd);
        let mut current_rect = RECT::default();
        // SAFETY: `hwnd` is validated; `current_rect` is a valid RECT.
        let current = if unsafe { GetWindowRect(hwnd, &mut current_rect) } != 0 {
            Some(to_window_rect(current_rect))
        } else {
            None
        };
        let was_fullscreen =
            current.is_some_and(|r| is_borderless_fullscreen_rect(style, r, to_window_rect(rect)));
        let saved = SavedState {
            pid,
            style,
            ex_style,
            flags: placement.flags,
            show_cmd: placement.showCmd,
            min_position: placement.ptMinPosition,
            max_position: placement.ptMaxPosition,
            normal_position: placement.rcNormalPosition,
            fullscreen_rect: rect,
            was_fullscreen,
        };
        {
            let mut states = saved_lock();
            // Replace-on-write, with one guard: if the window is
            // already stripped, the style gathered above *is* the
            // borderless style, so overwriting would save the stripped
            // style as the "original" and a later restore would keep
            // the window caption-less. A second `on` therefore retains
            // the first saved entry; the stored placement/style are
            // refreshed only while the window is still styled (e.g.
            // after an engine-side restyle of a windowed window).
            let already_stripped = style & (WS_CAPTION | WS_THICKFRAME) == 0;
            match states.iter_mut().find(|(key, _)| *key == handle.0) {
                Some((_, entry)) => {
                    if !already_stripped {
                        *entry = saved;
                    }
                }
                None => states.push((handle.0, saved)),
            }
        }
        let stripped = style & !(WS_CAPTION | WS_THICKFRAME);
        #[expect(
            clippy::cast_possible_wrap,
            reason = "stripped is the 32-bit GWL_STYLE DWORD read above; SetWindowLongPtrW consumes its low 32 bits through LONG_PTR"
        )]
        // SAFETY: `hwnd` is validated; the new style is the current
        // style read above with the caption/frame bits cleared. The
        // result is intentionally unchecked (best effort): the
        // `SetWindowPos` below decides success, and a failure there
        // rolls the style back.
        let _ = unsafe { SetWindowLongPtrW(hwnd, GWL_STYLE, stripped as isize) };
        // SAFETY: `hwnd` is validated; the rectangle is the checked
        // monitor rect (positive spans above, sizes clamped via
        // `try_from`), and a null insert-after handle is valid with
        // `SWP_FRAMECHANGED`.
        let moved = unsafe {
            SetWindowPos(
                hwnd,
                core::ptr::null_mut(),
                rect.left,
                rect.top,
                i32::try_from(width).unwrap_or(i32::MAX),
                i32::try_from(height).unwrap_or(i32::MAX),
                SWP_FRAMECHANGED,
            )
        };
        if moved == 0 {
            // Best effort: put the frame back so the window is not left
            // caption-less but unpositioned.
            // SAFETY: `hwnd` is validated; restores the exact style
            // read above before the move was attempted.
            #[expect(
                clippy::cast_possible_wrap,
                reason = "style is the 32-bit GWL_STYLE DWORD read above; SetWindowLongPtrW consumes its low 32 bits through LONG_PTR"
            )]
            let _ = unsafe { SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize) };
            return false;
        }
        true
    }

    /// Restores a previously saved style and placement.
    fn set_borderless_off(handle: &GuestWindowHandle, hwnd: HWND) -> bool {
        let saved = {
            let states = saved_lock();
            states
                .iter()
                .find(|(key, _)| *key == handle.0)
                .map(|(_, state)| *state)
        };
        let Some(saved) = saved else {
            return false;
        };
        // SAFETY: the caller (`set_borderless`) rejected null handles,
        // and `saved.style` is the style saved for this window when
        // borderless was turned on. Unchecked best effort: the
        // placement restore below decides success.
        #[expect(
            clippy::cast_possible_wrap,
            reason = "saved.style is the 32-bit GWL_STYLE DWORD saved when borderless was turned on"
        )]
        let _ = unsafe { SetWindowLongPtrW(hwnd, GWL_STYLE, saved.style as isize) };
        let placement = WINDOWPLACEMENT {
            length: u32::try_from(core::mem::size_of::<WINDOWPLACEMENT>()).unwrap_or(0),
            flags: saved.flags,
            showCmd: saved.show_cmd,
            ptMinPosition: saved.min_position,
            ptMaxPosition: saved.max_position,
            rcNormalPosition: saved.normal_position,
        };
        // SAFETY: `hwnd` is validated as above; `placement` is fully
        // initialised from the saved state with `length` set, as the
        // API requires.
        if unsafe { SetWindowPlacement(hwnd, &placement) } == 0 {
            return false;
        }
        forget_saved(handle.0);
        true
    }

    /// `GWL_STYLE` bitmask via `GetWindowLongPtrW`. Test-only (see the
    /// outer `window_style`).
    #[cfg(test)]
    pub(super) fn window_style(handle: &GuestWindowHandle) -> Option<u32> {
        if handle.0 == 0 {
            return None;
        }
        // SAFETY: `handle.0 != 0` was checked just above, and
        // `hwnd_of` converts it to the `HWND` the API expects.
        let raw = unsafe { GetWindowLongPtrW(hwnd_of(handle), GWL_STYLE) };
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "GWL_STYLE is a 32-bit DWORD mask returned in LONG_PTR; its low 32 bits are the window style"
        )]
        let style = raw as u32;
        Some(style)
    }

    /// Client-area size via `GetClientRect`.
    pub(super) fn client_size(handle: &GuestWindowHandle) -> Option<(u32, u32)> {
        if handle.0 == 0 {
            return None;
        }
        let mut rect = RECT::default();
        // SAFETY: `handle.0 != 0` was checked just above; `rect` is
        // a valid mutable `RECT` for the call to fill.
        if unsafe { GetClientRect(hwnd_of(handle), &mut rect) } == 0 {
            return None;
        }
        let width = positive_span(rect.left, rect.right)?;
        let height = positive_span(rect.top, rect.bottom)?;
        Some((width, height))
    }

    /// Aspect-preserving resize; see the public wrapper.
    pub(super) fn resize_preserving_aspect(
        handle: &GuestWindowHandle,
        guest_w: u32,
        guest_h: u32,
    ) -> bool {
        if handle.0 == 0 || guest_w == 0 || guest_h == 0 {
            return false;
        }
        let hwnd = hwnd_of(handle);
        let mut outer = RECT::default();
        // SAFETY: `handle.0 != 0` and the guest dimensions were
        // checked above; `outer` is a valid mutable `RECT`.
        if unsafe { GetWindowRect(hwnd, &mut outer) } == 0 {
            return false;
        }
        let mut client = RECT::default();
        // SAFETY: same validated handle as above; `client` is a
        // valid mutable `RECT` for this call.
        if unsafe { GetClientRect(hwnd, &mut client) } == 0 {
            return false;
        }
        let (Some(outer_w), Some(outer_h)) = (
            positive_span(outer.left, outer.right),
            positive_span(outer.top, outer.bottom),
        ) else {
            return false;
        };
        let (Some(client_w), Some(client_h)) = (
            positive_span(client.left, client.right),
            positive_span(client.top, client.bottom),
        ) else {
            return false;
        };
        let (new_w, new_h) = crate::guest_window::corrected_outer_size(
            client_w, client_h, outer_w, outer_h, guest_w, guest_h,
        );
        // SAFETY: `hwnd` is validated; the sizes come from positive
        // spans via `corrected_outer_size` (clamped via `try_from`),
        // the coordinates are unused under `SWP_NOMOVE`, and a null
        // insert-after handle is valid with `SWP_NOZORDER`.
        let moved = unsafe {
            SetWindowPos(
                hwnd,
                core::ptr::null_mut(),
                0,
                0,
                i32::try_from(new_w).unwrap_or(i32::MAX),
                i32::try_from(new_h).unwrap_or(i32::MAX),
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        moved != 0
    }

    /// Converts a Win32 `RECT` to the platform-neutral [`WindowRect`].
    fn to_window_rect(rect: RECT) -> WindowRect {
        WindowRect {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        }
    }

    /// The owning pid of `hwnd` (0 when the OS reports none).
    fn window_pid(hwnd: HWND) -> u32 {
        let mut pid: u32 = 0;
        // SAFETY: `hwnd` is a validated non-null handle at every call
        // site; `&mut pid` is a valid out-pointer for the call.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        pid
    }

    /// A `GWL_*` style mask of `hwnd` (low 32 bits of the `LONG_PTR`).
    fn style_mask(hwnd: HWND, index: i32) -> u32 {
        // SAFETY: `hwnd` is validated at every call site; reading a
        // style index needs no other pointer.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "GWL_STYLE/GWL_EXSTYLE are 32-bit DWORD masks returned in LONG_PTR; their low 32 bits are the style"
        )]
        let raw = unsafe { GetWindowLongPtrW(hwnd, index) } as u32;
        raw
    }

    /// Writes a `GWL_*` style mask (best effort; the caller's
    /// `SetWindowPos`/placement decides success, mirroring `set_borderless`).
    fn set_style_mask(hwnd: HWND, index: i32, value: u32) {
        #[expect(
            clippy::cast_possible_wrap,
            reason = "value is a 32-bit DWORD style mask; SetWindowLongPtrW consumes its low 32 bits through LONG_PTR"
        )]
        // SAFETY: `hwnd` is validated at every call site; the value is a
        // style mask read from this same window (or the same mask with
        // frame bits cleared/set), as `set_borderless` does.
        let _ = unsafe { SetWindowLongPtrW(hwnd, index, value as isize) };
    }

    /// The window's placement, or `None` when the OS refuses.
    fn placement_of(hwnd: HWND) -> Option<WINDOWPLACEMENT> {
        let mut placement = WINDOWPLACEMENT {
            length: u32::try_from(core::mem::size_of::<WINDOWPLACEMENT>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: `hwnd` is validated; `placement` is a valid
        // WINDOWPLACEMENT with `length` set before the call, as required.
        if unsafe { GetWindowPlacement(hwnd, &mut placement) } == 0 {
            return None;
        }
        Some(placement)
    }

    /// `(monitor rect, work rect)` of the monitor nearest `hwnd`.
    fn monitor_rects(hwnd: HWND) -> Option<(RECT, RECT)> {
        // SAFETY: `hwnd` is validated; MONITOR_DEFAULTTONEAREST covers
        // every window, and the possibly-null result is checked.
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        if monitor.is_null() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: u32::try_from(core::mem::size_of::<MONITORINFO>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: `monitor` was checked non-null just above; `info` is a
        // valid MONITORINFO with `cbSize` set to its size before the call.
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return None;
        }
        Some((info.rcMonitor, info.rcWork))
    }

    /// Screen rect of `hwnd` via `GetWindowRect`.
    fn window_rect_of(hwnd: HWND) -> Option<WindowRect> {
        let mut rect = RECT::default();
        // SAFETY: `hwnd` is validated; `rect` is a valid mutable RECT.
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return None;
        }
        Some(to_window_rect(rect))
    }

    /// The fullscreen-relevant projection of a saved entry.
    fn saved_pure(state: &SavedState) -> SavedFullscreenState {
        SavedFullscreenState {
            pid: state.pid,
            style: state.style,
            ex_style: state.ex_style,
            was_fullscreen: state.was_fullscreen,
            fullscreen_rect: to_window_rect(state.fullscreen_rect),
        }
    }

    /// The saved entry for `raw`, when present.
    fn saved_entry(raw: usize) -> Option<SavedState> {
        saved_lock()
            .iter()
            .find(|(key, _)| *key == raw)
            .map(|(_, state)| *state)
    }

    /// Screen rectangle of the window; see the public wrapper.
    pub(super) fn window_rect(handle: &GuestWindowHandle) -> Option<WindowRect> {
        if handle.0 == 0 {
            return None;
        }
        window_rect_of(hwnd_of(handle))
    }

    /// Whether the window is the foreground window; see the public wrapper.
    pub(super) fn window_is_foreground(handle: &GuestWindowHandle) -> bool {
        if handle.0 == 0 {
            return false;
        }
        // SAFETY: `handle.0 != 0` was checked just above; comparing the
        // foreground handle needs no other pointer.
        unsafe { GetForegroundWindow() == hwnd_of(handle) }
    }

    /// Whether the window reads as borderless fullscreen; see the public
    /// wrapper. A minimised window is judged by its placement rectangle
    /// (workspace-adjusted), never by restoring it — this check has no
    /// side effects.
    pub(super) fn is_fullscreen(handle: &GuestWindowHandle) -> bool {
        if handle.0 == 0 {
            return false;
        }
        let hwnd = hwnd_of(handle);
        let Some((monitor, work)) = monitor_rects(hwnd) else {
            return false;
        };
        let style = style_mask(hwnd, GWL_STYLE);
        // SAFETY: `hwnd` is validated; `IsIconic` only queries it.
        let rect = if unsafe { IsIconic(hwnd) } != 0 {
            placement_of(hwnd).map(|placement| {
                minimized_rect_for_detection(
                    to_window_rect(placement.rcNormalPosition),
                    style_mask(hwnd, GWL_EXSTYLE),
                    to_window_rect(monitor),
                    to_window_rect(work),
                )
            })
        } else {
            window_rect_of(hwnd)
        };
        rect.is_some_and(|rect| is_borderless_fullscreen_rect(style, rect, to_window_rect(monitor)))
    }

    /// Toggles borderless fullscreen; see the public wrapper.
    pub(super) fn toggle_fullscreen(
        handle: &GuestWindowHandle,
    ) -> Result<bool, crate::fullscreen::FullscreenError> {
        use crate::fullscreen::FullscreenError;

        if handle.is_null() {
            return Err(FullscreenError::NoWindow);
        }
        // Prune-on-use, like `set_borderless`: a saved entry for a window
        // that has since been destroyed is stale (its HWND may be
        // recycled).
        // SAFETY: the handle was checked non-null above; `IsWindow`
        // only queries the value (0 for an invalid handle).
        if has_saved(handle.0) && unsafe { IsWindow(handle.0 as HWND) } == 0 {
            forget_saved(handle.0);
        }
        let hwnd = hwnd_of(handle);
        let pid = window_pid(hwnd);
        if pid == 0 {
            return Err(FullscreenError::Failed(String::from(
                "guest window has no owning process",
            )));
        }
        // A minimised window is restored first so every rect/style read
        // below is the live one (the Go toggle does the same).
        // SAFETY: `hwnd` is validated; `ShowWindow` on a live window
        // with a constant command needs no other pointer, and its
        // result (previous visibility) is not needed — the iconic
        // re-check below decides.
        if unsafe { IsIconic(hwnd) } != 0 {
            unsafe {
                ShowWindow(hwnd, SW_RESTORE);
            }
            // SAFETY: same validated handle; querying iconic state only.
            if unsafe { IsIconic(hwnd) } != 0 {
                return Err(FullscreenError::Failed(String::from(
                    "could not restore the minimised guest window",
                )));
            }
        }
        let Some((monitor, work)) = monitor_rects(hwnd) else {
            return Err(FullscreenError::Failed(String::from(
                "no monitor for the guest window",
            )));
        };
        let style = style_mask(hwnd, GWL_STYLE);
        let ex_style = style_mask(hwnd, GWL_EXSTYLE);
        let Some(rect) = window_rect_of(hwnd) else {
            return Err(FullscreenError::Failed(String::from(
                "could not read the guest window rectangle",
            )));
        };
        let fact = is_borderless_fullscreen_rect(style, rect, to_window_rect(monitor));
        if fact {
            exit_fullscreen(handle, hwnd, pid, style, ex_style, work)?;
        } else {
            enter_fullscreen(handle, hwnd, pid, style, ex_style, monitor)?;
        }
        // Report the fact, re-read: an engine window may resist the move
        // (or re-enter fullscreen itself), and callers set their applied
        // flag from this, never from the request.
        Ok(is_fullscreen(handle))
    }

    /// Moves the window onto its monitor with the frame bits stripped,
    /// saving the windowed state first (see [`fullscreen_state_on_enter`]).
    fn enter_fullscreen(
        handle: &GuestWindowHandle,
        hwnd: HWND,
        pid: u32,
        style: u32,
        ex_style: u32,
        monitor: RECT,
    ) -> Result<(), crate::fullscreen::FullscreenError> {
        use crate::fullscreen::FullscreenError;

        let fail = |reason: &str| FullscreenError::Failed(String::from(reason));
        let Some(placement) = placement_of(hwnd) else {
            return Err(fail("could not read the guest window placement"));
        };
        let (Some(width), Some(height)) = (
            positive_span(monitor.left, monitor.right),
            positive_span(monitor.top, monitor.bottom),
        ) else {
            return Err(fail("the guest window's monitor has no area"));
        };
        let current = SavedFullscreenState {
            pid,
            style,
            ex_style,
            // The caller enters only when the fact check is false.
            was_fullscreen: false,
            fullscreen_rect: to_window_rect(monitor),
        };
        let gathered = SavedState {
            pid,
            style,
            ex_style,
            flags: placement.flags,
            show_cmd: placement.showCmd,
            min_position: placement.ptMinPosition,
            max_position: placement.ptMaxPosition,
            normal_position: placement.rcNormalPosition,
            fullscreen_rect: monitor,
            was_fullscreen: false,
        };
        {
            let mut states = saved_lock();
            let existing_raw = states
                .iter()
                .find(|(key, _)| *key == handle.0)
                .map(|(_, state)| *state);
            let decision = fullscreen_state_on_enter(existing_raw.map(|s| saved_pure(&s)), current);
            // The decision above keeps the existing entry exactly when
            // it is the same pid gathered windowed (then only its
            // fullscreen rect refreshes below, mirroring the pure rule);
            // the gathered state is stored in every other case.
            let keep_existing = existing_raw
                .is_some_and(|existing| existing.pid == pid && !existing.was_fullscreen)
                && decision.pid == pid;
            let to_store = match existing_raw {
                Some(existing) if keep_existing => SavedState {
                    fullscreen_rect: monitor,
                    ..existing
                },
                _ => gathered,
            };
            match states.iter_mut().find(|(key, _)| *key == handle.0) {
                Some((_, entry)) => *entry = to_store,
                None => states.push((handle.0, to_store)),
            }
        }
        set_style_mask(hwnd, GWL_STYLE, style & !WINDOW_FRAME_STYLES);
        set_style_mask(hwnd, GWL_EXSTYLE, ex_style & !WINDOW_FRAME_EX_STYLES);
        // SAFETY: `hwnd` is validated; the rectangle is the checked
        // monitor rect (positive spans above), and a null insert-after
        // handle is valid with `SWP_FRAMECHANGED`.
        let moved = unsafe {
            SetWindowPos(
                hwnd,
                core::ptr::null_mut(),
                monitor.left,
                monitor.top,
                i32::try_from(width).unwrap_or(i32::MAX),
                i32::try_from(height).unwrap_or(i32::MAX),
                SWP_FRAMECHANGED | SWP_NOOWNERZORDER,
            )
        };
        if moved == 0 {
            // Roll back to the pre-enter state, best effort (the Go
            // toggle's rollback): styles plus placement.
            set_style_mask(hwnd, GWL_STYLE, style);
            set_style_mask(hwnd, GWL_EXSTYLE, ex_style);
            // SAFETY: `placement` was read from this window above and
            // is fully initialised with `length` set, as required.
            let _ = unsafe { SetWindowPlacement(hwnd, &placement) };
            forget_saved(handle.0);
            return Err(fail("could not move the guest window onto its monitor"));
        }
        Ok(())
    }

    /// Leaves fullscreen: restores the saved windowed state when one was
    /// gathered windowed for this pid, otherwise returns the frame style
    /// at the fallback rect (the window was fullscreened by another
    /// actor; there is no placement of ours to restore).
    fn exit_fullscreen(
        handle: &GuestWindowHandle,
        hwnd: HWND,
        pid: u32,
        style: u32,
        ex_style: u32,
        work: RECT,
    ) -> Result<(), crate::fullscreen::FullscreenError> {
        use crate::fullscreen::FullscreenError;

        let fail = |reason: &str| FullscreenError::Failed(String::from(reason));
        let saved = saved_entry(handle.0).filter(|state| state.pid == pid);
        let restore_saved = saved
            .as_ref()
            .is_some_and(|state| fullscreen_exit_restores_saved(Some(saved_pure(state))));
        if restore_saved {
            let Some(saved) = saved else {
                return Err(fail("saved window state vanished"));
            };
            set_style_mask(hwnd, GWL_STYLE, saved.style);
            set_style_mask(hwnd, GWL_EXSTYLE, saved.ex_style);
            let placement = WINDOWPLACEMENT {
                length: u32::try_from(core::mem::size_of::<WINDOWPLACEMENT>()).unwrap_or(0),
                flags: saved.flags,
                showCmd: saved.show_cmd,
                ptMinPosition: saved.min_position,
                ptMaxPosition: saved.max_position,
                rcNormalPosition: saved.normal_position,
            };
            // SAFETY: `hwnd` is validated; `placement` is fully
            // initialised from the saved state with `length` set.
            if unsafe { SetWindowPlacement(hwnd, &placement) } == 0 {
                set_style_mask(hwnd, GWL_STYLE, style);
                set_style_mask(hwnd, GWL_EXSTYLE, ex_style);
                return Err(fail("could not restore the saved window placement"));
            }
            // SAFETY: `hwnd` is validated; a no-move/no-size pos with a
            // null insert-after handle only refreshes the frame.
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    core::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
                )
            };
            forget_saved(handle.0);
            return Ok(());
        }
        // No (usable) saved state: frame style back on, fallback rect.
        const WS_VISIBLE: u32 = 0x1000_0000;
        let fallback = fullscreen_fallback_rect(to_window_rect(work));
        set_style_mask(hwnd, GWL_STYLE, style | WINDOW_FRAME_STYLES | WS_VISIBLE);
        // SAFETY: `hwnd` is validated; the fallback spans come from
        // `fullscreen_fallback_rect` (clamped inside the work area).
        let moved = unsafe {
            SetWindowPos(
                hwnd,
                core::ptr::null_mut(),
                fallback.left,
                fallback.top,
                fallback.width(),
                fallback.height(),
                SWP_FRAMECHANGED | SWP_NOOWNERZORDER,
            )
        };
        if moved == 0 {
            set_style_mask(hwnd, GWL_STYLE, style);
            return Err(fail("could not move the guest window off fullscreen"));
        }
        forget_saved(handle.0);
        Ok(())
    }
}

/// Linux/X11 implementation via `x11rb` (pure-Rust X11 protocol; no C
/// dependencies, no subprocesses). Each operation opens a fresh
/// connection to `$DISPLAY`, performs its requests, and drops the
/// connection — the handle stays an opaque integer and no connection
/// state survives between calls. Every failure (no display,
/// unreachable server, missing property, X11 error) degrades to the
/// documented stub answers; these helpers never panic.
#[cfg(target_os = "linux")]
mod linux_impl {
    use std::collections::VecDeque;
    use std::sync::{Mutex, MutexGuard};

    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::ConnectionExt as _;
    use x11rb::protocol::xproto::{AtomEnum, ConfigureWindowAux, MapState, PropMode, WindowClass};
    use x11rb::rust_connection::RustConnection;

    use crate::guest_window::{
        GuestWindowHandle, corrected_outer_size, encode_motif_hints, geometry_size, motif_hints,
        select_largest, select_window_by_pid,
    };

    /// Opens a connection via `$DISPLAY` and returns it with the
    /// default screen's root window. `None` when no display is
    /// reachable or the setup has no such root.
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

    /// Reads a format-32 property of `window` as a list of values.
    /// `None` when the property is absent, has another format, or the
    /// request fails. `long_length` is in 4-byte units.
    fn property32(
        conn: &RustConnection,
        window: u32,
        property: u32,
        type_: u32,
        long_length: u32,
    ) -> Option<Vec<u32>> {
        let reply = conn
            .get_property(false, window, property, type_, 0, long_length)
            .ok()?
            .reply()
            .ok()?;
        reply.value32().map(Iterator::collect)
    }

    /// The handle's XID, or `None` for a null/unrepresentable handle.
    fn window_id(handle: &GuestWindowHandle) -> Option<u32> {
        if handle.is_null() {
            return None;
        }
        u32::try_from(handle.0).ok()
    }

    /// Maximum tree depth below the root inspected by the no-window-manager
    /// fallback (root itself is depth 0).
    const TREE_MAX_DEPTH: usize = 4;

    /// Maximum number of windows the fallback walk inspects, so a hostile
    /// or pathological tree cannot stall the discovery loop.
    const TREE_MAX_WINDOWS: usize = 4096;

    /// Finds a guest window by owner pid; see the public wrapper.
    ///
    /// Fast path: the largest visible `_NET_CLIENT_LIST` window owned
    /// by `pid` (present under any EWMH window manager), mirroring the
    /// Windows strategy. Fallback: a bounded walk of the X tree for
    /// mapped `InputOutput` windows owned by `pid`, choosing the
    /// largest visible one (bare Xvfb/WSLg have no client list at
    /// all).
    pub(super) fn find_guest_window(pid: u32) -> Option<GuestWindowHandle> {
        if pid == 0 {
            return None;
        }
        let (conn, root) = connect()?;
        let wm_pid = intern(&conn, b"_NET_WM_PID")?;
        let window = find_in_client_list(&conn, root, wm_pid, pid)
            .or_else(|| find_in_tree(&conn, root, wm_pid, pid))?;
        Some(GuestWindowHandle::from_raw(usize::try_from(window).ok()?))
    }

    /// Fast path: largest visible `_NET_CLIENT_LIST` window whose
    /// `_NET_WM_PID` is `pid`, mirroring the Windows strategy. The
    /// list is absent without an EWMH window manager, and `None` is
    /// returned when no pid-matching window is visible so the tree
    /// fallback gets its turn.
    fn find_in_client_list(conn: &RustConnection, root: u32, wm_pid: u32, pid: u32) -> Option<u32> {
        let client_list = intern(conn, b"_NET_CLIENT_LIST")?;
        // 4096 dwords = 16384 client windows — far beyond any real
        // session, and the read is a single local round-trip.
        let windows = property32(conn, root, client_list, u32::from(AtomEnum::WINDOW), 4096)?;
        let mut candidates: Vec<(u32, Option<u32>)> = Vec::with_capacity(windows.len());
        for window in windows {
            let owner = property32(conn, window, wm_pid, u32::from(AtomEnum::CARDINAL), 1)
                .and_then(|values| values.first().copied());
            candidates.push((window, owner));
        }
        // No pid match at all -> let the tree fallback run.
        select_window_by_pid(&candidates, pid)?;
        let mut visible: Vec<(u32, u64)> = Vec::new();
        for (window, owner) in &candidates {
            if *owner != Some(pid) {
                continue;
            }
            if let Some(area) = visible_pid_window_area(conn, *window, wm_pid, pid) {
                visible.push((*window, area));
            }
        }
        select_largest(&visible)
    }

    /// Fallback without a window manager: breadth-first walk of the X tree
    /// from the root, bounded by depth and inspected-window count, skipping
    /// unmapped and `InputOnly` windows. Every visible `InputOutput` window
    /// whose `_NET_WM_PID` is `pid` becomes a candidate; the largest client
    /// area wins (ties keep the first found), mirroring the Windows
    /// largest-visible strategy.
    fn find_in_tree(conn: &RustConnection, root: u32, wm_pid: u32, pid: u32) -> Option<u32> {
        let mut queue: VecDeque<(u32, usize)> = VecDeque::new();
        queue.push_back((root, 0));
        let mut inspected = 0usize;
        let mut candidates: Vec<(u32, u64)> = Vec::new();
        while let Some((parent, depth)) = queue.pop_front() {
            if depth >= TREE_MAX_DEPTH {
                continue;
            }
            let Ok(cookie) = conn.query_tree(parent) else {
                continue;
            };
            let Ok(reply) = cookie.reply() else {
                continue;
            };
            for child in reply.children {
                inspected += 1;
                if inspected > TREE_MAX_WINDOWS {
                    return select_largest(&candidates);
                }
                if let Some(area) = visible_pid_window_area(conn, child, wm_pid, pid) {
                    candidates.push((child, area));
                }
                queue.push_back((child, depth + 1));
            }
        }
        select_largest(&candidates)
    }

    /// Client area of `window` when it is a mapped `InputOutput` window
    /// owned by `pid`; `None` for anything else (unmapped, `InputOnly`,
    /// another owner, zero area, or a failed request).
    fn visible_pid_window_area(
        conn: &RustConnection,
        window: u32,
        wm_pid: u32,
        pid: u32,
    ) -> Option<u64> {
        let attributes = conn.get_window_attributes(window).ok()?.reply().ok()?;
        if attributes.map_state != MapState::VIEWABLE
            || attributes.class != WindowClass::INPUT_OUTPUT
        {
            return None;
        }
        let owner = property32(conn, window, wm_pid, u32::from(AtomEnum::CARDINAL), 1)
            .and_then(|values| values.first().copied());
        if owner != Some(pid) {
            return None;
        }
        let geometry = conn.get_geometry(window).ok()?.reply().ok()?;
        let (width, height) = geometry_size(geometry.width, geometry.height)?;
        Some(u64::from(width) * u64::from(height))
    }

    /// Client size via `GetGeometry`; see the public wrapper.
    pub(super) fn client_size(handle: &GuestWindowHandle) -> Option<(u32, u32)> {
        let window = window_id(handle)?;
        let (conn, _root) = connect()?;
        let reply = conn.get_geometry(window).ok()?.reply().ok()?;
        geometry_size(reply.width, reply.height)
    }

    /// The original `_MOTIF_WM_HINTS` property of a window, saved on the
    /// first borderless "on" so "off" restores it exactly (the Linux
    /// mirror of the Windows saved-style table).
    #[derive(Clone)]
    enum SavedHints {
        /// The window had no `_MOTIF_WM_HINTS` property.
        Absent,
        /// The property's type atom, format, and raw value bytes.
        Present {
            /// Property type atom.
            type_: u32,
            /// Property format in bits (8, 16 or 32).
            format: u8,
            /// Raw property bytes exactly as the server returned them.
            value: Vec<u8>,
        },
    }

    /// Borderless state saved on the first "on": the original Motif
    /// hints plus the window's original `GetGeometry` rectangle
    /// `(x, y, width, height)` when it could be read (the Linux mirror
    /// of the Windows saved placement). `None` geometry means the
    /// read failed and borderless runs hints-only, best effort.
    #[derive(Clone)]
    struct SavedBorderless {
        /// Original `_MOTIF_WM_HINTS` property.
        hints: SavedHints,
        /// Original `(x, y, width, height)`, when readable.
        geometry: Option<(i16, i16, u16, u16)>,
    }

    /// Saved borderless state keyed by XID.
    static SAVED_BORDERLESS: Mutex<Vec<(u32, SavedBorderless)>> = Mutex::new(Vec::new());

    /// Locks the saved-state table, recovering from a poisoned lock: the
    /// operations under it are plain retain/find/push on a `Vec`.
    fn saved_lock() -> MutexGuard<'static, Vec<(u32, SavedBorderless)>> {
        SAVED_BORDERLESS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Drops the saved entry for `window`, when present.
    fn forget_saved(window: u32) {
        saved_lock().retain(|(key, _)| *key != window);
    }

    /// A clone of the saved entry for `window`, when present.
    fn saved_for(window: u32) -> Option<SavedBorderless> {
        saved_lock()
            .iter()
            .find(|(key, _)| *key == window)
            .map(|(_, saved)| saved.clone())
    }

    /// `GetGeometry` of `window` as `(x, y, width, height)`; `None`
    /// when the request or reply fails.
    fn window_geometry(conn: &RustConnection, window: u32) -> Option<(i16, i16, u16, u16)> {
        let reply = conn.get_geometry(window).ok()?.reply().ok()?;
        Some((reply.x, reply.y, reply.width, reply.height))
    }

    /// `ConfigureWindow` to the given rectangle, checking the request.
    fn configure_geometry(
        conn: &RustConnection,
        window: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    ) -> bool {
        let cookie = match conn.configure_window(
            window,
            &ConfigureWindowAux {
                x: Some(i32::from(x)),
                y: Some(i32::from(y)),
                width: Some(u32::from(width)),
                height: Some(u32::from(height)),
                ..Default::default()
            },
        ) {
            Ok(cookie) => cookie,
            Err(_) => return false,
        };
        if conn.flush().is_err() {
            return false;
        }
        cookie.check().is_ok()
    }

    /// Whether an entry exists for `window`.
    fn has_saved(window: u32) -> bool {
        saved_lock().iter().any(|(key, _)| *key == window)
    }

    /// Forgets any saved borderless state for `handle`; see the public
    /// wrapper. The saved fullscreen entry goes with it (the app
    /// restores an applied fullscreen before forgetting, so a dropped
    /// entry here is one whose window is gone or already restored).
    pub(super) fn forget_saved_window_style(handle: &GuestWindowHandle) {
        if let Some(window) = window_id(handle) {
            forget_saved(window);
            fs_forget_saved(window);
        }
    }

    /// Reads `_MOTIF_WM_HINTS` exactly as stored for a later
    /// byte-identical restore; a missing property is remembered as
    /// [`SavedHints::Absent`].
    fn read_hints(conn: &RustConnection, window: u32, atom: u32) -> SavedHints {
        // 64 32-bit units is far beyond the defined five-word hint, so a
        // nonstandard longer value is still restored in full.
        let reply = conn
            .get_property(false, window, atom, u32::from(AtomEnum::ANY), 0, 64)
            .ok()
            .and_then(|cookie| cookie.reply().ok());
        match reply {
            Some(reply) if reply.format != 0 => SavedHints::Present {
                type_: reply.type_,
                format: reply.format,
                value: reply.value,
            },
            _ => SavedHints::Absent,
        }
    }

    /// Writes a property from raw bytes, checking the request succeeded.
    /// `data_len` is in units of `format` bits, per the X11 request.
    fn write_property(
        conn: &RustConnection,
        window: u32,
        property: u32,
        type_: u32,
        format: u8,
        value: &[u8],
    ) -> bool {
        let unit = usize::from(format) / 8;
        let data_len =
            u32::try_from(value.len().checked_div(unit).unwrap_or(0)).unwrap_or(u32::MAX);
        let cookie = match conn.change_property(
            PropMode::REPLACE,
            window,
            property,
            type_,
            format,
            data_len,
            value,
        ) {
            Ok(cookie) => cookie,
            Err(_) => return false,
        };
        if conn.flush().is_err() {
            return false;
        }
        cookie.check().is_ok()
    }

    /// Writes the Motif hints quintuple as a format-32 property.
    fn write_hints(conn: &RustConnection, window: u32, atom: u32, hints: &[u32; 5]) -> bool {
        write_property(conn, window, atom, atom, 32, &encode_motif_hints(hints))
    }

    /// Restores the saved hints exactly, or deletes the property when it
    /// was absent originally.
    fn restore_hints(conn: &RustConnection, window: u32, atom: u32, saved: &SavedHints) -> bool {
        match saved {
            SavedHints::Absent => {
                let cookie = match conn.delete_property(window, atom) {
                    Ok(cookie) => cookie,
                    Err(_) => return false,
                };
                if conn.flush().is_err() {
                    return false;
                }
                cookie.check().is_ok()
            }
            SavedHints::Present {
                type_,
                format,
                value,
            } => write_property(conn, window, atom, *type_, *format, value),
        }
    }

    /// Saves the original `_MOTIF_WM_HINTS` (and geometry, when
    /// readable) on the first "on", moves the window onto the root
    /// rectangle, and restores both on "off"; see the public wrapper.
    pub(super) fn set_borderless(handle: &GuestWindowHandle, on: bool) -> bool {
        let Some(window) = window_id(handle) else {
            return false;
        };
        let Some((conn, root)) = connect() else {
            return false;
        };
        let Some(atom) = intern(&conn, b"_MOTIF_WM_HINTS") else {
            return false;
        };
        if on {
            // First "on" only: a second one while already borderless must
            // not save the borderless hint (or the root-filled geometry)
            // as the original (same guard as the Windows saved style).
            if !has_saved(window) {
                let hints = read_hints(&conn, window, atom);
                // Best effort: an unreadable geometry saves `None` and
                // borderless proceeds hints-only.
                let geometry = window_geometry(&conn, window);
                saved_lock().push((window, SavedBorderless { hints, geometry }));
            }
            if !write_hints(&conn, window, atom, &motif_hints(true)) {
                return false;
            }
            // Parity with Windows' monitor fill: move onto the root
            // window's full rectangle. Best effort: an unreadable or
            // degenerate root geometry leaves the hints-only effect.
            let Some((_, _, root_w, root_h)) = window_geometry(&conn, root) else {
                return true;
            };
            if root_w == 0 || root_h == 0 {
                return true;
            }
            configure_geometry(&conn, window, 0, 0, root_w, root_h)
        } else {
            match saved_for(window) {
                Some(saved) => {
                    let hints_restored = restore_hints(&conn, window, atom, &saved.hints);
                    // Restore the saved geometry when one was saved;
                    // hints-only when the first "on" could not read it.
                    let geometry_restored = match saved.geometry {
                        Some((x, y, width, height)) => {
                            configure_geometry(&conn, window, x, y, width, height)
                        }
                        None => true,
                    };
                    let restored = hints_restored && geometry_restored;
                    if restored {
                        forget_saved(window);
                    }
                    restored
                }
                // Nothing saved: keep the generic decorated hint.
                None => write_hints(&conn, window, atom, &motif_hints(false)),
            }
        }
    }

    /// Aspect-preserving resize; see the public wrapper.
    pub(super) fn resize_preserving_aspect(
        handle: &GuestWindowHandle,
        guest_w: u32,
        guest_h: u32,
    ) -> bool {
        if guest_w == 0 || guest_h == 0 {
            return false;
        }
        let Some(window) = window_id(handle) else {
            return false;
        };
        let Some((conn, _root)) = connect() else {
            return false;
        };
        let reply = match conn.get_geometry(window) {
            Ok(cookie) => match cookie.reply() {
                Ok(reply) => reply,
                Err(_) => return false,
            },
            Err(_) => return false,
        };
        let Some((client_w, client_h)) = geometry_size(reply.width, reply.height) else {
            return false;
        };
        // `ConfigureWindow` sizes the client window itself; the
        // window-manager frame is a separate parent window. Passing
        // outer == client makes the frame term zero, leaving exactly
        // the aspect-corrected client size.
        let (new_w, new_h) =
            corrected_outer_size(client_w, client_h, client_w, client_h, guest_w, guest_h);
        let cookie = match conn.configure_window(
            window,
            &ConfigureWindowAux {
                width: Some(new_w),
                height: Some(new_h),
                ..Default::default()
            },
        ) {
            Ok(cookie) => cookie,
            Err(_) => return false,
        };
        if conn.flush().is_err() {
            return false;
        }
        cookie.check().is_ok()
    }

    /// Clamps an i32 coordinate into the i16 range `ConfigureWindow`
    /// carries (real monitor origins are far inside it).
    fn clamp_i16(value: i32) -> i16 {
        i16::try_from(value).unwrap_or(if value < 0 { i16::MIN } else { i16::MAX })
    }

    /// Clamps a u32 span into the u16 range `ConfigureWindow` carries.
    fn clamp_u16(value: u32) -> u16 {
        u16::try_from(value).unwrap_or(u16::MAX)
    }

    /// Saved fullscreen state (original hints + geometry) keyed by XID,
    /// separate from the borderless table so either mode can restore
    /// without the other's entry.
    static SAVED_FULLSCREEN: Mutex<Vec<(u32, SavedBorderless)>> = Mutex::new(Vec::new());

    /// Locks the fullscreen saved-state table, recovering from a
    /// poisoned lock like the borderless one.
    fn fullscreen_saved_lock() -> MutexGuard<'static, Vec<(u32, SavedBorderless)>> {
        SAVED_FULLSCREEN
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Drops the saved fullscreen entry for `window`, when present.
    fn fs_forget_saved(window: u32) {
        fullscreen_saved_lock().retain(|(key, _)| *key != window);
    }

    /// Whether an enter already saved state for `window`.
    fn fs_has_saved(window: u32) -> bool {
        fullscreen_saved_lock()
            .iter()
            .any(|(key, _)| *key == window)
    }

    /// A clone of the saved fullscreen entry for `window`, when present.
    fn fs_saved_for(window: u32) -> Option<SavedBorderless> {
        fullscreen_saved_lock()
            .iter()
            .find(|(key, _)| *key == window)
            .map(|(_, saved)| saved.clone())
    }

    /// Screen rectangle via `GetGeometry`; see the public wrapper.
    pub(super) fn window_rect(handle: &GuestWindowHandle) -> Option<crate::fullscreen::WindowRect> {
        let window = window_id(handle)?;
        let (conn, _root) = connect()?;
        let (x, y, width, height) = window_geometry(&conn, window)?;
        Some(crate::fullscreen::WindowRect {
            left: i32::from(x),
            top: i32::from(y),
            right: i32::from(x) + i32::from(width),
            bottom: i32::from(y) + i32::from(height),
        })
    }

    /// Whether `_NET_WM_STATE` on `window` carries the fullscreen atom.
    fn wm_state_is_fullscreen(
        conn: &RustConnection,
        window: u32,
        state_atom: u32,
        fullscreen_atom: u32,
    ) -> bool {
        property32(conn, window, state_atom, u32::from(AtomEnum::ATOM), 32)
            .is_some_and(|values| values.contains(&fullscreen_atom))
    }

    /// Whether the window reads as fullscreen; see the public wrapper.
    pub(super) fn is_fullscreen(handle: &GuestWindowHandle) -> bool {
        let Some(window) = window_id(handle) else {
            return false;
        };
        let Some((conn, _root)) = connect() else {
            return false;
        };
        let (Some(state_atom), Some(fullscreen_atom)) = (
            intern(&conn, b"_NET_WM_STATE"),
            intern(&conn, b"_NET_WM_STATE_FULLSCREEN"),
        ) else {
            return false;
        };
        wm_state_is_fullscreen(&conn, window, state_atom, fullscreen_atom)
    }

    /// Whether `handle` holds the X input focus; see the public wrapper.
    /// `PointerRoot`/`None` focus never equals a window id here.
    pub(super) fn window_is_foreground(handle: &GuestWindowHandle) -> bool {
        let Some(window) = window_id(handle) else {
            return false;
        };
        let Some((conn, _root)) = connect() else {
            return false;
        };
        conn.get_input_focus()
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|reply| reply.focus == window)
    }

    /// Sends the EWMH `_NET_WM_STATE` client message (`action` 1 = add,
    /// 0 = remove) for the fullscreen atom to the root window. Best
    /// effort: the window manager decides whether to honour it.
    fn send_wm_state_fullscreen(
        conn: &RustConnection,
        root: u32,
        window: u32,
        state_atom: u32,
        fullscreen_atom: u32,
        add: bool,
    ) -> bool {
        use x11rb::protocol::xproto::{
            CLIENT_MESSAGE_EVENT, ClientMessageData, ClientMessageEvent, EventMask,
        };
        let event = ClientMessageEvent {
            response_type: CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window,
            type_: state_atom,
            data: ClientMessageData::from([u32::from(add), fullscreen_atom, 0, 0, 0]),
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

    /// Toggles fullscreen on X11; see the public wrapper.
    pub(super) fn toggle_fullscreen(
        handle: &GuestWindowHandle,
    ) -> Result<bool, crate::fullscreen::FullscreenError> {
        use crate::fullscreen::FullscreenError;

        let fail = |reason: &str| FullscreenError::Failed(String::from(reason));
        // Native Wayland (WAYLAND_DISPLAY without DISPLAY, the same rule
        // the app's discovery probe uses): no X11 window exists to
        // manipulate, and guessing would be dishonest.
        if std::env::var_os("WAYLAND_DISPLAY").is_some() && std::env::var_os("DISPLAY").is_none() {
            return Err(FullscreenError::Unsupported);
        }
        let Some(window) = window_id(handle) else {
            return Err(FullscreenError::NoWindow);
        };
        let Some((conn, root)) = connect() else {
            return Err(fail("no reachable X11 display"));
        };
        let (Some(state_atom), Some(fullscreen_atom), Some(hints_atom)) = (
            intern(&conn, b"_NET_WM_STATE"),
            intern(&conn, b"_NET_WM_STATE_FULLSCREEN"),
            intern(&conn, b"_MOTIF_WM_HINTS"),
        ) else {
            return Err(fail("could not intern the fullscreen atoms"));
        };
        let currently = wm_state_is_fullscreen(&conn, window, state_atom, fullscreen_atom);
        if currently {
            // Exit: ask the WM to drop fullscreen, restore the saved
            // hints/geometry when an enter saved them.
            let _ =
                send_wm_state_fullscreen(&conn, root, window, state_atom, fullscreen_atom, false);
            match fs_saved_for(window) {
                Some(saved) => {
                    let hints_restored = restore_hints(&conn, window, hints_atom, &saved.hints);
                    let geometry_restored = match saved.geometry {
                        Some((x, y, width, height)) => {
                            configure_geometry(&conn, window, x, y, width, height)
                        }
                        None => true,
                    };
                    if hints_restored && geometry_restored {
                        fs_forget_saved(window);
                        Ok(())
                    } else {
                        Err(fail("could not restore the windowed hints/geometry"))
                    }
                }
                None => {
                    // Fullscreened elsewhere: decorated hints back on,
                    // geometry left to the WM removing fullscreen.
                    let _ = write_hints(&conn, window, hints_atom, &motif_hints(false));
                    Ok(())
                }
            }?;
        } else {
            // Enter: save originals once, decorations off, move onto
            // the window's monitor, then ask the WM for fullscreen.
            if !fs_has_saved(window) {
                let hints = read_hints(&conn, window, hints_atom);
                let geometry = window_geometry(&conn, window);
                fullscreen_saved_lock().push((window, SavedBorderless { hints, geometry }));
            }
            if !write_hints(&conn, window, hints_atom, &motif_hints(true)) {
                return Err(fail("could not clear the window decorations"));
            }
            let geometry = window_geometry(&conn, window);
            let monitors = crate::monitors::enumerate_monitors();
            let target = geometry
                .and_then(|(x, y, width, height)| {
                    let rect = crate::fullscreen::WindowRect {
                        left: i32::from(x),
                        top: i32::from(y),
                        right: i32::from(x) + i32::from(width),
                        bottom: i32::from(y) + i32::from(height),
                    };
                    crate::fullscreen::monitor_for_rect(rect, &monitors)
                        .and_then(|index| monitors.get(index))
                        .map(|monitor| (monitor.x, monitor.y, monitor.width, monitor.height))
                })
                .or_else(|| {
                    window_geometry(&conn, root)
                        .map(|(_, _, width, height)| (0, 0, u32::from(width), u32::from(height)))
                });
            if let Some((x, y, width, height)) = target {
                let _ = configure_geometry(
                    &conn,
                    window,
                    clamp_i16(x),
                    clamp_i16(y),
                    clamp_u16(width),
                    clamp_u16(height),
                );
            }
            let _ =
                send_wm_state_fullscreen(&conn, root, window, state_atom, fullscreen_atom, true);
        }
        // Report the fact, re-read (the WM may have refused).
        Ok(wm_state_is_fullscreen(
            &conn,
            window,
            state_atom,
            fullscreen_atom,
        ))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Live probe against a real X11 server: connects via
        /// `$DISPLAY` (skips gracefully when unreachable), queries
        /// the root geometry, then exercises client size, pid lookup,
        /// the Motif hints round-trip (including byte-identical
        /// restore), and aspect resize on a tiny override-redirect
        /// window created for the probe. It is unmanaged, so no window
        /// manager can interfere, and it never appears in
        /// `_NET_CLIENT_LIST` under a window manager: the pid lookup
        /// exercises the bounded X-tree fallback.
        ///
        /// Ignored by default because it needs a live X server.
        /// Run explicitly:
        /// `cargo test -p reims-platform linux -- --ignored`
        #[test]
        #[ignore = "needs a live X11 server ($DISPLAY unset/unreachable skips); run with --ignored"]
        #[allow(
            clippy::expect_used,
            reason = "live probe asserts via expect, mirroring the Windows guest-window probe"
        )]
        fn x11_probe_connection_geometry_and_motif_hints() {
            use x11rb::COPY_DEPTH_FROM_PARENT;
            use x11rb::protocol::xproto::{CreateWindowAux, WindowClass};
            use x11rb::wrapper::ConnectionExt as _;

            use crate::guest_window::{
                client_size, find_guest_window, forget_saved_window_style,
                resize_preserving_aspect, set_borderless,
            };

            let Some((conn, root)) = connect() else {
                return;
            };
            let root_geometry = conn
                .get_geometry(root)
                .expect("root geometry request")
                .reply()
                .expect("root geometry reply");
            assert!(
                geometry_size(root_geometry.width, root_geometry.height).is_some(),
                "root window reports a non-zero geometry"
            );

            let window = conn.generate_id().expect("generate probe window id");
            let aux = CreateWindowAux {
                override_redirect: Some(true.into()),
                ..Default::default()
            };
            conn.create_window(
                COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                120,
                90,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &aux,
            )
            .expect("create probe window request")
            .check()
            .expect("create probe window");
            conn.map_window(window)
                .expect("map probe window request")
                .check()
                .expect("map probe window");
            let cleanup = |conn: &RustConnection, window: u32| {
                let _ = conn
                    .destroy_window(window)
                    .map(|cookie| cookie.ignore_error());
                let _ = conn.flush();
            };

            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let handle = GuestWindowHandle::from_raw(
                    usize::try_from(window).expect("window id fits usize"),
                );
                assert_eq!(client_size(&handle), Some((120, 90)), "created size");

                // Own the probe window through _NET_WM_PID so the pid
                // lookup can find it without a window manager.
                let pid = std::process::id();
                let wm_pid = intern(&conn, b"_NET_WM_PID").expect("wm pid atom");
                conn.change_property32(
                    PropMode::REPLACE,
                    window,
                    wm_pid,
                    AtomEnum::CARDINAL,
                    &[pid],
                )
                .expect("set probe pid request")
                .check()
                .expect("set probe pid");
                assert_eq!(
                    find_guest_window(pid),
                    Some(handle),
                    "pid lookup finds the probe window"
                );

                let atom = intern(&conn, b"_MOTIF_WM_HINTS").expect("motif atom");
                // A distinctive original: neither the borderless nor the
                // generic decorated hint, so an exact restore is provable.
                let original = [2u32, 0x1F, 0x1F, 0, 0];
                conn.change_property32(PropMode::REPLACE, window, atom, atom, &original)
                    .expect("seed motif hints request")
                    .check()
                    .expect("seed motif hints");
                let read_raw = || {
                    let reply = conn
                        .get_property(false, window, atom, u32::from(AtomEnum::ANY), 0, 64)
                        .expect("motif hints request")
                        .reply()
                        .expect("motif hints reply");
                    (reply.type_, reply.format, reply.value)
                };
                let before = read_raw();

                assert!(set_borderless(&handle, true), "borderless on");
                let hints = property32(&conn, window, atom, atom, 5)
                    .expect("motif hints readable after borderless on");
                assert_eq!(hints, motif_hints(true).to_vec(), "borderless hints");
                assert_eq!(
                    client_size(&handle),
                    Some((
                        u32::from(root_geometry.width),
                        u32::from(root_geometry.height)
                    )),
                    "borderless on fills the root geometry"
                );
                // A second "on" while already borderless must not save the
                // borderless hint (or the root-filled geometry) as the
                // original.
                assert!(set_borderless(&handle, true), "borderless on again");

                assert!(set_borderless(&handle, false), "borderless off restores");
                assert_eq!(
                    read_raw(),
                    before,
                    "motif hints byte-identical after on->off"
                );
                assert_eq!(
                    client_size(&handle),
                    Some((120, 90)),
                    "borderless off restores the saved geometry"
                );

                // Forgetting the saved entry makes "off" fall back to the
                // generic decorated hint instead of restoring.
                assert!(set_borderless(&handle, true), "borderless on once more");
                forget_saved_window_style(&handle);
                assert!(
                    set_borderless(&handle, false),
                    "borderless off without saved"
                );
                let hints = property32(&conn, window, atom, atom, 5)
                    .expect("motif hints readable after fallback off");
                assert_eq!(hints, motif_hints(false).to_vec(), "fallback hints");

                // Borderless "on" above moved the probe window onto the
                // root geometry, and forgetting the saved entry
                // intentionally dropped the geometry restore, so put
                // the probe window back at its created size directly
                // before the resize check below.
                assert!(
                    configure_geometry(&conn, window, 0, 0, 120, 90),
                    "probe geometry reset"
                );

                assert!(
                    resize_preserving_aspect(&handle, 800, 600),
                    "aspect resize runs"
                );
                let (width, height) = client_size(&handle).expect("size after resize");
                // 120px wide at 4:3 asks for 90px tall, clamped by
                // corrected_outer_size's 300px floor; an
                // override-redirect window has no frame to add back.
                assert_eq!((width, height), (120, 300), "resized geometry");
            }));
            cleanup(&conn, window);
            result.expect("x11 probe assertions");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{GuestWindowHandle, client_size, corrected_outer_size, find_guest_window};

    #[test]
    fn corrected_preserves_frame_and_aspect() {
        // Frame 16x39 around an 800x600 client; 16:9 guest -> height 450.
        assert_eq!(
            corrected_outer_size(800, 600, 816, 639, 1920, 1080),
            (816, 489)
        );
    }

    #[test]
    fn corrected_rounds_height() {
        // 801 * 1080 / 1920 = 450.5625 -> 451, plus a 39px frame.
        assert_eq!(
            corrected_outer_size(801, 600, 817, 639, 1920, 1080),
            (817, 490)
        );
        // Exact .5 rounds up: 1000 * 1 / 2 = 500 for a 2:1 guest at width
        // 1000, no frame.
        assert_eq!(
            corrected_outer_size(1000, 500, 1000, 500, 2, 1),
            (1000, 500)
        );
        assert_eq!(corrected_outer_size(801, 10, 801, 10, 2, 1), (801, 401));
    }

    #[test]
    fn corrected_clamps_client_height_to_minimum() {
        // 100px wide at 16:9 is 56px tall, clamped to the 300px minimum;
        // the 39px frame is added back below it.
        assert_eq!(
            corrected_outer_size(100, 100, 116, 139, 1920, 1080),
            (116, 339)
        );
    }

    #[test]
    fn corrected_degenerate_inputs() {
        // Zero guest dimensions leave the outer size unchanged.
        assert_eq!(
            corrected_outer_size(800, 600, 816, 639, 0, 1080),
            (816, 639)
        );
        assert_eq!(
            corrected_outer_size(800, 600, 816, 639, 1920, 0),
            (816, 639)
        );
        assert_eq!(corrected_outer_size(800, 600, 816, 639, 0, 0), (816, 639));
        // Outer smaller than client: frame saturates to zero.
        assert_eq!(
            corrected_outer_size(800, 600, 400, 300, 1920, 1080),
            (800, 450)
        );
        // Zero client width: target height still clamps to 300.
        assert_eq!(corrected_outer_size(0, 0, 16, 39, 1920, 1080), (16, 339));
        // All zero with a real guest size: frame is zero, height clamps.
        assert_eq!(corrected_outer_size(0, 0, 0, 0, 1920, 1080), (0, 300));
    }

    #[test]
    fn forget_saved_window_style_is_idempotent_for_unknown_handles() {
        // No entry exists for these handles (and off Windows there is no
        // table at all): forgetting must be a silent no-op, repeatedly.
        for raw in [0usize, 1, usize::MAX] {
            let handle = GuestWindowHandle::from_raw(raw);
            super::forget_saved_window_style(&handle);
            super::forget_saved_window_style(&handle);
            assert!(handle.is_null() == (raw == 0));
        }
    }

    #[test]
    fn select_window_by_pid_picks_first_match() {
        // (window id, owner pid); windows without a readable pid
        // never match, and the first match wins.
        let candidates = [
            (100, Some(7)),
            (200, None),
            (300, Some(4242)),
            (400, Some(4242)),
            (500, Some(9)),
        ];
        assert_eq!(
            super::select_window_by_pid(&candidates, 4242),
            Some(300),
            "first matching window wins"
        );
        assert_eq!(super::select_window_by_pid(&candidates, 7), Some(100));
        assert_eq!(
            super::select_window_by_pid(&candidates, 0),
            None,
            "pid 0 never matches"
        );
        assert_eq!(
            super::select_window_by_pid(&candidates, 9999),
            None,
            "no candidate owned by pid"
        );
        assert_eq!(
            super::select_window_by_pid(&[], 4242),
            None,
            "empty client list"
        );
        assert_eq!(
            super::select_window_by_pid(&[(1, None), (2, None)], 4242),
            None,
            "no readable pids at all"
        );
    }

    #[test]
    fn motif_hints_toggle_only_the_decorations_field() {
        // [flags, functions, decorations, input_mode, status]
        assert_eq!(super::motif_hints(true), [2, 0, 0, 0, 0]);
        assert_eq!(super::motif_hints(false), [2, 0x1F, 1, 0, 0]);
    }

    #[test]
    fn motif_hints_encode_decode_round_trip() {
        for borderless in [true, false] {
            let hints = super::motif_hints(borderless);
            let bytes = super::encode_motif_hints(&hints);
            assert_eq!(bytes.len(), 20, "five 32-bit words");
            assert_eq!(super::decode_motif_hints(&bytes), Some(hints));
        }
        // Longer payloads decode their first five words; a torn or empty
        // payload is rejected instead of being padded.
        let mut longer = super::encode_motif_hints(&[2, 0x1F, 7, 0, 1]);
        longer.extend_from_slice(&[9, 0, 0, 0]);
        assert_eq!(super::decode_motif_hints(&longer), Some([2, 0x1F, 7, 0, 1]));
        assert_eq!(super::decode_motif_hints(&[0; 19]), None);
        assert_eq!(super::decode_motif_hints(&[]), None);
    }

    #[test]
    fn select_largest_prefers_area_and_keeps_first_on_ties() {
        assert_eq!(super::select_largest(&[]), None);
        assert_eq!(
            super::select_largest(&[(10, 100), (20, 900), (30, 400)]),
            Some(20)
        );
        assert_eq!(
            super::select_largest(&[(10, 900), (20, 900)]),
            Some(10),
            "ties keep the earlier window, like the Windows strategy"
        );
    }

    #[test]
    fn largest_visible_window_for_pid() {
        // (hwnd, owner pid, visible, area); mirrors the Linux
        // `select_largest` semantics through the Windows candidate
        // shape: pid filter, invisible skipped, non-positive areas
        // skipped, largest wins, ties keep the first, pid 0 -> None.
        type Candidate = (u64, u32, bool, i64);
        let cases: Vec<(&str, Vec<Candidate>, u32, Option<u64>)> = vec![
            (
                "pid zero never matches",
                vec![(10, 0, true, 9_999)],
                0,
                None,
            ),
            ("empty candidate list", vec![], 42, None),
            (
                "no candidate owned by pid",
                vec![(10, 7, true, 500), (11, 8, true, 500)],
                42,
                None,
            ),
            (
                "invisible candidates are skipped",
                vec![(10, 42, false, 10_000), (11, 42, true, 100)],
                42,
                Some(11),
            ),
            (
                "only invisible windows -> None",
                vec![(10, 42, false, 500), (11, 7, true, 500)],
                42,
                None,
            ),
            (
                "non-positive areas are skipped",
                vec![(10, 42, true, 0), (11, 42, true, -5), (12, 42, true, 50)],
                42,
                Some(12),
            ),
            (
                "only non-positive areas -> None",
                vec![(10, 42, true, 0), (11, 42, true, -5)],
                42,
                None,
            ),
            (
                "largest visible area wins",
                vec![
                    (10, 42, true, 100),
                    (11, 42, true, 900),
                    (12, 42, true, 400),
                ],
                42,
                Some(11),
            ),
            (
                "larger window of another pid is ignored",
                vec![(10, 99, true, 9_999), (11, 42, true, 10)],
                42,
                Some(11),
            ),
            (
                "ties keep the first candidate",
                vec![(10, 42, true, 900), (11, 42, true, 900)],
                42,
                Some(10),
            ),
        ];
        for (label, candidates, pid, expected) in cases {
            assert_eq!(
                super::select_largest_visible_for_pid(&candidates, pid),
                expected,
                "{label}"
            );
        }
    }

    #[test]
    fn geometry_size_rejects_zero_areas() {
        assert_eq!(super::geometry_size(120, 90), Some((120, 90)));
        assert_eq!(super::geometry_size(0, 90), None);
        assert_eq!(super::geometry_size(120, 0), None);
        assert_eq!(super::geometry_size(0, 0), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_window_ops_without_a_match_are_honest() {
        // With no reachable display, no `_NET_CLIENT_LIST` window
        // owned by pid 4242, and XID 1 (never allocated by an X
        // server), every operation must degrade to the stub-shaped
        // answers instead of fabricating a window — whether or not
        // this host happens to run an X server (see the module
        // docs; the live-server happy path is the ignored probe in
        // `linux_impl::tests`).
        assert!(find_guest_window(4242).is_none());
        let handle = GuestWindowHandle::from_raw(1);
        assert!(client_size(&handle).is_none());
        assert!(!super::set_borderless(&handle, true));
        assert!(!super::set_borderless(&handle, false));
        assert!(!super::resize_preserving_aspect(&handle, 1920, 1080));
        super::forget_saved_window_style(&handle);
    }

    #[test]
    fn null_and_zero_handles_are_rejected() {
        assert!(find_guest_window(0).is_none());
        let null_handle = GuestWindowHandle(0);
        assert!(super::window_style(&null_handle).is_none());
        assert!(client_size(&null_handle).is_none());
        assert!(!super::set_borderless(&null_handle, true));
        assert!(!super::set_borderless(&null_handle, false));
        assert!(!super::resize_preserving_aspect(&null_handle, 1920, 1080));
        assert!(!super::resize_preserving_aspect(
            &GuestWindowHandle(1),
            0,
            1080
        ));
        // Fullscreen surface: honest stub-shaped answers, never a panic.
        assert!(super::window_rect(&null_handle).is_none());
        assert!(!super::is_fullscreen(&null_handle));
        assert!(!super::window_is_foreground(&null_handle));
        #[cfg(windows)]
        assert_eq!(
            super::toggle_fullscreen(&null_handle),
            Err(super::FullscreenError::NoWindow)
        );
        #[cfg(target_os = "linux")]
        assert!(super::toggle_fullscreen(&null_handle).is_err());
        #[cfg(not(any(windows, target_os = "linux")))]
        assert_eq!(
            super::toggle_fullscreen(&null_handle),
            Err(super::FullscreenError::Unsupported)
        );
    }

    /// Live probe for the guest-window helpers against a real window owned by
    /// another process (a PowerShell WinForms form created just for this).
    ///
    /// Ignored by default because it needs an interactive Windows desktop and
    /// briefly shows a window. Run explicitly:
    /// `cargo test -p reims-platform guest_window -- --ignored`
    #[cfg(windows)]
    #[test]
    #[ignore = "spawns a visible PowerShell window; run with --ignored on an interactive desktop"]
    #[allow(
        clippy::expect_used,
        clippy::unwrap_used,
        reason = "HWND values round-trip through i64 text lines in the probe script; the probe asserts via expect"
    )]
    fn guest_window_ops_on_a_real_window() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        use std::sync::mpsc;
        use std::time::Duration;

        use super::{resize_preserving_aspect, set_borderless, window_style};

        const WS_CAPTION: u32 = 0x00C0_0000;
        const WS_THICKFRAME: u32 = 0x0004_0000;

        let script = "Add-Type -AssemblyName System.Windows.Forms; \
            $f = New-Object System.Windows.Forms.Form; \
            $f.Text = 'ReimsWindowProbe'; $f.Width = 900; $f.Height = 700; \
            $f.Show(); \
            [Console]::Out.WriteLine($f.Handle.ToInt64()); [Console]::Out.Flush(); \
            [System.Windows.Forms.Application]::Run()";
        let mut child = Command::new("powershell.exe")
            .args(["-NoProfile", "-STA", "-Command", script])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn powershell probe window");
        let pid = child.id();
        let stdout = child.stdout.take().expect("child stdout");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut lines = BufReader::new(stdout).lines();
            let _ = tx.send(lines.next().and_then(Result::ok));
        });
        let line = rx
            .recv_timeout(Duration::from_secs(30))
            .expect("probe window handle within 30s")
            .expect("probe printed a handle line");
        let hwnd_value: i64 = line.trim().parse().expect("hwnd line is an integer");
        assert_ne!(hwnd_value, 0);
        let handle = GuestWindowHandle(usize::try_from(hwnd_value).expect("probe HWND fits usize"));

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            std::thread::sleep(Duration::from_millis(300));
            let found = find_guest_window(pid).expect("find guest window by owner pid");
            assert_eq!(found, handle, "found window is the form window");

            let style_before = window_style(&handle).expect("style before");
            assert_ne!(style_before & WS_CAPTION, 0, "form has a caption");
            let size_before = client_size(&handle).expect("client size before");
            assert!(
                size_before.0 > 400 && size_before.1 > 300,
                "{size_before:?}"
            );

            assert!(set_borderless(&handle, true), "borderless on");
            // A second "on" while already stripped must not overwrite
            // the saved original style with the stripped one.
            assert!(set_borderless(&handle, true), "borderless on again");
            std::thread::sleep(Duration::from_millis(200));
            let style_borderless = window_style(&handle).expect("borderless style");
            assert_eq!(style_borderless & WS_CAPTION, 0, "caption stripped");
            assert_eq!(style_borderless & WS_THICKFRAME, 0, "frame stripped");
            let size_borderless = client_size(&handle).expect("borderless client size");
            assert!(
                size_borderless.1 > size_before.1,
                "borderless fills the monitor: {size_borderless:?} vs {size_before:?}"
            );

            assert!(set_borderless(&handle, false), "borderless off restores");
            std::thread::sleep(Duration::from_millis(200));
            let style_restored = window_style(&handle).expect("restored style");
            assert_ne!(style_restored & WS_CAPTION, 0, "caption restored");

            assert!(
                resize_preserving_aspect(&handle, 800, 600),
                "aspect resize runs"
            );
            std::thread::sleep(Duration::from_millis(200));
            let (width, height) = client_size(&handle).expect("client size after resize");
            let lhs = u64::from(width) * 600;
            let rhs = u64::from(height) * 800;
            assert!(
                lhs.abs_diff(rhs).saturating_mul(50) <= lhs.max(rhs),
                "client {width}x{height} is within 2% of 4:3"
            );
        }));
        let _ = child.kill();
        let _ = child.wait();
        result.expect("guest window probe assertions");
    }
}
