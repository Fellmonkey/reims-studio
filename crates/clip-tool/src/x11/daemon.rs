//! Write side: the two-process daemonize protocol.
//!
//! The parent spawns itself as a serving child, feeds it the payload,
//! and waits (bounded) for a readiness file whose *content* is a
//! per-invocation nonce known only to this parent/child pair. The
//! child creates that file with `create_new` only after it has
//! verified selection ownership, then serves requests until replaced.
//!
//! The nonce helpers themselves are pure (no X11) so they are compiled
//! and unit-tested on every platform (`#[cfg(any(target_os = "linux",
//! test))]` on the enclosing `x11` module); the serving loop is
//! Linux-only.

use std::fs::OpenOptions;
use std::io::{Read as _, Write as _};
use std::path::Path;

#[cfg(target_os = "linux")]
use std::collections::HashMap;

#[cfg(target_os = "linux")]
use std::os::unix::process::CommandExt as _;
#[cfg(target_os = "linux")]
use std::os::unix::process::parent_id;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use x11rb::connection::Connection as _;
#[cfg(target_os = "linux")]
use x11rb::protocol::Event;
#[cfg(target_os = "linux")]
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, EventMask, PropMode, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent,
};
#[cfg(target_os = "linux")]
use x11rb::rust_connection::RustConnection;
#[cfg(target_os = "linux")]
use x11rb::wrapper::ConnectionExt as _;

#[cfg(target_os = "linux")]
use crate::args::ParsedArgs;
#[cfg(target_os = "linux")]
use crate::targets::{ResolvedTarget, resolve_target_atom, serving_target_map, targets_for};

#[cfg(target_os = "linux")]
use super::conn::{XResult, acquire_timestamp, atom_name, connect_window, intern_many};
#[cfg(target_os = "linux")]
use super::read_state::err_str;

/// Bounded parent wait for the serving child's readiness file.
#[cfg(target_os = "linux")]
const READY_TIMEOUT: Duration = Duration::from_secs(2);

/// Property atom used to acquire a server timestamp (see
/// [`acquire_timestamp`]); interned once with the other startup atoms.
#[cfg(target_os = "linux")]
const TIMESTAMP_PROPERTY: &str = "REIMS_CLIP_TOOL_TIMESTAMP";

/// Hex-encodes 16 raw nonce bytes (32 lowercase hex characters).
fn nonce_from_bytes(bytes: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut nonce = String::with_capacity(32);
    for byte in bytes {
        nonce.push(HEX[(byte >> 4) as usize] as char);
        nonce.push(HEX[(byte & 0x0f) as usize] as char);
    }
    nonce
}

/// Fallback nonce bytes when `/dev/urandom` cannot be read: a
/// SplitMix64 stream seeded by time + pid salting (`nanos` and `pid`).
/// This is *not* cryptographic — it only needs to be unpredictable
/// enough that a pre-created ready file cannot be guessed in the
/// tiny window before the child runs; the primary source is
/// `/dev/urandom` (see [`generate_nonce`]).
fn fallback_nonce_bytes(nanos: u128, pid: u32) -> [u8; 16] {
    let mut state = u64::try_from(nanos).unwrap_or(0)
        ^ u64::from(pid).rotate_left(32)
        ^ (nanos >> 64) as u64
        ^ 0x9e37_79b9_7f4a_7c15;
    let mut bytes = [0u8; 16];
    for chunk in bytes.chunks_mut(8) {
        // SplitMix64 step.
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        chunk.copy_from_slice(&z.to_le_bytes()[..chunk.len()]);
    }
    bytes
}

/// A fresh per-invocation ready-file nonce: 16 bytes from
/// `/dev/urandom`, hex-encoded. If reading `/dev/urandom` fails, falls
/// back to time+pid salting (see [`fallback_nonce_bytes`]).
fn generate_nonce() -> String {
    let mut bytes = [0u8; 16];
    let read = std::fs::File::open("/dev/urandom").and_then(|mut file| file.read_exact(&mut bytes));
    if read.is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        bytes = fallback_nonce_bytes(nanos, std::process::id());
    }
    nonce_from_bytes(&bytes)
}

