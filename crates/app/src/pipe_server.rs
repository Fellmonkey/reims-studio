//! Single-instance handoff between the GUI and `--cli` invocations.
//!
//! The running GUI listens on a per-portable-folder endpoint (Windows
//! named pipe, Linux Unix socket). A second launch — or a `--cli` command —
//! connects there when possible and asks the live instance instead of
//! starting a competing one; with no instance listening, commands run
//! directly in-process. Requests are one JSON object per line:
//! `{"v":1,"id":N,"cmd":"vm.status","args":[...]}` and replies mirror it
//! with `ok` plus `data` or `error`.
//!
//! Each connection is handled on its own thread: a long-running request
//! (suspend, bootstrap typing) must never make the instance look absent
//! to the next client, which would fall back to dialing QMP directly and
//! collide with the GUI's own QMP session.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::pipe_proto::{PROTOCOL_VERSION, Request, Response};

/// Client-side helpers re-exported so existing `pipe_server::…` paths in
/// `lib` keep working; the definitions live in the `pipe_proto` leaf.
pub(crate) use crate::pipe_proto::{endpoint_for_root, try_focus_existing};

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
pub(crate) fn serve(root: PathBuf, focus_requested: Arc<AtomicBool>) -> bool {
    let endpoint = endpoint_for_root(&root);
    platform::serve(&endpoint, move |line| {
        handle_line(&root, &focus_requested, line)
    })
}

/// Handles one request line: focus flips the flag the GUI tick consumes;
/// everything else dispatches through the shared CLI executor.
fn handle_line(root: &Path, focus_requested: &AtomicBool, line: &str) -> String {
    let request = match Request::decode(line) {
        Ok(request) => request,
        Err(error) => {
            return Response {
                v: PROTOCOL_VERSION,
                id: 0,
                ok: false,
                data: None,
                error: Some(error),
            }
            .encode();
        }
    };
    if request.cmd.iter().any(|part| part == "focus") && request.cmd.len() == 1 {
        focus_requested.store(true, Ordering::Relaxed);
        return Response {
            v: request.v,
            id: request.id,
            ok: true,
            data: Some(serde_json::json!({ "focused": true })),
            error: None,
        }
        .encode();
    }
    let flags = crate::cli_cmd::Flags {
        json: request.json,
        yes: request.yes,
        keymap: request.keymap,
        keymap_invalid: request.keymap_invalid,
    };
    let outcome = crate::cli_cmd::execute(root, &request.cmd, &request.args, &flags);
    Response {
        v: request.v,
        id: request.id,
        ok: outcome.code == 0,
        data: Some(outcome.data),
        error: (outcome.code != 0).then_some(outcome.human),
    }
    .encode()
}

#[cfg(windows)]
mod platform {
    use std::ffi::OsStr;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::sync::{Arc, Condvar, Mutex, MutexGuard};
    use std::time::Instant;

    use windows_sys::Win32::Foundation::{
        CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_PIPE_CONNECTED, FALSE,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows_sys::Win32::System::IO::CancelSynchronousIo;
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
        PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        crate::qmp::lock_unpoisoned(mutex)
    }

