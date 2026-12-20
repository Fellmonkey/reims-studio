//! Single-instance handoff between the GUI and `--cli` invocations.
//!
//! The running GUI listens on a per-portable-folder endpoint (Windows
//! named pipe, Linux Unix socket). A second launch — or a `--cli` command —
//! connects there when possible and asks the live instance instead of
//! starting a competing one; with no instance listening, commands run
//! directly in-process. Requests are one JSON object per line:
//! `{"v":2,"id":N,"cmd":"vm.status","args":[...],"vm":"other-vm"}` and
//! replies mirror it with `ok` plus `data` or `error`, and an optional
//! `human` terminal rendering that older clients ignore. Requests written
//! at protocol v1 (no `vm` field) still decode and target the default VM.
//!
//! Each connection is handled on its own thread: a long-running request
//! (suspend, unattended install) must never make the instance look absent
//! to the next client, which would fall back to dialing QMP directly and
//! collide with the GUI's own QMP session.
//!
//! A decoded request is not executed here: it travels to the iced update
//! loop as [`crate::Message::PipeCommand`] (see [`crate::pipe_bridge`]) and
//! the reducer answers over a reply channel. The connection thread only
//! reads the request line, waits for that answer and writes it back, so
//! every VM/studio mutation stays on the one reducer path GUI actions use.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::mpsc;

use crate::pipe_bridge::PipeRequest;
use crate::pipe_proto::{PROTOCOL_VERSION, Request, Response};

/// Client-side helpers re-exported so existing `pipe_server::…` paths in
/// `lib` keep working; the definitions live in the `pipe_proto` leaf.
pub(crate) use crate::pipe_proto::{endpoint_for_root, try_focus_existing, try_ping_existing};

/// Per-connection request cap: one JSON line, bounded.
const MAX_REQUEST_BYTES: u64 = 64 * 1024;
/// Concurrent handler threads; a connection arriving over the cap is
/// dropped instead of spawning unbounded threads.
const MAX_CONCURRENT_HANDLERS: usize = 64;

/// Absolute deadline for one handler to receive its whole request line:
/// the Windows watchdog cancels the blocked read at this instant and the
/// handler drops a line that only completed past it, and the Unix reader
/// assembles the line against the same deadline (per-read slice timeouts
/// only, so a slow-drip client cannot extend it byte by byte). Shortened
/// under test so the timeout tests run in seconds.
#[cfg(test)]
const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
#[cfg(not(test))]
const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Counts one in-flight handler; dropping the guard releases the slot.
struct HandlerGuard(Arc<AtomicUsize>);

impl HandlerGuard {
    fn try_acquire(counter: &Arc<AtomicUsize>) -> Option<Self> {
        // CAS loop, not fetch_add/fetch_sub: the add-then-maybe-subtract
        // pair transiently over-counts, so a burst of rejections could
        // briefly read as "full" for slots that were never taken.
        let mut current = counter.load(Ordering::Acquire);
        loop {
            if current >= MAX_CONCURRENT_HANDLERS {
                return None;
            }
            match counter.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(Self(Arc::clone(counter))),
                Err(observed) => current = observed,
            }
        }
    }
}

impl Drop for HandlerGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Starts the pipe server thread for `root`. Returns whether the endpoint
/// was bound by this process; a bind failure means another instance is
/// already serving (the caller then just focuses it and exits).
pub(crate) fn serve(root: PathBuf, requests: mpsc::UnboundedSender<PipeRequest>) -> bool {
    let endpoint = endpoint_for_root(&root);
    platform::serve(&endpoint, move |line| handle_line(&requests, line))
}