/// Writes `nonce` as the ready file's whole content, refusing to
/// overwrite anything already there (`create_new`): a pre-existing
/// file (stale, or planted by another process) makes the child fail
/// instead of signalling readiness it did not earn.
fn write_ready_file(path: &Path, nonce: &str) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(nonce.as_bytes())
}

/// Whether the ready file at `path` exists and its content is exactly
/// `nonce` (ignoring surrounding whitespace). Mere existence is *not*
/// readiness: only the child that received the nonce can produce it.
fn ready_file_matches(path: &Path, nonce: &str) -> bool {
    std::fs::read_to_string(path).is_ok_and(|content| content.trim() == nonce)
}

/// Unique readiness-file path for one parent invocation.
#[cfg(target_os = "linux")]
fn ready_path() -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let mut path = std::env::temp_dir().join(format!(
        "reims-clip-tool-ready-{}-{nanos}",
        std::process::id()
    ));
    let mut attempt = 0u32;
    while path.exists() {
        attempt += 1;
        path = std::env::temp_dir().join(format!(
            "reims-clip-tool-ready-{}-{nanos}-{attempt}",
            std::process::id()
        ));
    }
    path
}

/// Parent side of a write: spawn the serving child, feed it the
/// payload, wait (bounded) until it signals selection ownership by
/// creating the ready file containing this invocation's nonce.
#[cfg(target_os = "linux")]
pub(super) fn write_as_parent(parsed: &ParsedArgs) -> XResult<()> {
    let ready = ready_path();
    let nonce = generate_nonce();
    // Unlink any stale ready file before spawning: the path is newly
    // generated, so this only fires on a collision, but it guarantees
    // the child never meets a leftover file. Best-effort: the file
    // normally does not exist, and `create_new` + nonce verification
    // on both sides cover the rest.
    let _ = std::fs::remove_file(&ready);
    let exe = std::env::current_exe().map_err(err_str)?;
    let mut child = std::process::Command::new(exe)
        .args(["-selection", &parsed.selection, "-t", &parsed.mime])
        // Own process group: the child outlives this parent, and a
        // group inherited from a short-lived spawner (test harness,
        // shell pipeline) must not be able to orphan-signal it away
        // before it can serve. std-only (no setsid without libc).
        .process_group(0)
        .env(crate::DAEMON_ENV, "1")
        .env(crate::READY_ENV, &ready)
        .env(crate::READY_NONCE_ENV, &nonce)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .map_err(err_str)
        .inspect_err(|_| {
            // Best-effort cleanup: the spawn error above is the real
            // diagnostic; the ready file may not even exist yet.
            let _ = std::fs::remove_file(&ready);
        })?;

    // Stream stdin into the child's pipe, then close it so the child
    // sees EOF. The child buffers the payload anyway (it has to serve
    // it later), so copying instead of reading it here first avoids
    // holding a second full copy in the parent. The copy runs on a
    // thread and the parent waits for it with a bounded `recv_timeout`:
    // a child that stops reading its stdin must not hang this helper
    // forever past the readiness deadline.
    let feed = (|| -> XResult<()> {
        let child_stdin = child
            .stdin
            .take()
            .ok_or_else(|| "child stdin missing".to_string())?;
        let (feed_tx, feed_rx) = std::sync::mpsc::channel::<XResult<()>>();
        let mut stdin = child_stdin;
        std::thread::spawn(move || {
            let result = std::io::copy(&mut std::io::stdin().lock(), &mut stdin)
                .map(|_bytes| ())
                .map_err(err_str);
            drop(stdin);
            let _ = feed_tx.send(result);
        });
        feed_rx
            .recv_timeout(READY_TIMEOUT)
            .map_err(|_| "timed out feeding the payload to the serving child".to_string())?
    })();
    if let Err(error) = feed {
        // Best-effort cleanup: the child may already have exited and
        // the ready file may not exist; the feed error is reported.
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&ready);
        return Err(error);
    }

    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        if ready_file_matches(&ready, &nonce) {
            // Best-effort unlink: the nonce match already proved the
            // child is serving; a leftover file at this unique path
            // is harmless if removal fails.
            let _ = std::fs::remove_file(&ready);
            // Detach: dropping the Child handle neither waits nor
            // kills; the orphaned child keeps serving until a new
            // selection owner replaces it.
            return Ok(());
        }
        match child.try_wait().map_err(err_str) {
            Ok(Some(status)) => {
                // Best-effort cleanup: the child already exited, so
                // the ready file (if any) is stray; the exit status
                // below is the diagnostic.
                let _ = std::fs::remove_file(&ready);
                return Err(format!(
                    "serving child exited ({status}) before acquiring the selection"
                ));
            }
            Ok(None) => {}
            Err(error) => {
                // Best-effort cleanup: the child may already be gone;
                // the original error is reported.
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&ready);
                return Err(error);
            }
        }
        if Instant::now() >= deadline {
            // Best-effort cleanup: kill/wait may fail if the child
            // exited in the meantime; the timeout is the diagnostic.
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&ready);
            return Err(
                "timed out waiting for the serving child to acquire the selection".to_string(),
            );
        }
        // Short poll: the checks above are a cheap stat/read plus a
        // non-blocking waitpid, and the deadline bounds the loop, so
        // 1 ms keeps readiness latency off the critical path without
        // burning CPU.
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Serving-child side of a write: own the selection and answer
/// requests until replaced. Signals readiness only *after*
/// ownership is verified, by creating the ready file containing the
/// parent's nonce (`create_new`), so the parent's exit-0 is trustworthy.
#[cfg(target_os = "linux")]
pub(super) fn serve(parsed: &ParsedArgs) -> XResult<()> {
    // This child runs in its own process group, so a Ctrl-C reaches only
    // the parent that is feeding the payload over stdin: the pipe then
    // closes early and this child would serve a truncated clipboard as
    // valid. Losing the parent reparents us, so capturing the id before
    // the read and comparing it after detects exactly that.
    let parent = parent_id();
    let mut payload = Vec::new();
    std::io::stdin()
        .lock()
        .read_to_end(&mut payload)
        .map_err(err_str)?;
    if parent_id() != parent {
        return Err(
            "parent exited while feeding the payload; refusing to serve a truncated clipboard"
                .to_string(),
        );
    }

    let (conn, window) = connect_window(Some(EventMask::PROPERTY_CHANGE))?;

    // Pre-intern everything the request path needs in one batch of
    // round trips (requests first, replies in order): the selection
    // name, every advertised target (the TARGETS reply reuses these
    // ids) and the synthesized TIMESTAMP.
    let target_names = targets_for(&parsed.mime);
    let mut names: Vec<&str> = Vec::with_capacity(target_names.len() + 2);
    names.push(parsed.selection.as_str());
    names.extend(target_names.iter().map(String::as_str));
    names.push("TIMESTAMP");
    let mut atoms = intern_many(&conn, &names)?.into_iter();
    let selection_atom = atoms
        .next()
        .ok_or_else(|| "X11 interned no selection atom".to_string())?;
    let target_atoms: Vec<u32> = atoms.by_ref().take(target_names.len()).collect();
    let timestamp_atom = atoms
        .next()
        .ok_or_else(|| "X11 interned no TIMESTAMP atom".to_string())?;
    // The timestamp property only feeds the best-effort server timestamp
    // below (0 = CurrentTime is a valid fallback), so a failed intern must
    // not abort serving.
    let timestamp_property = intern_many(&conn, &[TIMESTAMP_PROPERTY])
        .ok()
        .and_then(|interned| interned.into_iter().next())
        .unwrap_or(0);
    let targets = ServingTargets {
        resolved: serving_target_map(&parsed.mime, &target_atoms, timestamp_atom),
        atoms: target_atoms,
    };

    let acquired_at = acquire_timestamp(&conn, window, timestamp_property);
    conn.set_selection_owner(window, selection_atom, acquired_at)
        .map_err(err_str)?
        .check()
        .map_err(err_str)?;
    let owner = conn
        .get_selection_owner(selection_atom)
        .map_err(err_str)?
        .reply()
        .map_err(err_str)?
        .owner;
    if owner != window {
        return Err("lost the selection ownership race (GetSelectionOwner mismatch)".to_string());
    }

    if let Some(ready) = std::env::var_os(crate::READY_ENV).filter(|v| !v.is_empty()) {
        let nonce = std::env::var(crate::READY_NONCE_ENV)
            .ok()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                format!(
                    "{} is set but {} (the ready-file nonce) is missing or empty",
                    crate::READY_ENV,
                    crate::READY_NONCE_ENV
                )
            })?;
        write_ready_file(Path::new(&ready), &nonce).map_err(err_str)?;
    }

    loop {
        match conn.wait_for_event().map_err(err_str)? {
            Event::SelectionClear(event) if event.selection == selection_atom => {
                // Replaced by a new owner: the serving child exits.
                return Ok(());
            }
            Event::SelectionRequest(event) => {
                handle_request(
                    &conn,
                    &parsed.mime,
                    &payload,
                    &targets,
                    acquired_at,
                    selection_atom,
                    &event,
                )?;
            }
            _ => {}
        }
    }
}

