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

use super::read_state::err_str;

pub(super) type XResult<T> = Result<T, String>;

/// Interns (creating if needed) every atom in `names` over one batch
/// of round trips: all `InternAtom` requests are sent first, then the
/// replies are collected in order. Returns the same ids as interning
/// one name at a time, without serializing request/reply per name.
pub(super) fn intern_many(conn: &RustConnection, names: &[&str]) -> XResult<Vec<u32>> {
    let cookies = names
        .iter()
        .map(|name| conn.intern_atom(false, name.as_bytes()).map_err(err_str))
        .collect::<XResult<Vec<_>>>()?;
    cookies
        .into_iter()
        .map(|cookie| cookie.reply().map_err(err_str).map(|reply| reply.atom))
        .collect()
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

/// Longest batch of `GetAtomName` requests sent before reading any
/// reply. `TARGETS` atom lists are owner-controlled (capped only by the
/// 64 MiB payload cap), so names are fetched in bounded windows instead
/// of one request per atom up front: a hostile owner must not be able to
/// queue millions of requests or replies at once.
pub(super) const ATOM_NAME_WINDOW: usize = 64;

/// Names of several atoms in bounded windows: for each window of at most
/// [`ATOM_NAME_WINDOW`] atoms the requests go out first and the replies
/// are read in order, then `visit` receives the window's atoms and their
/// names (parallel slices; an atom the server cannot name is `None`, a
/// name is lossily decoded) and the names are dropped before the next
/// window. This is exactly the per-atom best effort of [`atom_name`],
/// without a round trip per atom and without letting an owner-controlled
/// atom count grow the in-flight requests or the buffered names.
pub(super) fn atom_names(
    conn: &RustConnection,
    atoms: &[u32],
    mut visit: impl FnMut(&[u32], &[Option<String>]) -> XResult<()>,
) -> XResult<()> {
    for window in atoms.chunks(ATOM_NAME_WINDOW) {
        let cookies: Vec<_> = window
            .iter()
            .map(|&atom| conn.get_atom_name(atom).ok())
            .collect();
        let names: Vec<Option<String>> = cookies
            .into_iter()
            .map(|cookie| {
                cookie
                    .and_then(|cookie| cookie.reply().ok())
                    .map(|reply| String::from_utf8_lossy(&reply.name).into_owned())
            })
            .collect();
        visit(window, &names)?;
    }
    Ok(())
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

/// Probes `$DISPLAY` and returns the live connection when an X server (X11
/// or XWayland) accepts it. The caller keeps it open across the operation:
/// closing the only X client connection resets a bare X server (Xvfb), and
/// a serving child connecting during that reset can fail with
/// `ConnectionReset` or `ConnectionRefused`.
pub(super) fn probe() -> Option<RustConnection> {
    RustConnection::connect(None)
        .ok()
        .map(|(conn, _screen)| conn)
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
/// request). `property` is the pre-interned property atom. Bounded
/// poll; `0` (CurrentTime) on any failure, including a `0` property
/// (its intern is best-effort, see `daemon::serve`). Called *before*
/// claiming the selection, so no `SelectionClear` can be lost by
/// consuming events here.
pub(super) fn acquire_timestamp(conn: &RustConnection, window: u32, property: u32) -> u32 {
    if property == 0 {
        // No property atom to notify on: skip the doomed round trip and
        // serve with CurrentTime, exactly as on any other failure.
        return 0;
    }
    if conn
        .change_property8(PropMode::REPLACE, window, property, AtomEnum::STRING, b"")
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
                if event.window == window && event.atom == property =>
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
