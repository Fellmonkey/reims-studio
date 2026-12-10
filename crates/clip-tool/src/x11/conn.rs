//! X11 connection plumbing: connect, intern atoms, acquire a
//! server timestamp. Linux-only (the `x11` module itself is gated).

use std::time::{Duration, Instant};

use x11rb::COPY_DEPTH_FROM_PARENT;
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

pub(super) type XResult<T> = Result<T, String>;

pub(super) fn err_str<E: std::fmt::Debug>(error: E) -> String {
    format!("{error:?}")
}

/// Interns (creating if needed) the atom named `name`.
pub(super) fn intern(conn: &RustConnection, name: &str) -> XResult<u32> {
    conn.intern_atom(false, name.as_bytes())
        .map_err(err_str)?
        .reply()
        .map_err(err_str)
        .map(|reply| reply.atom)
}

/// The atom's name, lossily decoded. Reqd by serve-side request
/// resolution, which compares names via the pure resolver.
pub(super) fn atom_name(conn: &RustConnection, atom: u32) -> XResult<String> {
    let reply = conn
        .get_atom_name(atom)
        .map_err(err_str)?
        .reply()
        .map_err(err_str)?;
    Ok(String::from_utf8_lossy(&reply.name).into_owned())
}

/// Creates an unmapped 1×1 InputOutput window on the root; the
/// owner/requestor window never needs to be visible.
pub(super) fn create_window(
    conn: &RustConnection,
    root: u32,
    event_mask: Option<EventMask>,
) -> XResult<u32> {
    let window = conn.generate_id().map_err(err_str)?;
    let mut aux = CreateWindowAux::default();
    if let Some(mask) = event_mask {
        aux.event_mask = Some(mask);
    }
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        window,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &aux,
    )
    .map_err(err_str)?
    .check()
    .map_err(err_str)?;
    Ok(window)
}

/// Connects to `$DISPLAY` and creates the owner/requestor window.
pub(super) fn connect_window(event_mask: Option<EventMask>) -> XResult<(RustConnection, u32)> {
    let (conn, screen) = RustConnection::connect(None).map_err(err_str)?;
    let root = conn
        .setup()
        .roots
        .get(screen)
        .map(|root| root.root)
        .ok_or_else(|| "X11 screen out of range in setup".to_string())?;
    let window = create_window(&conn, root, event_mask)?;
    Ok((conn, window))
}

/// Best-effort server timestamp via a `PropertyNotify` on our own
/// window (the classic trick: there is no core "server time"
/// request). Bounded poll; `0` (CurrentTime) on any failure.
/// Called *before* claiming the selection, so no `SelectionClear`
/// can be lost by consuming events here.
pub(super) fn acquire_timestamp(conn: &RustConnection, window: u32) -> u32 {
    let Ok(dummy) = intern(conn, "REIMS_CLIP_TOOL_TIMESTAMP") else {
        return 0;
    };
    if conn
        .change_property8(PropMode::REPLACE, window, dummy, AtomEnum::STRING, b"")
        .map_err(err_str)
        .and_then(|cookie| cookie.check().map_err(err_str))
        .is_err()
    {
        return 0;
    }
    // Best-effort flush: on failure the poll below simply times out
    // and we fall back to timestamp 0 (CurrentTime), which the
    // selection claim still accepts.
    let _ = conn.flush();
    let deadline = Instant::now() + Duration::from_millis(200);
    loop {
        match conn.poll_for_event() {
            Ok(Some(Event::PropertyNotify(event)))
                if event.window == window && event.atom == dummy =>
            {
                return event.time;
            }
            Ok(Some(_)) => {}
            Ok(None) => {
                if Instant::now() >= deadline {
                    return 0;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(_) => return 0,
        }
    }
}