/// What the serving loop precomputed about its targets: the atom ids
/// for the `TARGETS` reply and the atom -> resolution table that lets
/// requests be answered without a `GetAtomName` round trip.
#[cfg(target_os = "linux")]
struct ServingTargets {
    atoms: Vec<u32>,
    resolved: HashMap<u32, ResolvedTarget>,
}

/// One `SelectionRequest`: resolve the target atom through the
/// startup table (falling back to the pure name resolver only for
/// atoms it does not know), publish the property, notify. A failed
/// property publish (e.g. oversized payload vs. the server request
/// limit) degrades to a refusal notify instead of killing the owner.
#[cfg(target_os = "linux")]
fn handle_request(
    conn: &RustConnection,
    payload_mime: &str,
    payload: &[u8],
    targets: &ServingTargets,
    acquired_at: u32,
    selection_atom: u32,
    event: &x11rb::protocol::xproto::SelectionRequestEvent,
) -> XResult<()> {
    // A requestor that sends `property == None` asks for the data on the
    // target atom itself (the X11 "property is None" convention): publish
    // to `event.target` and notify with it. Only a selection mismatch (a
    // request that is not for our selection) is a true refusal.
    let echoed_property = if event.property == 0 {
        event.target
    } else {
        event.property
    };
    let property = if event.selection != selection_atom {
        0
    } else {
        let requested = resolve_target_atom(
            &targets.resolved,
            event.target,
            |atom| atom_name(conn, atom).ok(),
            payload_mime,
        );
        match requested {
            ResolvedTarget::Refuse => 0,
            ResolvedTarget::Targets => publish(echoed_property, || {
                conn.change_property32(
                    PropMode::REPLACE,
                    event.requestor,
                    echoed_property,
                    AtomEnum::ATOM,
                    &targets.atoms,
                )
                .map_err(err_str)
                .and_then(|cookie| cookie.check().map_err(err_str))
            }),
            ResolvedTarget::Timestamp => publish(echoed_property, || {
                conn.change_property32(
                    PropMode::REPLACE,
                    event.requestor,
                    echoed_property,
                    AtomEnum::INTEGER,
                    &[acquired_at],
                )
                .map_err(err_str)
                .and_then(|cookie| cookie.check().map_err(err_str))
            }),
            ResolvedTarget::Payload => publish(echoed_property, || {
                conn.change_property8(
                    PropMode::REPLACE,
                    event.requestor,
                    echoed_property,
                    event.target,
                    payload,
                )
                .map_err(err_str)
                .and_then(|cookie| cookie.check().map_err(err_str))
            }),
        }
    };

    let notify = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: event.time,
        requestor: event.requestor,
        selection: event.selection,
        target: event.target,
        property,
    };
    // A failed notify (e.g. the requestor window vanished mid-request)
    // must not kill the selection owner: log it and keep serving. Only a
    // broken connection surfaces repeatedly, and the selection-clear path
    // still ends the owner normally.
    let send_result: XResult<()> = conn
        .send_event(false, event.requestor, EventMask::NO_EVENT, notify)
        .map_err(err_str)?
        .check()
        .map_err(err_str)
        .and_then(|()| conn.flush().map_err(err_str));
    if let Err(error) = send_result {
        eprintln!("reims-clip-tool: selection notify failed ({error}); continuing");
    }
    Ok(())
}

