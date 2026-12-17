//! Read side: `ConvertSelection` client for reads and target
//! listings. Linux-only (the file is included only for Linux); the
//! accumulation rules it drives live in the pure, cross-platform
//! [`super::read_state`].

use std::io::Write as _;
use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::ConnectionExt as _;

use super::conn::{XResult, atom_name, connect_window, intern};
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
    let selection_atom = intern(&conn, &parsed.selection)?;
    let target_name = if parsed.mode == Mode::ListTargets {
        "TARGETS"
    } else {
        &parsed.mime
    };
    let target_atom = intern(&conn, target_name)?;
    let property_atom = intern(&conn, "REIMS_CLIP_TOOL")?;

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

    let incr_atom = intern(&conn, "INCR")?;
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
            let text = format_targets(&atoms, |atom| atom_name(&conn, atom).ok());
            stdout.write_all(text.as_bytes()).map_err(err_str)?;
        }
        SelectionPayload::Bytes(data) => {
            stdout.write_all(&data).map_err(err_str)?;
        }
    }
    stdout.flush().map_err(err_str)
}