    /// Who currently owns the idle-read race: handler, watchdog, or neither.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum IdleWatch {
        Pending,
        Completed,
        TimedOut,
    }

    /// Owned duplicated thread handle: dropping it closes the handle, so
    /// whichever side `take()`s it out of the state slot is the only
    /// closer.
    struct DuplicatedThreadHandle(usize);

    impl Drop for DuplicatedThreadHandle {
        fn drop(&mut self) {
            // SAFETY: this wrapper is the sole owner of the duplicated
            // handle (see `IdleReadGuard::install`); it is closed once here.
            unsafe { CloseHandle(self.0 as _) };
        }
    }

    struct IdleState {
        watch: IdleWatch,
        handle: Option<DuplicatedThreadHandle>,
    }

    /// Interrupts a handler blocked indefinitely in its synchronous pipe
    /// read. Synchronous (`PIPE_WAIT`) pipe handles have no read-timeout
    /// API, so [`IdleReadGuard::install`] duplicates the handler thread's
    /// own handle into one mutex-owned state machine and spawns a
    /// watchdog against a deadline computed *before* the spawn: if the
    /// read has not finished by then, the watchdog claims `TimedOut`
    /// under the same mutex, takes the handle, calls
    /// `CancelSynchronousIo` on it (interrupting the pending read), and
    /// closes it outside the lock. The handler's `disarm()` claims
    /// `Completed` exactly once and reports whether it won; if the
    /// timeout claimed first, the handler aborts without processing.
    ///
    /// Ownership: the duplicated handle lives in the single
    /// `Mutex<IdleState>` slot; whoever `take()`s it under the mutex is
    /// the only closer — the watchdog on timeout, the handler otherwise
    /// — so it is closed exactly once and never used after close.
    /// Closing a duplicated thread handle does not affect the handler
    /// thread itself (its pseudo-handle is never closed).
    struct IdleReadGuard {
        state: Arc<(Mutex<IdleState>, Condvar)>,
    }

    impl IdleReadGuard {
        /// Duplicates the current thread's handle and starts the watchdog
        /// for the absolute `deadline`. Returns `None` only if duplication
        /// or the watchdog spawn fails, in which case the handler keeps the
        /// old timeout-free (still byte-capped) read behaviour rather than
        /// losing the connection.
        fn install(deadline: Instant) -> Option<Self> {
            let mut duplicated = std::ptr::null_mut();
            // SAFETY: `GetCurrentProcess`/`GetCurrentThread` return valid
            // pseudo-handles for this process/thread and `duplicated` is a
            // valid out-parameter. `DUPLICATE_SAME_ACCESS` turns the
            // thread pseudo-handle into a real handle with the same
            // access, owned by the slot below (pseudo-handles themselves
            // are never closed).
            let duplicated_ok = unsafe {
                let process = GetCurrentProcess();
                let thread = GetCurrentThread();
                DuplicateHandle(
                    process,
                    thread,
                    process,
                    &mut duplicated,
                    0,
                    FALSE,
                    DUPLICATE_SAME_ACCESS,
                )
            };
            if duplicated_ok == FALSE || duplicated.is_null() || duplicated == INVALID_HANDLE_VALUE
            {
                return None;
            }
            // The deadline is fixed before the watchdog spawns, so spawn
            // latency counts against the same budget the handler sees.
            let state = Arc::new((
                Mutex::new(IdleState {
                    watch: IdleWatch::Pending,
                    handle: Some(DuplicatedThreadHandle(duplicated as usize)),
                }),
                Condvar::new(),
            ));
            let watchdog_state = Arc::clone(&state);
            let spawned = std::thread::Builder::new().spawn(move || {
                let (mutex, cvar) = &*watchdog_state;
                let claimed = {
                    let mut state = lock(mutex);
                    loop {
                        if state.watch != IdleWatch::Pending {
                            break None;
                        }
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            state.watch = IdleWatch::TimedOut;
                            break state.handle.take();
                        }
                        let (guard, waited) = cvar
                            .wait_timeout(state, remaining)
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        state = guard;
                        if waited.timed_out() && state.watch == IdleWatch::Pending {
                            state.watch = IdleWatch::TimedOut;
                            break state.handle.take();
                        }
                    }
                };
                if let Some(handle) = claimed {
                    // No lock is held here: `take()` released the state
                    // mutex before the handle is used or closed.
                    // SAFETY: `take()` under the mutex made this thread
                    // the sole owner of the duplicated handle.
                    // `CancelSynchronousIo` runs before the RAII close,
                    // and the handle is never used afterwards.
                    unsafe { CancelSynchronousIo(handle.0 as _) };
                    drop(handle);
                }
            });
            if spawned.is_err() {
                // No watchdog will ever run: close the duplicated handle
                // via `take()` (its RAII drop) and proceed without one.
                let handle = lock(&state.0).handle.take();
                drop(handle);
                return None;
            }
            Some(Self { state })
        }

        /// Disarms the watchdog: the read phase is over, so a long
        /// `handle_line` (or the reply write) must never be cancelled.
        /// Claims `Completed` exactly once and returns whether this call
        /// won that claim; `false` means the timeout claimed first and
        /// the caller must abort the connection without processing.
        fn disarm(&self) -> bool {
            let (mutex, cvar) = &*self.state;
            let (won, handle) = {
                let mut state = lock(mutex);
                if state.watch == IdleWatch::Pending {
                    state.watch = IdleWatch::Completed;
                    (true, state.handle.take())
                } else {
                    (false, None)
                }
            };
            cvar.notify_all();
            // Closed outside the lock by the RAII drop.
            drop(handle);
            won
        }
    }

    impl Drop for IdleReadGuard {
        fn drop(&mut self) {
            // Best effort: claim completion (waking a still-waiting
            // watchdog so it exits) and close the handle if still owned.
            let _ = self.disarm();
        }
    }

    /// Whether a finished read may be processed: it must have won the
    /// watchdog race, carried a line, and finished before the absolute
    /// deadline. A slow-drip line that only completed past the deadline is
    /// dropped even when the watchdog could not cancel the pending read.
    pub(super) fn line_accepted(
        won: bool,
        read: usize,
        finished_at: Instant,
        deadline: Instant,
    ) -> bool {
        won && read > 0 && finished_at < deadline
    }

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
                        != Some(ERROR_PIPE_CONNECTED as i32)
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
                        let room = (super::MAX_REQUEST_BYTES as usize).saturating_sub(bytes.len());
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
        if accept_spawned.is_err() {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::pipe_server::Request;
    use crate::pipe_server::serve;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use crate::pipe_proto::PipeAttempt;
    use crate::pipe_proto::Response;
    use crate::pipe_proto::try_request;
    use std::path::Path;

    /// Retries `attempt` until it yields a value or a 5 s deadline passes,
    /// instead of sleeping a fixed slice and hoping the server thread has
    /// bound by then: fast when the pipe is already up, patient when the
    /// test runner is loaded, and a failure (not a hang) when it never is.
    fn connect_with_retry<T>(mut attempt: impl FnMut() -> Option<T>) -> T {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(value) = attempt() {
                return value;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "pipe never became connectable within 5s"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Sends `request` to the instance under `root`, retrying only while no
    /// instance is reachable. A reached-but-failing instance fails the test:
    /// the client must never retry it as if it were absent.
    fn request_with_retry(root: &Path, request: &Request) -> Response {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match try_request(root, request) {
                PipeAttempt::Answered(response) => return response,
                PipeAttempt::Failed(reason) => {
                    panic!("instance reached but did not answer: {reason}")
                }
                PipeAttempt::NoInstance => {}
            }
            assert!(
                std::time::Instant::now() < deadline,
                "pipe never became connectable within 5s"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// One endpoint for the platform under test: a unique named pipe on
    /// Windows, a socket file inside the returned temp dir elsewhere.
    fn test_endpoint(tag: &str) -> (tempfile::TempDir, String) {
        let directory = tempfile::tempdir().expect("temp dir");
        #[cfg(windows)]
        let endpoint = {
            let _ = &directory;
            let suffix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            format!(
                r"\\.\pipe\reims-studio-test-{tag}-{}-{suffix}",
                std::process::id()
            )
        };
        #[cfg(not(windows))]
        let endpoint = directory
            .path()
            .join(format!("reims-pipe-{tag}.sock"))
            .to_string_lossy()
            .into_owned();
        (directory, endpoint)
    }

    #[test]
    fn pipe_round_trip_answers_status_for_an_empty_root() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().to_path_buf();
        let focus = Arc::new(AtomicBool::new(false));
        assert!(serve(root.clone(), focus.clone()), "bind pipe");

        let request = Request::new(&["vm", "status"], Vec::new(), true, false);
        let response = request_with_retry(&root, &request);
        assert!(response.ok, "error: {:?}", response.error);
        let data = response.data.expect("data");
        assert_eq!(data["launched"], false);

        let focus_request = Request::new(&["focus"], Vec::new(), false, false);
        let focus_response = request_with_retry(&root, &focus_request);
        assert!(focus_response.ok);
        assert!(focus.load(Ordering::Relaxed));
    }

    /// Proves handlers are not serialized: a request whose line contains
    /// "block" parks its handler on a gate, and a fast request on a second
    /// connection must complete while the first is still held.
    #[test]
    fn pipe_serves_concurrent_requests_without_serializing_them() {
        use super::platform::serve as platform_serve;
        use std::io::{BufRead, BufReader, Write};
        use std::sync::{Condvar, Mutex};

        struct Gate {
            entered: bool,
            released: bool,
        }
        let gate = Arc::new((
            Mutex::new(Gate {
                entered: false,
                released: false,
            }),
            Condvar::new(),
        ));
        let handler_gate = Arc::clone(&gate);
        let _directory = tempfile::tempdir().expect("temp dir");
        #[cfg(windows)]
        let endpoint = {
            let suffix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            format!(
                r"\\.\pipe\reims-studio-test-{}-{suffix}",
                std::process::id()
            )
        };
        #[cfg(not(windows))]
        let endpoint = _directory
            .path()
            .join("reims-pipe-test.sock")
            .to_string_lossy()
            .into_owned();
        assert!(
            platform_serve(&endpoint, move |line: &str| {
                if line.contains("block") {
                    let (lock, cvar) = &*handler_gate;
                    let mut state = lock.lock().expect("gate lock");
                    state.entered = true;
                    cvar.notify_all();
                    // Timeout guard: a failed run must not hang forever.
                    while !state.released {
                        let (next, timeout) = cvar
                            .wait_timeout(state, Duration::from_secs(5))
                            .expect("gate wait");
                        state = next;
                        if timeout.timed_out() {
                            break;
                        }
                    }
                }
                format!("reply:{line}")
            }),
            "bind pipe"
        );

        let round_trip = |endpoint: &str, line: &str| -> String {
            let mut stream = connect_with_retry(|| crate::pipe_proto::connect(endpoint));
            stream
                .write_all(format!("{line}\n").as_bytes())
                .expect("write request");
            stream.flush().expect("flush request");
            let reader_stream = stream.try_clone().expect("clone pipe stream");
            let mut reader = BufReader::new(reader_stream);
            let mut reply = String::new();
            reader.read_line(&mut reply).expect("read reply");
            reply.trim().to_owned()
        };

        let block_done = Arc::new(AtomicBool::new(false));
        let block_thread = {
            let endpoint = endpoint.clone();
            let block_done = Arc::clone(&block_done);
            std::thread::spawn(move || {
                let reply = round_trip(&endpoint, "block please");
                assert_eq!(reply, "reply:block please");
                block_done.store(true, Ordering::SeqCst);
            })
        };
        // Wait until the blocking handler is actually parked on the gate.
        {
            let (lock, cvar) = &*gate;
            let mut state = lock.lock().expect("gate lock");
            while !state.entered {
                let (next, timeout) = cvar
                    .wait_timeout(state, Duration::from_secs(5))
                    .expect("entered wait");
                state = next;
                assert!(!timeout.timed_out(), "blocking handler never entered");
            }
        }

        let fast = round_trip(&endpoint, "fast");
        assert_eq!(fast, "reply:fast");
        assert!(
            !block_done.load(Ordering::SeqCst),
            "fast request completed only after the blocking one finished (serialized)"
        );

        {
            let (lock, cvar) = &*gate;
            let mut state = lock.lock().expect("gate lock");
            state.released = true;
            cvar.notify_all();
        }
        block_thread.join().expect("blocking request thread");
        assert!(block_done.load(Ordering::SeqCst));
    }

    /// A client that connects and sends nothing must not hold its handler
    /// slot forever: past the (test-shortened) read deadline the server
    /// aborts the connection and the next well-behaved client is still
    /// served normally. If the deadline did not interrupt the blocked read,
    /// the late `hello` below would be answered instead - failing the EOF
    /// assertion rather than hanging, because the write is what would wake
    /// the stuck handler.
    #[test]
    fn pipe_idle_client_is_disconnected_after_the_read_timeout() {
        use super::platform::serve as platform_serve;
        use std::io::{BufRead, BufReader, Write};

        let (_directory, endpoint) = test_endpoint("idle");
        assert!(
            platform_serve(&endpoint, |line: &str| format!("reply:{line}")),
            "bind pipe"
        );

        let mut idle = connect_with_retry(|| crate::pipe_proto::connect(&endpoint));
        // Send nothing, and wait past the 2 s test read timeout (plus
        // margin for the handler thread to start under load).
        std::thread::sleep(Duration::from_secs(4));

        let _ = idle.write_all(b"hello\n");
        let _ = idle.flush();
        let mut reply = String::new();
        let read = BufReader::new(&idle).read_line(&mut reply);
        assert!(
            matches!(read, Ok(0)) || read.is_err(),
            "idle connection should be closed by the server after the read \
             timeout, got reply {reply:?} (read: {read:?})"
        );
        assert!(
            reply.trim().is_empty(),
            "unexpected reply on the timed-out connection: {reply:?}"
        );
        drop(idle);

        // The slot freed and the server is healthy: a normal client
        // still gets its reply.
        let mut stream = connect_with_retry(|| crate::pipe_proto::connect(&endpoint));
        stream.write_all(b"hello\n").expect("write request");
        stream.flush().expect("flush request");
        let mut reply = String::new();
        BufReader::new(&stream)
            .read_line(&mut reply)
            .expect("read reply");
        assert_eq!(reply.trim(), "reply:hello");
    }

    /// Slow-drip guard for the absolute deadline on both platforms: one    /// byte every 600 ms keeps arriving inside any per-read slice, but the
    /// line must still die at the 2 s test deadline - the newline sent
    /// after it is never processed and the connection is closed.
    #[test]
    fn pipe_slow_drip_client_is_disconnected_at_the_absolute_deadline() {
        use super::platform::serve as platform_serve;
        use std::io::{BufRead, BufReader, Write};

        let (_directory, endpoint) = test_endpoint("drip");
        assert!(
            platform_serve(&endpoint, |line: &str| format!("reply:{line}")),
            "bind pipe"
        );

        let mut drip = connect_with_retry(|| crate::pipe_proto::connect(&endpoint));
        for byte in [b"a", b"b", b"c"] {
            std::thread::sleep(Duration::from_millis(600));
            let _ = drip.write_all(byte);
            let _ = drip.flush();
        }
        // Cross the 2 s absolute deadline, then finish the line.
        std::thread::sleep(Duration::from_millis(600));
        let _ = drip.write_all(b"\n");
        let _ = drip.flush();
        let mut reply = String::new();
        let read = BufReader::new(&drip).read_line(&mut reply);
        assert!(
            matches!(read, Ok(0)) || read.is_err(),
            "slow-drip connection should be closed at the absolute \
             deadline, got reply {reply:?} (read: {read:?})"
        );
        assert!(
            reply.trim().is_empty(),
            "the drip line must never be processed, got: {reply:?}"
        );
        drop(drip);

        let mut stream = connect_with_retry(|| crate::pipe_proto::connect(&endpoint));
        stream.write_all(b"hello\n").expect("write request");
        stream.flush().expect("flush request");
        let mut reply = String::new();
        BufReader::new(&stream)
            .read_line(&mut reply)
            .expect("read reply");
        assert_eq!(reply.trim(), "reply:hello");
    }

    /// The Windows handler's acceptance rule: a read only counts when the
    /// watchdog race was won, bytes arrived, and the line completed before
    /// the absolute deadline.
    #[cfg(windows)]
    #[test]
    fn a_line_completed_past_the_deadline_is_rejected() {
        use super::platform::line_accepted;
        use std::time::{Duration, Instant};

        let deadline = Instant::now();
        let before = deadline - Duration::from_millis(1);
        let after = deadline + Duration::from_millis(1);
        assert!(line_accepted(true, 5, before, deadline));
        assert!(
            !line_accepted(true, 5, after, deadline),
            "a slow-drip line that only completed past the deadline is dropped"
        );
        assert!(
            !line_accepted(false, 5, before, deadline),
            "the watchdog claimed the read first"
        );
        assert!(
            !line_accepted(true, 0, before, deadline),
            "EOF carries no line"
        );
    }
}