/// Runs one property publish, mapping failure to refusal (`0`)
/// with a stderr note — see [`handle_request`].
#[cfg(target_os = "linux")]
fn publish<F>(property: u32, run: F) -> u32
where
    F: FnOnce() -> XResult<()>,
{
    match run() {
        Ok(()) => property,
        Err(error) => {
            eprintln!("reims-clip-tool: serving selection request failed ({error}); refusing");
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        fallback_nonce_bytes, generate_nonce, nonce_from_bytes, ready_file_matches,
        write_ready_file,
    };

    #[test]
    fn nonce_from_bytes_hex_encodes() {
        let bytes: [u8; 16] = [
            0x00, 0x01, 0x0f, 0x10, 0xab, 0xcd, 0xef, 0xff, 0x20, 0x3a, 0x40, 0x7f, 0x80, 0x9a,
            0xbc, 0xde,
        ];
        assert_eq!(nonce_from_bytes(&bytes), "00010f10abcdefff203a407f809abcde");
    }

    #[test]
    fn generate_nonce_is_32_hex_characters() {
        let nonce = generate_nonce();
        assert_eq!(nonce.len(), 32);
        assert!(
            nonce
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "nonce must be lowercase hex: {nonce}"
        );
    }

    #[test]
    fn fallback_nonce_bytes_are_deterministic_and_salted() {
        assert_eq!(
            fallback_nonce_bytes(123_456_789, 4242),
            fallback_nonce_bytes(123_456_789, 4242)
        );
        assert_ne!(
            fallback_nonce_bytes(123_456_789, 4242),
            fallback_nonce_bytes(123_456_789, 4243),
            "pid salting must change the fallback nonce"
        );
        assert_ne!(
            fallback_nonce_bytes(123_456_789, 4242),
            fallback_nonce_bytes(123_456_790, 4242),
            "time salting must change the fallback nonce"
        );
    }

    #[test]
    fn ready_file_round_trip_verifies_nonce_content() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "reims-clip-tool-nonce-test-{}-{nanos}",
            std::process::id()
        ));
        // Clear any leftover from an interrupted earlier run; the
        // file normally does not exist.
        let _ = std::fs::remove_file(&path);

        let nonce = generate_nonce();
        assert!(
            !ready_file_matches(&path, &nonce),
            "a missing ready file must not verify"
        );

        write_ready_file(&path, &nonce).expect("write ready file");
        assert!(
            ready_file_matches(&path, &nonce),
            "the written nonce must verify"
        );
        assert!(
            !ready_file_matches(&path, "00000000000000000000000000000000"),
            "a different nonce must not verify"
        );

        let second = write_ready_file(&path, &nonce);
        assert!(
            second.is_err(),
            "create_new must refuse to overwrite an existing ready file"
        );

        std::fs::remove_file(&path).expect("remove ready file");
    }
}