/// Turns one request line into a reply frame.
///
/// The request is forwarded to the update loop and this thread waits for
/// the reducer's answer; a request the loop no longer accepts (shutdown)
/// or one whose reply channel closed early still gets a well-formed error
/// frame instead of a dropped connection. Protocol decode errors are
/// answered here, before any request exists to forward.
fn handle_line(requests: &mpsc::UnboundedSender<PipeRequest>, line: &str) -> String {
    let request = match Request::decode(line) {
        Ok(request) => request,
        Err(error) => {
            return error_frame(PROTOCOL_VERSION, 0, error);
        }
    };
    let (reply, reply_rx) = std::sync::mpsc::channel();
    let forwarded = PipeRequest { request, reply };
    // Keep the frame identity for the "closed before answering" error: a
    // send failure hands the whole request back through `SendError`.
    let (v, id) = (forwarded.request.v, forwarded.request.id);
    if let Err(tokio::sync::mpsc::error::SendError(returned)) = requests.send(forwarded) {
        let request = returned.request;
        return error_frame(
            request.v,
            request.id,
            String::from("the running instance is shutting down"),
        );
    }
    match reply_rx.recv() {
        Ok(response) => response.encode_or_error_frame(),
        Err(_) => error_frame(
            v,
            id,
            String::from("the running instance closed before answering"),
        ),
    }
}

/// A minimal valid response frame carrying `error`.
fn error_frame(v: u32, id: u64, error: String) -> String {
    Response {
        v,
        id,
        ok: false,
        data: None,
        error: Some(error),
        human: None,
    }
    .encode_or_error_frame()
}

/// Whether a finished read may be processed: it must have won the
/// watchdog race, carried a line, and finished before the absolute
/// deadline. A slow-drip line that only completed past the deadline is
/// dropped even when the watchdog could not cancel the pending read.
///
/// Compiled on every platform (not `cfg(windows)`) so the unit tests
/// exercise the same rule on non-Windows runners; only the Windows pipe
/// handler calls it in production.
#[cfg_attr(
    not(any(windows, test)),
    expect(
        dead_code,
        reason = "only the Windows pipe handler uses it in production; compiled everywhere so tests cover it"
    )
)]
fn line_accepted(
    won: bool,
    read: usize,
    finished_at: std::time::Instant,
    deadline: std::time::Instant,
) -> bool {
    won && read > 0 && finished_at < deadline
}

#[cfg(windows)]
mod platform {
    use std::ffi::OsStr;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::sync::Arc;
    use std::time::Instant;

    use windows_sys::Win32::Foundation::ERROR_PIPE_CONNECTED;
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
        PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    use crate::pipe_proto::IdleReadGuard;

    use super::line_accepted;

