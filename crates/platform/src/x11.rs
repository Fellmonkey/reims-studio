//! Shared X11 connection plumbing for the Linux/X11 backends
//! (`guest_window::linux`, `main_window`): one connect/intern pair
//! and the one EWMH `_NET_WM_STATE` client-message builder,
//! parametrized by the state atom it toggles.
//!
//! Linux-only: `x11rb` is a target-gated dependency, so this module
//! exists only where that dependency does (a `cfg(test)` build on a
//! non-Linux host has no `x11rb` to link). Every operation opens a
//! fresh connection via `$DISPLAY`, uses it, and drops it — the
//! callers keep handles as opaque integers and hold no connection
//! state between calls.

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

/// Opens a connection via `$DISPLAY` and returns it with the
/// default screen's root window. `None` when no display is
/// reachable or the setup has no such root.
pub(crate) fn connect() -> Option<(RustConnection, u32)> {
    let (conn, screen) = RustConnection::connect(None).ok()?;
    let root = conn.setup().roots.get(screen)?.root;
    Some((conn, root))
}

/// Interns (creating if needed) the atom named `name`.
pub(crate) fn intern(conn: &RustConnection, name: &[u8]) -> Option<u32> {
    conn.intern_atom(false, name)
        .ok()?
        .reply()
        .ok()
        .map(|reply| reply.atom)
}

/// Sends the EWMH `_NET_WM_STATE` client message (`action` 1 = add,
/// 0 = remove) for `atom` to the root window, addressed at
/// `window` on behalf of the `state_atom` (`_NET_WM_STATE`).
/// Best effort: the window manager decides whether to honour it.
pub(crate) fn send_wm_state_client_message(
    conn: &RustConnection,
    root: u32,
    window: u32,
    state_atom: u32,
    atom: u32,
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
        data: ClientMessageData::from([u32::from(add), atom, 0, 0, 0]),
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
