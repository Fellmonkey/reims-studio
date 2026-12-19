//! Read side: `ConvertSelection` client for reads and target
//! listings. Linux-only (the file is included only for Linux); the
//! accumulation rules it drives live in the pure, cross-platform
//! [`super::read_state`].

use std::io::Write as _;
use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::ConnectionExt as _;

use super::conn::{XResult, atom_names, connect_window, intern_many};
use super::read_state::{Chunk, SelectionAccumulator, SelectionPayload, err_str, format_targets};
use crate::args::{Mode, ParsedArgs};

/// Bounded wait for a SelectionNotify on the read path. The
/// platform runner imposes its own (shorter) deadlines; this is
/// the standalone-CLI bound so a dead owner cannot hang forever.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// `long_length` (4-byte units) per `GetProperty` chunk on reads.
const GET_CHUNK_LENGTH: u32 = 1_000_000;

/// Read/ListTargets client: `ConvertSelection`, await the notify,
/// then gather the property in bounded chunks. `INCR` replies are
/// refused cleanly (documented limit; the platform caller falls
/// through to the next tool), as is any payload over the 64 MiB
/// accumulation cap (see [`super::read_state`]).
pub(super) fn read_selection(parsed: &ParsedArgs) -> XResult<()> {
    let (conn, window) = connect_window(None)?;
    let target_name = if parsed.mode == Mode::ListTargets {
        "TARGETS"
    } else {
        &parsed.mime
    };
    // One batch of InternAtom round trips (requests first, replies in
    // order): selection, requested target, reply property and INCR
    // (only compared once the owner's reply arrives).
    let atoms = intern_many(
        &conn,
        &[&parsed.selection, target_name, "REIMS_CLIP_TOOL", "INCR"],
    )?;
    let mut atoms = atoms.into_iter();
    let selection_atom = atoms
        .next()
        .ok_or_else(|| "X11 interned no selection atom".to_string())?;
    let target_atom = atoms
        .next()
        .ok_or_else(|| "X11 interned no target atom".to_string())?;
    let property_atom = atoms
        .next()
        .ok_or_else(|| "X11 interned no property atom".to_string())?;
    let incr_atom = atoms
        .next()
        .ok_or_else(|| "X11 interned no INCR atom".to_string())?;

    // Best-effort stale-property cleanup: whether deletion succeeds
    // does not affect the conversion; a leftover property is simply
    // overwritten by the owner's reply (or the request is refused).
    let _ = conn
        .delete_property(window, property_atom)
        .map(|cookie| cookie.check());
    conn.convert_selection(window, selection_atom, target_atom, property_atom, 0u32)
        .map_err(err_str)?
        .check()
        .map_err(err_str)?;
    conn.flush().map_err(err_str)?;

    let deadline = Instant::now() + READ_TIMEOUT;
    let property = loop {
        match conn.poll_for_event().map_err(err_str)? {
            Some(Event::SelectionNotify(event))
                if event.requestor == window && event.selection == selection_atom =>
            {
                if event.property == 0 {
                    return Err(
                        "selection request refused (no owner or unsupported target)".to_string()
                    );
                }
                break event.property;
            }
            Some(_) => {}
            None => {
                if Instant::now() >= deadline {
                    return Err("timed out waiting for SelectionNotify".to_string());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    };

    let mut accumulator = SelectionAccumulator::new(parsed.mode == Mode::ListTargets);
    loop {
        let reply = conn
            .get_property(
                false,
                window,
                property,
                0u32,
                accumulator.offset(),
                GET_CHUNK_LENGTH,
            )
            .map_err(err_str)?
            .reply()
            .map_err(err_str)?;
        let more = accumulator.push(Chunk {
            type_is_incr: reply.type_ == incr_atom,
            format: reply.format,
            value: &reply.value,
            bytes_after: reply.bytes_after,
        })?;
        if !more {
            break;
        }
    }
    // Best-effort cleanup: the payload is already gathered, so a
    // failed delete only leaves a property on our throwaway window,
    // which is destroyed when the connection drops.
    let _ = conn
        .delete_property(window, property)
        .map(|cookie| cookie.check());

    let mut stdout = std::io::stdout().lock();
    match accumulator.finish() {
        SelectionPayload::Targets(atoms) => {
            // Names are fetched in bounded windows and each window's
            // listing is written before the next: the atom count is
            // owner-controlled, so neither the in-flight requests nor the
            // buffered names may grow with it.
            atom_names(&conn, &atoms, |window, names| {
                let text = format_targets(window, names);
                stdout.write_all(text.as_bytes()).map_err(err_str)
            })?;
        }
        SelectionPayload::Bytes(data) => {
            stdout.write_all(&data).map_err(err_str)?;
        }
    }
    stdout.flush().map_err(err_str)
}