    /// Creates one pipe instance. The returned handle is a raw
    /// `HANDLE` (`*mut c_void`); callers own it.
    ///
    /// # Safety
    /// `name` must be NUL-terminated and outlive the call.
    unsafe fn make_pipe_instance(name: &[u16]) -> *mut std::ffi::c_void {
        unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                std::ptr::null(),
            )
        }
    }

    /// Binds the named pipe and serves request lines until the process
    /// exits (the thread is simply abandoned at shutdown). One instance
    /// per connection, handled on its own thread: the next instance is
    /// created before the current client is served, so accepting never
    /// waits behind a long-running request.
    pub(super) fn serve<F>(endpoint: &str, handle_line: F) -> bool
    where
        F: Fn(&str) -> String + Send + Sync + 'static,
    {
        let name: Vec<u16> = OsStr::new(endpoint)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `name` is NUL-terminated and outlives the serve loop.
        let first = unsafe { make_pipe_instance(&name) };
        if first == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return false;
        }
        // Raw handles cross into threads as `usize` (closures capture
        // disjoint fields, so a bare `*mut c_void` wrapper would not be
        // `Send`); ownership moves with each handle.
        let first_addr = first as usize;
        let handle_line = Arc::new(handle_line);
        let handlers = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let spawned = std::thread::Builder::new().spawn(move || {
            let mut server = first_addr;
            loop {
                // SAFETY: `server` is a valid pipe handle owned by this thread.
                let connected = unsafe { ConnectNamedPipe(server as _, std::ptr::null_mut()) };
                if connected == 0
                    && std::io::Error::last_os_error().raw_os_error()
                        != Some(i32::try_from(ERROR_PIPE_CONNECTED).unwrap_or(-1))
                {
                    // Close the current server instance handle (File
                    // drop) instead of leaking it on the way out.
                    // SAFETY: `server` is a valid pipe handle owned by
                    // this thread.
                    let _closed = unsafe { std::fs::File::from_raw_handle(server as _) };
                    break;
                }
                let accepted = server;
                // SAFETY: `name` outlives this loop (moved with the thread).
                let next = unsafe { make_pipe_instance(&name) };
                if next == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
                    // No next instance to serve on: the accepted client
                    // gets nothing, but its handle must still be closed
                    // (wrapping it in a File and dropping it does so)
                    // instead of leaking for the life of the process.
                    // SAFETY: `accepted` is a valid connected pipe handle.
                    let _closed = unsafe { std::fs::File::from_raw_handle(accepted as _) };
                    break;
                }
                server = next as usize;
                // Acquire the handler slot here, before spawning: on
                // rejection the raw handle is closed the same way rather
                // than leaking inside a thread that exits immediately.
                let Some(guard) = super::HandlerGuard::try_acquire(&handlers) else {
                    // SAFETY: `accepted` is a valid connected pipe handle.
                    let _closed = unsafe { std::fs::File::from_raw_handle(accepted as _) };
                    continue;
                };
                let handle_line = Arc::clone(&handle_line);
                // SAFETY: `accepted` is a valid connected pipe handle;
                // the File wrapper owns and closes it on drop. Creating
                // it before the spawn means a failed spawn drops the
                // closure (and this File) instead of leaking the handle.
                let file = unsafe { std::fs::File::from_raw_handle(accepted as _) };
                let spawned = std::thread::Builder::new().spawn(move || {
                    let _guard = guard;
                    // A client that connects and sends nothing must not
                    // hold this handler slot forever: the watchdog cancels
                    // the blocked read at the absolute deadline. The same
                    // deadline is re-checked below, so a byte-dripping
                    // client cannot finish its line past it either.
                    let deadline = Instant::now() + super::READ_TIMEOUT;
                    let idle_read = IdleReadGuard::install(deadline);
                    let mut line = String::new();
                    let read = {
                        let mut limited = BufReader::new(&file).take(super::MAX_REQUEST_BYTES);
                        limited.read_line(&mut line).unwrap_or(0)
                    };
                    // The read phase is over (line arrived, EOF, or the
                    // watchdog cancelled it): disarm before processing or
                    // writing, so a long `handle_line` is never cancelled.
                    // If the timeout claimed the race first, or the line
                    // only completed after the deadline (the drip case
                    // where the cancel lost the race), abort: drop the
                    // connection without calling `handle_line`.
                    let won = idle_read.as_ref().is_none_or(IdleReadGuard::disarm);
                    if !line_accepted(won, read, Instant::now(), deadline) {
                        return;
                    }
                    let mut outgoing = handle_line(line.trim());
                    outgoing.push('\n');
                    let _ = (&file).write_all(outgoing.as_bytes());
                    let _ = (&file).flush();
                });
                if spawned.is_err() {
                    // The closure (and the accepted File it owned) was
                    // dropped by the failed spawn; the HandlerGuard went
                    // with it, releasing the slot.
                    continue;
                }
            }
        });
        if spawned.is_err() {
            // The accept loop never started: close the first pipe
            // instance instead of leaking it, and report unbound.
            // SAFETY: `first_addr` is a valid pipe handle; the dropped
            // closure never took ownership of it.
            let _closed = unsafe { std::fs::File::from_raw_handle(first_addr as _) };
            return false;
        }
        true
    }
}

