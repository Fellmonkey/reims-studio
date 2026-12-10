//! Read side: `ConvertSelection` client for reads and target
//! listings. Linux-only (the file is included only for Linux).

use std::io::Write as _;
use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::ConnectionExt as _;

use super::conn::{XResult, atom_name, connect_window, err_str, intern};
use crate::args::{Mode, ParsedArgs};

/// Bounded wait for a SelectionNotify on the read path. The
/// platform runner imposes its own (shorter) deadlines; this is
/// the standalone-CLI bound so a dead owner cannot hang forever.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// `long_length` (4-byte units) per `GetProperty` chunk on reads.
const GET_CHUNK_LENGTH: u32 = 1_000_000;
/// Read-side accumulation cap: a selection payload (or TARGETS
/// reply) larger than 64 MiB is refused instead of being buffered
/// unbounded in memory. Internal X11 replies otherwise have no
/// deadline beyond [`READ_TIMEOUT`] for the notify itself — see the
/// crate docs on bounding standalone callers externally.
const MAX_SELECTION_BYTES: usize = 64 * 1024 * 1024;

/// Read/ListTargets client: `ConvertSelection`, await the notify,
/// then gather the property in bounded chunks. `INCR` replies are
/// refused cleanly (documented limit; the platform caller falls
/// through to the next tool), as is any payload over the 64 MiB
/// accumulation cap ([`MAX_SELECTION_BYTES`]).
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
    let mut data: Vec<u8> = Vec::new();
    let mut atoms: Vec<u32> = Vec::new();
    let mut offset: u32 = 0;
    // Raw bytes accumulated across chunks (payload bytes, or the
    // 4-byte atom values for TARGETS): capped so a hostile/buggy
    // owner cannot grow this process without bound.
    let mut accumulated: usize = 0;
    loop {
        let reply = conn
            .get_property(false, window, property, 0u32, offset, GET_CHUNK_LENGTH)
            .map_err(err_str)?
            .reply()
            .map_err(err_str)?;
        if reply.type_ == incr_atom {
            return Err("selection owner replied with INCR, which reims-clip-tool does not read (payload too large for a plain property transfer)".to_string());
        }
        accumulated = accumulated
            .checked_add(reply.value.len())
            .ok_or_else(|| "selection payload exceeds 64 MiB cap".to_string())?;
        if accumulated > MAX_SELECTION_BYTES {
            return Err("selection payload exceeds 64 MiB cap".to_string());
        }
        let bytes_after = reply.bytes_after;
        if parsed.mode == Mode::ListTargets {
            let Some(iter) = reply.value32() else {
                return Err(format!(
                    "TARGETS reply has unexpected format {} (want 32)",
                    reply.format
                ));
            };
            atoms.extend(iter);
        } else {
            data.extend_from_slice(&reply.value);
        }
        if bytes_after == 0 {
            break;
        }
        if reply.value.is_empty() {
            return Err("selection property stopped making progress".to_string());
        }
        // Offset is in 4-byte units over the raw value bytes.
        let advance = u32::try_from(reply.value.len().div_ceil(4)).unwrap_or(u32::MAX);
        offset = offset
            .checked_add(advance)
            .ok_or_else(|| "selection property offset overflow".to_string())?;
    }
    // Best-effort cleanup: the payload is already gathered, so a
    // failed delete only leaves a property on our throwaway window,
    // which is destroyed when the connection drops.
    let _ = conn
        .delete_property(window, property)
        .map(|cookie| cookie.check());

    let mut stdout = std::io::stdout().lock();
    if parsed.mode == Mode::ListTargets {
        let mut text = String::new();
        for atom in atoms {
            if let Ok(name) = atom_name(&conn, atom) {
                text.push_str(&name);
                text.push('\n');
            }
        }
        stdout.write_all(text.as_bytes()).map_err(err_str)?;
    } else {
        stdout.write_all(&data).map_err(err_str)?;
    }
    stdout.flush().map_err(err_str)
}
