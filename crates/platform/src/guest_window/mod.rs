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

#[cfg(any(windows, target_os = "linux", test))]
use std::sync::{Mutex, MutexGuard};

use crate::fullscreen::FullscreenError;
pub use crate::fullscreen::WindowRect;

/// An opaque guest window handle: a Win32 `HWND` on Windows, an X11
/// window id (XID) on Linux/X11, stored as `usize` either way.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GuestWindowHandle(
    /// The raw window handle value; 0 is never a valid window.
    pub(crate) usize,
);

#[cfg(any(windows, target_os = "linux", test))]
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

/// A saved-per-window state table: the one generic shape behind the
/// Windows saved-style table and the two Linux saved-hints tables
/// (borderless and fullscreen), whose logic was byte-identical
/// per-table copies. Keys are the raw handle values (`usize` HWNDs
/// on Windows, `u32` XIDs on Linux); the lock recovers from
/// poisoning via [`crate::proc::lock_unpoisoned`] — the operations
/// are plain retain/find/push on a `Vec`, so a panicking holder
/// cannot leave the table inconsistent beyond safe reuse.
#[cfg(any(windows, target_os = "linux", test))]
pub(crate) struct SavedTable<K, V> {
    /// `(key, saved state)` entries, in insertion order.
    entries: Mutex<Vec<(K, V)>>,
}

