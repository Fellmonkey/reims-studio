#![expect(
    unsafe_code,
    reason = "Win32/X11 FFI edge; every block carries a SAFETY comment"
)]

use std::sync::{Mutex, MutexGuard};

use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GWL_STYLE, GetClientRect, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, SW_RESTORE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPlacement, SetWindowPos, ShowWindow,
    WINDOWPLACEMENT, WS_CAPTION, WS_THICKFRAME,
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
