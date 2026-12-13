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
    if attributes.map_state != MapState::VIEWABLE || attributes.class != WindowClass::INPUT_OUTPUT {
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
    let data_len = u32::try_from(value.len().checked_div(unit).unwrap_or(0)).unwrap_or(u32::MAX);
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
        let _ = send_wm_state_fullscreen(&conn, root, window, state_atom, fullscreen_atom, false);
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
        let _ = send_wm_state_fullscreen(&conn, root, window, state_atom, fullscreen_atom, true);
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
            client_size, find_guest_window, forget_saved_window_style, resize_preserving_aspect,
            set_borderless,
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
            let handle =
                GuestWindowHandle::from_raw(usize::try_from(window).expect("window id fits usize"));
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