#[cfg(any(windows, target_os = "linux", test))]
impl<K, V> SavedTable<K, V> {
    /// An empty table (usable in a `static`).
    pub(crate) const fn new() -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
        }
    }

    /// Locks the entry list, recovering from a poisoned lock. The
    /// escape hatch for the Windows save paths, which need
    /// find-and-mutate under one lock; other callers use the
    /// typed helpers below.
    pub(crate) fn lock(&self) -> MutexGuard<'_, Vec<(K, V)>> {
        crate::proc::lock_unpoisoned(&self.entries)
    }

    /// Drops the entry for `key`, when present.
    pub(crate) fn forget(&self, key: &K)
    where
        K: PartialEq,
    {
        self.lock().retain(|(existing, _)| existing != key);
    }

    /// Whether an entry exists for `key`.
    pub(crate) fn contains(&self, key: &K) -> bool
    where
        K: PartialEq,
    {
        self.lock().iter().any(|(existing, _)| existing == key)
    }

    /// A clone of the saved entry for `key`, when present.
    pub(crate) fn get(&self, key: &K) -> Option<V>
    where
        K: PartialEq,
        V: Clone,
    {
        self.lock()
            .iter()
            .find(|(existing, _)| existing == key)
            .map(|(_, saved)| saved.clone())
    }

    /// Stores `value` under `key` only when no entry exists yet
    /// (the first-"on" save guard: a second enter must not save the
    /// already-stripped state as the original). Returns whether
    /// the value was stored. Linux-only in production (both Linux
    /// saved-hints tables); compiled under `test` everywhere.
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn insert_if_absent(&self, key: K, value: V) -> bool
    where
        K: PartialEq,
    {
        let mut entries = self.lock();
        if entries.iter().any(|(existing, _)| *existing == key) {
            return false;
        }
        entries.push((key, value));
        true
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
        windows::find_guest_window(pid)
    }
    #[cfg(target_os = "linux")]
    {
        linux::find_guest_window(pid)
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
/// borderless "on", so a later "off" has nothing saved to restore
/// and answers `false` (leaving hints and geometry alone) instead
/// of restoring a stale value — the same nothing-saved answer as
/// Windows. Callers that drop a cached window handle
/// for a dead or restarted guest use this so a stale entry cannot leak
/// (or be restored onto a recycled window id) later.
pub fn forget_saved_window_style(handle: &GuestWindowHandle) {
    #[cfg(windows)]
    {
        windows::forget_saved_window_style(handle);
    }
    #[cfg(target_os = "linux")]
    {
        linux::forget_saved_window_style(handle);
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
/// Linux path degrades to hints-only (best effort). The
/// borderless hint itself is 0 decorations; whether the window manager
/// honours it is WM-dependent (see the module docs). Returns `false`
/// on any failure, for a null handle, when there is nothing saved to
/// restore (both platforms — a Linux "off" with nothing saved
/// leaves hints and geometry untouched), and on platforms without
/// an implementation.
pub fn set_borderless(handle: &GuestWindowHandle, on: bool) -> bool {
    #[cfg(windows)]
    {
        windows::set_borderless(handle, on)
    }
    #[cfg(target_os = "linux")]
    {
        linux::set_borderless(handle, on)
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
        windows::client_size(handle)
    }
    #[cfg(target_os = "linux")]
    {
        linux::client_size(handle)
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
        windows::window_rect(handle)
    }
    #[cfg(target_os = "linux")]
    {
        linux::window_rect(handle)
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
        windows::is_fullscreen(handle)
    }
    #[cfg(target_os = "linux")]
    {
        linux::is_fullscreen(handle)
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
        windows::window_is_foreground(handle)
    }
    #[cfg(target_os = "linux")]
    {
        linux::window_is_foreground(handle)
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
        windows::toggle_fullscreen(handle)
    }
    #[cfg(target_os = "linux")]
    {
        linux::toggle_fullscreen(handle)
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
        windows::window_style(handle)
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
#[cfg(any(windows, target_os = "linux", test))]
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
        windows::resize_preserving_aspect(handle, guest_w, guest_h)
    }
    #[cfg(target_os = "linux")]
    {
        linux::resize_preserving_aspect(handle, guest_w, guest_h)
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
/// `EnumWindows` selection in `windows` is testable without a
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
/// Pure so the X11 client-list scan in `linux` is testable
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

/// The handle's XID, or `None` for a null/unrepresentable handle.
#[cfg(any(target_os = "linux", test))]
fn window_id(handle: &GuestWindowHandle) -> Option<u32> {
    if handle.is_null() {
        return None;
    }
    u32::try_from(handle.0).ok()
}

/// Clamps an i32 coordinate into the i16 range `ConfigureWindow`
/// carries (real monitor origins are far inside it).
#[cfg(any(target_os = "linux", test))]
fn clamp_i16(value: i32) -> i16 {
    i16::try_from(value).unwrap_or(if value < 0 { i16::MIN } else { i16::MAX })
}

/// Clamps a u32 span into the u16 range `ConfigureWindow` carries.
#[cfg(any(target_os = "linux", test))]
fn clamp_u16(value: u32) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

/// Combines a window's parent-relative `GetGeometry` rectangle
/// `(x, y, width, height)` with its origin translated onto the root
/// window into a screen rectangle: `GetGeometry` coordinates alone are
/// relative to the parent, so a monitor lookup on them picks the wrong
/// monitor. Windows' `GetWindowRect` already answers screen coordinates,
/// so only the X11 path needs this combination.
#[cfg(any(target_os = "linux", test))]
fn geometry_screen_rect(geometry: (i16, i16, u16, u16), root_origin: (i16, i16)) -> WindowRect {
    let (_, _, width, height) = geometry;
    let (x, y) = root_origin;
    WindowRect {
        left: i32::from(x),
        top: i32::from(y),
        right: i32::from(x) + i32::from(width),
        bottom: i32::from(y) + i32::from(height),
    }
}

#[cfg(windows)]
mod windows;

/// Linux/X11 implementation via `x11rb` (pure-Rust X11 protocol; no C
/// dependencies, no subprocesses). Each operation opens a fresh
/// connection to `$DISPLAY`, performs its requests, and drops the
/// connection — the handle stays an opaque integer and no connection
/// state survives between calls. Every failure (no display,
/// unreachable server, missing property, X11 error) degrades to the
/// documented stub answers; these helpers never panic.
#[cfg(target_os = "linux")]
mod linux;

#[cfg(test)]
mod tests;
