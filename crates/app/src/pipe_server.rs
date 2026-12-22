//! Single-instance handoff between the GUI and `--cli` invocations.
//!
//! The running GUI listens on a per-portable-folder endpoint (Windows
//! named pipe, Linux Unix socket). A second launch — or a `--cli` command —
//! connects there when possible and asks the live instance instead of
//! starting a competing one; with no instance listening, commands run
//! directly in-process. Requests are one JSON object per line:
//! `{"v":2,"id":N,"cmd":"vm.status","args":[...],"vm":"other-vm"}` and
//! replies mirror it with `ok` plus `data` or `error`, an optional exit
//! `code` (usage survives the pipe), and an optional `human` terminal
//! rendering that older clients ignore. Requests written at protocol v1
//! (no `vm` field) still decode and target the default VM.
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
use crate::pipe_proto::{MAX_REQUEST_BYTES, PROTOCOL_VERSION, Request, Response};

/// Client-side helpers re-exported so existing `pipe_server::…` paths in
/// `lib` keep working; the definitions live in the `pipe_proto` leaf.
pub(crate) use crate::pipe_proto::{endpoint_for_root, try_focus_existing, try_ping_existing};

/// Concurrent handler threads; a connection arriving over the cap is
/// dropped instead of spawning unbounded threads.
const MAX_CONCURRENT_HANDLERS: usize = 64;

/// Requests that may wait for the update loop at once. One per handler
/// thread, so a burst of clients can never grow the queue past the
/// threads that feed it; a request arriving while it is full is answered
/// with a busy reply instead of being queued without limit.
pub(crate) const MAX_QUEUED_REQUESTS: usize = MAX_CONCURRENT_HANDLERS;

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

/// Deadline for writing one reply: a client that stops reading must not
/// pin a handler slot forever after the read guard was disarmed.
#[cfg(test)]
const WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
#[cfg(not(test))]
const WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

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
pub(crate) fn serve(root: PathBuf, requests: mpsc::Sender<PipeRequest>) -> bool {
    let endpoint = endpoint_for_root(&root);
    platform::serve(&endpoint, move |line| handle_line(&requests, line))
}

/// Turns one request line into a reply frame.
///
/// The request is forwarded to the update loop and this thread waits for
/// the reducer's answer; a request the loop no longer accepts (shutdown),
/// one that arrives while its bounded queue is full (answered busy, with
/// an operational-failure code) or one whose reply channel closed early
/// still gets a well-formed error frame instead of a dropped connection.
/// Protocol decode errors are answered here, before any request exists to
/// forward.
fn handle_line(requests: &mpsc::Sender<PipeRequest>, line: &str) -> String {
    let request = match Request::decode(line) {
        Ok(request) => request,
        Err(error) => {
            return error_frame(PROTOCOL_VERSION, 0, error);
        }
    };
    let (reply, reply_rx) = std::sync::mpsc::channel();
    let forwarded = PipeRequest { request, reply };
    // Keep the frame identity for the "closed before answering" error: a
    // send failure hands the whole request back through the error.
    let (v, id) = (forwarded.request.v, forwarded.request.id);
    match requests.try_send(forwarded) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(_)) => return busy_frame(v, id),
        Err(mpsc::error::TrySendError::Closed(returned)) => {
            let request = returned.request;
            return error_frame(
                request.v,
                request.id,
                String::from("the running instance is shutting down"),
            );
        }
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
        code: None,
        human: None,
    }
    .encode_or_error_frame()
}

/// The dedicated reply for a request that arrived while the update loop's
/// bounded queue was full: it was not accepted, so say busy with the
/// operational-failure exit code instead of dropping the connection or
/// queueing without limit.
fn busy_frame(v: u32, id: u64) -> String {
    Response {
        v,
        id,
        ok: false,
        data: None,
        error: Some(format!(
            "the running instance is busy ({MAX_QUEUED_REQUESTS} requests already queued); retry shortly"
        )),
        code: Some(1),
        human: None,
    }
    .encode_or_error_frame()
}

/// The dedicated reply for a request line that hit [`MAX_REQUEST_BYTES`]
/// before its newline: parsing the truncated JSON would only produce a
/// confusing EOF error, and the unread remainder is never a request.
fn oversized_request_frame() -> String {
    Response {
        v: PROTOCOL_VERSION,
        id: 0,
        ok: false,
        data: None,
        error: Some(format!(
            "request too large: one request line may be at most {MAX_REQUEST_BYTES} bytes"
        )),
        code: Some(2),
        human: None,
    }
    .encode_or_error_frame()
}