#[cfg(not(windows))]
mod platform {
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::net::UnixListener;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// Binds the Unix socket (clearing a stale socket file first when no
    /// live instance answers) and serves request lines on a thread per
    /// connection, so a long-running request never blocks the next
    /// client's connect.
    pub(super) fn serve<F>(endpoint: &str, handle_line: F) -> bool
    where
        F: Fn(&str) -> String + Send + Sync + 'static,
    {
        let path = Path::new(endpoint);
        if crate::pipe_proto::connect(endpoint).is_none()
            && path.exists()
            && std::fs::remove_file(path).is_err()
        {
            return false;
        }
        let listener = match UnixListener::bind(path) {
            Ok(listener) => listener,
            Err(_) => return false,
        };
        let handle_line = Arc::new(handle_line);
        let handlers = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        // `Builder` spawn (not `thread::spawn`, which panics on failure):
        // if the accept loop cannot start, report unbound instead of
        // taking the caller down; the failed closure drops the listener.
        let accept_spawned = std::thread::Builder::new().spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    continue;
                };
                // Acquire the handler slot here, before spawning: over-cap
                // connections are dropped in the accept loop, and the
                // guard moves into the handler thread (its drop there
                // releases the slot).
                let Some(guard) = super::HandlerGuard::try_acquire(&handlers) else {
                    drop(stream);
                    continue;
                };
                let handle_line = Arc::clone(&handle_line);
                // A failed handler spawn drops the closure (and with it
                // the stream and the handler-slot guard), so the client
                // is disconnected and the slot released; the accept loop
                // carries on with the next connection.
                let handler_spawned = std::thread::Builder::new().spawn(move || {
                    let _guard = guard;
                    // A failed clone loses this one client, never the server.
                    let Ok(mut reader_stream) = stream.try_clone() else {
                        return;
                    };
                    // Assemble the line against ONE absolute deadline
                    // (`super::READ_TIMEOUT`): each read gets only a
                    // short slice timeout (min(remaining, 1s)), so a
                    // slow-drip client sending a byte at a time cannot
                    // extend the budget the way a per-read timeout
                    // would. The 64 KiB cap applies while assembling.
                    let deadline = Instant::now() + super::READ_TIMEOUT;
                    let mut bytes: Vec<u8> = Vec::new();
                    let mut chunk = [0_u8; 8192];
                    let complete = loop {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            break false;
                        }
                        let slice = remaining.min(Duration::from_secs(1));
                        if reader_stream.set_read_timeout(Some(slice)).is_err() {
                            break false;
                        }
                        let cap = usize::try_from(super::MAX_REQUEST_BYTES).unwrap_or(usize::MAX);
                        let room = cap.saturating_sub(bytes.len());
                        if room == 0 {
                            break true;
                        }
                        let want = room.min(chunk.len());
                        match reader_stream.read(&mut chunk[..want]) {
                            Ok(0) => break !bytes.is_empty(),
                            Ok(read) => {
                                bytes.extend_from_slice(&chunk[..read]);
                                if let Some(newline) = bytes.iter().position(|byte| *byte == b'\n')
                                {
                                    // One request per connection: drop
                                    // anything past the first newline,
                                    // exactly as `read_line` would.
                                    bytes.truncate(newline + 1);
                                    break true;
                                }
                                if bytes.len() as u64 >= super::MAX_REQUEST_BYTES {
                                    break true;
                                }
                            }
                            Err(error)
                                if matches!(
                                    error.kind(),
                                    ErrorKind::WouldBlock | ErrorKind::TimedOut
                                ) =>
                            {
                                // Slice expired: loop to re-check the
                                // absolute deadline before reading again.
                                continue;
                            }
                            Err(_) => break false,
                        }
                    };
                    if !complete {
                        return;
                    }
                    let Ok(line) = String::from_utf8(bytes) else {
                        return;
                    };
                    let mut outgoing = handle_line(line.trim());
                    outgoing.push('\n');
                    let _ = stream.write_all(outgoing.as_bytes());
                    let _ = stream.flush();
                });
                if handler_spawned.is_err() {
                    continue;
                }
            }
        });
        accept_spawned.is_ok()
    }
}

#[cfg(test)]
mod tests;