/// Whether a finished request read hit the byte cap before its newline.
/// Such a line is truncated, so it must be answered as too large instead
/// of being parsed (the old behaviour replied with a JSON EOF error, and
/// on Windows the rest of the line stayed unread).
fn request_is_truncated(read: usize, ends_with_newline: bool) -> bool {
    read >= MAX_REQUEST_BYTES && !ends_with_newline
}

/// `ERROR_NO_DATA`: the client connected and closed before the server
/// accepted the instance.
const ERROR_NO_DATA_CODE: i32 = 232;

/// Whether a failed `ConnectNamedPipe` is a transient client event
/// (client gone: recreate the instance and keep accepting) instead of a
/// dead server (stop). `ERROR_PIPE_CONNECTED` is not a failure and is
/// handled as an accepted client before this check.
#[cfg_attr(
    not(any(windows, test)),
    expect(
        dead_code,
        reason = "only the Windows accept loop uses it in production; compiled everywhere so tests cover it"
    )
)]
fn connect_failure_is_transient(raw: Option<i32>) -> bool {
    raw == Some(ERROR_NO_DATA_CODE)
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

    use windows_sys::Win32::Foundation::{ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
        PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    use crate::pipe_proto::IdleReadGuard;

    use super::{connect_failure_is_transient, line_accepted, request_is_truncated};

    /// Creates one pipe instance. The returned handle is a raw
    /// `HANDLE` (`*mut c_void`); callers own it.
    ///
    /// `first` adds `FILE_FLAG_FIRST_PIPE_INSTANCE`: without it a second
    /// GUI's `CreateNamedPipeW` succeeds on the same name and both accept
    /// loops would serve the endpoint. Later instances of this server must
    /// not set it (it fails while any instance of the name exists).
    ///
    /// # Safety
    /// `name` must be NUL-terminated and outlive the call.
    unsafe fn make_pipe_instance(name: &[u16], first: bool) -> *mut std::ffi::c_void {
        let open_mode = if first {
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            PIPE_ACCESS_DUPLEX
        };
        unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open_mode,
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
        let first = unsafe { make_pipe_instance(&name, true) };
        if first == INVALID_HANDLE_VALUE {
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
                if connected == 0 {
                    let error = std::io::Error::last_os_error().raw_os_error();
                    if error != Some(i32::try_from(ERROR_PIPE_CONNECTED).unwrap_or(-1)) {
                        // Close the current server instance handle (File
                        // drop) instead of leaking it on the way out.
                        // SAFETY: `server` is a valid pipe handle owned by
                        // this thread.
                        let _closed = unsafe { std::fs::File::from_raw_handle(server as _) };
                        if !connect_failure_is_transient(error) {
                            break;
                        }
                        // A client connected and closed before acceptance:
                        // recreate the instance and keep accepting.
                        // SAFETY: `name` outlives this loop.
                        let next = unsafe { make_pipe_instance(&name, false) };
                        if next == INVALID_HANDLE_VALUE {
                            break;
                        }
                        server = next as usize;
                        continue;
                    }
                }
                let accepted = server;
                // SAFETY: `name` outlives this loop (moved with the thread).
                let next = unsafe { make_pipe_instance(&name, false) };
                if next == INVALID_HANDLE_VALUE {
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
                        let mut limited =
                            BufReader::new(&file).take(super::MAX_REQUEST_BYTES as u64);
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
                    let outgoing = if request_is_truncated(read, line.ends_with('\n')) {
                        super::oversized_request_frame()
                    } else {
                        let mut outgoing = handle_line(line.trim());
                        outgoing.push('\n');
                        outgoing
                    };
                    // The reply write gets its own deadline: a client that
                    // stops reading must not pin this slot forever now that
                    // the read guard is disarmed.
                    let write_guard = IdleReadGuard::install(Instant::now() + super::WRITE_TIMEOUT);
                    let _ = (&file).write_all(outgoing.as_bytes());
                    let _ = (&file).flush();
                    drop(write_guard);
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
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::request_is_truncated;

    /// How long a server waits for the endpoint lock before giving up: the
    /// holder only probes, unlinks a stale socket and binds.
    const ENDPOINT_LOCK_WAIT: Duration = Duration::from_secs(5);

    /// Binds the Unix socket and serves request lines on a thread per
    /// connection, so a long-running request never blocks the next
    /// client's connect.
    ///
    /// A leftover socket file from a dead instance is only unlinked after
    /// a probe proved nobody answers on it, and the probe/unlink/bind runs
    /// under `<endpoint>.lock`: a concurrent server can never have its
    /// live socket unlinked in the probe window (the old probe-then-unlink
    /// was exactly that TOCTOU). The socket directory is created `0700`
    /// (and only chmodded when this user owns it) and the socket `0600`:
    /// the `/tmp` fallback must not be world-connectable.
    pub(super) fn serve<F>(endpoint: &str, handle_line: F) -> bool
    where
        F: Fn(&str) -> String + Send + Sync + 'static,
    {
        let path = Path::new(endpoint);
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            // Create owner-only from the start (the umask cannot open it
            // up) instead of creating it with the default mode and fixing
            // it afterwards.
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            if builder.create(parent).is_err() {
                return false;
            }
            // The directory can sit under the shared temp fallback: chmod
            // only one this user owns, and refuse a foreign-owned one (its
            // owner could swap the socket out from under us).
            let owned = match crate::pipe_proto::current_uid() {
                Some(uid) => std::fs::metadata(parent).is_ok_and(|metadata| metadata.uid() == uid),
                // Ownership unknown ($HOME unset): the chmod below only
                // succeeds when it really is ours.
                None => true,
            };
            if !owned {
                return false;
            }
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
        let Some(listener) = bind_listener(path, ENDPOINT_LOCK_WAIT) else {
            return false;
        };
        // User-only even when the surrounding directory is shared.
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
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
                    let (complete, oversized) = loop {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            break (false, false);
                        }
                        let slice = remaining.min(Duration::from_secs(1));
                        if reader_stream.set_read_timeout(Some(slice)).is_err() {
                            break (false, false);
                        }
                        let room = super::MAX_REQUEST_BYTES.saturating_sub(bytes.len());
                        if room == 0 {
                            break (true, true);
                        }
                        let want = room.min(chunk.len());
                        match reader_stream.read(&mut chunk[..want]) {
                            Ok(0) => break (!bytes.is_empty(), false),
                            Ok(read) => {
                                bytes.extend_from_slice(&chunk[..read]);
                                if let Some(newline) = bytes.iter().position(|byte| *byte == b'\n')
                                {
                                    // One request per connection: drop
                                    // anything past the first newline,
                                    // exactly as `read_line` would.
                                    bytes.truncate(newline + 1);
                                    break (true, false);
                                }
                                if bytes.len() >= super::MAX_REQUEST_BYTES {
                                    break (true, true);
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
                            Err(_) => break (false, false),
                        }
                    };
                    if !complete {
                        return;
                    }
                    let outgoing = if oversized
                        || request_is_truncated(bytes.len(), bytes.last() == Some(&b'\n'))
                    {
                        super::oversized_request_frame()
                    } else {
                        let Ok(line) = String::from_utf8(bytes) else {
                            return;
                        };
                        let mut outgoing = handle_line(line.trim());
                        outgoing.push('\n');
                        outgoing
                    };
                    // The reply write is bounded too: a client that stops
                    // reading must not pin this handler thread forever.
                    let _ = stream.set_write_timeout(Some(super::WRITE_TIMEOUT));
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

    /// Binds `path`, clearing only a stale socket file: probe, unlink and
    /// bind run under `<path>.lock`, so a concurrent server can never have
    /// its live socket unlinked in the probe window. `None` when a live
    /// instance owns the socket or the lock cannot be taken within `wait`.
    pub(super) fn bind_listener(path: &Path, wait: Duration) -> Option<UnixListener> {
        match UnixListener::bind(path) {
            Ok(listener) => Some(listener),
            Err(error) if error.kind() == ErrorKind::AddrInUse => {
                let _lock = crate::fsutil::FileLock::acquire(
                    &crate::fsutil::sibling_path(path, "lock"),
                    wait,
                )
                .ok()??;
                // Re-probed under the lock: only a socket nobody answers on
                // is stale. A live instance keeps its file.
                if UnixStream::connect(path).is_ok() {
                    return None;
                }
                std::fs::remove_file(path).ok()?;
                // No second unlink: a bind that loses again to a concurrent
                // server gives up instead of deleting the winner's socket.
                UnixListener::bind(path).ok()
            }
            Err(_) => None,
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod helper_tests {
    use super::{MAX_REQUEST_BYTES, connect_failure_is_transient, request_is_truncated};

    /// A line that fills the cap without its newline is truncated and must
    /// be answered as too large; a newline at exactly the cap (or a short
    /// final line at EOF) is a complete request.
    #[test]
    fn a_request_that_fills_the_cap_without_a_newline_is_truncated() {
        assert!(request_is_truncated(MAX_REQUEST_BYTES, false));
        assert!(
            !request_is_truncated(MAX_REQUEST_BYTES, true),
            "a newline at exactly the cap is a complete line"
        );
        assert!(
            !request_is_truncated(MAX_REQUEST_BYTES - 1, false),
            "a short final line at EOF is complete"
        );
        assert!(!request_is_truncated(0, false));
    }

    /// `ERROR_NO_DATA` (the client connected and closed) is transient: the
    /// accept loop recreates the instance. Anything else stays fatal, and
    /// `ERROR_PIPE_CONNECTED` is a client, not a failure.
    #[test]
    fn only_error_no_data_is_a_transient_connect_failure() {
        assert!(connect_failure_is_transient(Some(232)));
        assert!(!connect_failure_is_transient(Some(535)));
        assert!(!connect_failure_is_transient(Some(5)));
        assert!(!connect_failure_is_transient(None));
    }

    /// The request queue is bounded: a full queue answers busy with the
    /// operational-failure code instead of dropping the client or waiting
    /// for room, and a closed queue still answers "shutting down".
    #[test]
    fn a_full_request_queue_answers_busy_and_a_closed_one_shutting_down() {
        use crate::pipe_bridge::PipeRequest;
        use crate::pipe_proto::{Request, Response};

        let (requests, inbox) = tokio::sync::mpsc::channel::<PipeRequest>(1);
        let line = Request::new(&["vm", "status"], Vec::new(), false, false)
            .encode()
            .expect("request encodes");
        // One queued request fills a capacity of one.
        let (reply, _reply_rx) = std::sync::mpsc::channel();
        requests
            .try_send(PipeRequest {
                request: Request::new(&["ping"], Vec::new(), false, false),
                reply,
            })
            .expect("the first request is queued");

        let busy = Response::decode(&super::handle_line(&requests, &line))
            .expect("the busy reply is a valid frame");
        assert!(!busy.ok, "a request that was not queued is not a success");
        assert_eq!(busy.code, Some(1), "busy is an operational failure");
        assert!(
            busy.error.expect("busy names itself").contains("busy"),
            "the client is told to retry"
        );

        drop(inbox);
        let closed = Response::decode(&super::handle_line(&requests, &line))
            .expect("the closed reply is a valid frame");
        assert!(!closed.ok);
        assert!(
            closed
                .error
                .expect("closed names itself")
                .contains("shutting down")
        );
    }

    /// Two servers on one endpoint: the first owns it (on Windows through
    /// FILE_FLAG_FIRST_PIPE_INSTANCE, on Unix through the live-socket probe),
    /// so the second reports unbound instead of double-serving.
    #[test]
    fn a_second_server_cannot_own_the_same_endpoint() {
        let directory = tempfile::tempdir().expect("temp dir");
        let endpoint = crate::pipe_proto::endpoint_for_root(directory.path());
        assert!(
            super::platform::serve(&endpoint, |line| line.to_owned()),
            "the first server binds"
        );
        assert!(
            !super::platform::serve(&endpoint, |line| line.to_owned()),
            "the endpoint already has an owner"
        );
    }

    /// A request line past the shared cap is answered with the dedicated
    /// "request too large" error instead of a truncated-JSON EOF error.
    #[test]
    fn an_oversized_request_line_is_answered_with_too_large() {
        use std::io::{BufRead, BufReader, Write};

        let directory = tempfile::tempdir().expect("temp dir");
        let endpoint = crate::pipe_proto::endpoint_for_root(directory.path());
        assert!(super::platform::serve(&endpoint, |line| line.to_owned()));
        let mut client = crate::pipe_proto::connect(&endpoint).expect("connect");
        // Exactly the cap, without a trailing newline: the server answers as
        // soon as it has a full buffer. Writing more than it reads would make
        // the server close with unread bytes, and Unix then resets the
        // connection before the reply can be read (Windows buffers it).
        let oversized = vec![b'a'; super::MAX_REQUEST_BYTES];
        let _ = client.write_all(&oversized);
        let _ = client.flush();
        let mut reply = String::new();
        BufReader::new(client)
            .read_line(&mut reply)
            .expect("read reply");
        assert!(reply.contains("request too large"), "{reply}");
    }

    /// A client that stops reading must not pin its handler slot: the
    /// reply write gets its own deadline, the handler returns, and the
    /// connection is closed (the draining reader reaches EOF).
    #[test]
    fn a_client_that_stops_reading_does_not_pin_its_handler_forever() {
        use std::io::{BufRead, BufReader, Write};
        use std::sync::mpsc;
        use std::time::Duration;

        let directory = tempfile::tempdir().expect("temp dir");
        let endpoint = crate::pipe_proto::endpoint_for_root(directory.path());
        // Far beyond any pipe/socket buffer, so the write really blocks.
        assert!(super::platform::serve(&endpoint, |_line| "x".repeat(1024 * 1024)));
        let mut client = crate::pipe_proto::connect(&endpoint).expect("connect");
        client.write_all(b"hello\n").expect("write request");
        client.flush().expect("flush request");
        // Do not read for longer than the (test-shortened) write deadline.
        std::thread::sleep(Duration::from_secs(3));

        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(client);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            let _ = done.send(());
        });
        finished.recv_timeout(Duration::from_secs(10)).expect(
            "the handler closed the connection after its write deadline; without one it blocks forever",
        );
    }

    #[cfg(not(windows))]
    mod unix {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::{UnixListener, UnixStream};

        /// A live instance's socket is never unlinked by a second server:
        /// the bind fails, the probe succeeds, and the socket stays.
        #[test]
        fn a_live_socket_is_not_unlinked_by_a_second_server() {
            let directory = tempfile::tempdir().expect("temp dir");
            let endpoint = directory.path().join("live.sock");
            let listener = UnixListener::bind(&endpoint).expect("bind live");
            assert!(
                !super::super::platform::serve(&endpoint.to_string_lossy(), |line| {
                    line.to_owned()
                }),
                "a live endpoint is not bound twice"
            );
            assert!(endpoint.exists(), "the live instance's socket survives");
            assert!(UnixStream::connect(&endpoint).is_ok());
            drop(listener);
        }

        /// A leftover socket file from a dead instance is replaced, and the
        /// created socket directory/socket are user-only.
        #[test]
        fn a_stale_socket_is_replaced_with_user_only_permissions() {
            let directory = tempfile::tempdir().expect("temp dir");
            let shared = directory.path().join("shared");
            std::fs::create_dir(&shared).expect("shared dir");
            std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755))
                .expect("loosen shared dir");
            let stale = shared.join("stale.sock");
            let listener = UnixListener::bind(&stale).expect("bind stale");
            drop(listener);
            assert!(stale.exists(), "the abandoned socket file stays behind");

            let socket_dir = shared.join("reims-studio");
            let endpoint = socket_dir.join("pipe.sock");
            assert!(
                super::super::platform::serve(&endpoint.to_string_lossy(), |line| {
                    line.to_owned()
                }),
                "a stale socket is replaced"
            );
            let dir_mode = std::fs::metadata(&socket_dir)
                .expect("socket dir")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700, "the socket dir is private");
            let socket_mode = std::fs::metadata(&endpoint)
                .expect("socket")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(socket_mode, 0o600, "the socket is user-only");
        }

        /// Stale-socket cleanup runs under the endpoint lock: while
        /// another server holds it, nothing is unlinked or bound; once
        /// released, the stale file is replaced by a live socket.
        #[cfg(unix)]
        #[test]
        fn stale_socket_cleanup_is_serialized_by_the_endpoint_lock() {
            use std::time::Duration;

            let directory = tempfile::tempdir().expect("temp dir");
            let endpoint = directory.path().join("locked.sock");
            let stale = UnixListener::bind(&endpoint).expect("bind stale");
            drop(stale);
            let lock_path = crate::fsutil::sibling_path(&endpoint, "lock");
            let held = crate::fsutil::FileLock::try_acquire(&lock_path)
                .expect("lock file opens")
                .expect("the endpoint lock is free");

            assert!(
                super::super::platform::bind_listener(&endpoint, Duration::from_millis(50))
                    .is_none(),
                "a held lock keeps the cleanup from running"
            );
            assert!(endpoint.exists(), "the locked server left the socket alone");
            assert!(
                UnixStream::connect(&endpoint).is_err(),
                "nothing was bound while the lock was held"
            );

            drop(held);
            let listener =
                super::super::platform::bind_listener(&endpoint, Duration::from_millis(50))
                    .expect("the stale socket is replaced once the lock is free");
            assert!(
                UnixStream::connect(&endpoint).is_ok(),
                "the new socket is live"
            );
            drop(listener);
        }
    }
}
