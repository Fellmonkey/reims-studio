//! Single-instance handoff between the GUI and `--cli` invocations.
//!
//! The running GUI listens on a per-portable-folder endpoint (Windows
//! named pipe, Linux Unix socket). A second launch — or a `--cli` command —
//! connects there when possible and asks the live instance instead of
//! starting a competing one; with no instance listening, commands run
//! directly in-process. Requests are one JSON object per line:
//! `{"v":2,"id":N,"cmd":"vm.status","args":[...],"vm":"other-vm"}` and
//! replies mirror it with `ok` plus `data` or `error`. Requests written
//! at protocol v1 (no `vm` field) still decode and target the default VM.
//!
//! Each connection is handled on its own thread: a long-running request
//! (suspend, bootstrap typing) must never make the instance look absent
//! to the next client, which would fall back to dialing QMP directly and
//! collide with the GUI's own QMP session.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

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
pub(crate) fn serve(
    root: PathBuf,
    focus_requested: Arc<AtomicBool>,
    op_inflight: Arc<AtomicBool>,
    vm_event: Arc<AtomicU8>,
) -> bool {
    let endpoint = endpoint_for_root(&root);
    platform::serve(&endpoint, move |line| {
        handle_line(&root, &focus_requested, &op_inflight, &vm_event, line)
    })
}

/// A VM lifecycle operation arriving over the pipe, by command words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VmPipeOp {
    Delete,
    Start,
    Restart,
    Resume,
    ForceStop,
    Create,
    Import,
    Set,
}

/// The lifecycle operation a request asks for, if any: `vm delete`,
/// `vm start` / `vm restart` / `vm resume` (the adoption event makes
/// the GUI start its guest bridge for the just-launched VM — the
/// tick's pidfile adoption alone missed pipe starts whenever the
/// stage gate did not fire), `vm force-stop`, `vm stop` carrying
/// `--force`, or a `vm create` / `vm import` / `vm set` (the last
/// three hold the in-flight flag for their whole run and raise the
/// inventory-rescan event on success).
fn vm_pipe_op(cmd: &[String], force: bool) -> Option<VmPipeOp> {
    match cmd {
        [verb, sub] if verb == "vm" && sub == "delete" => Some(VmPipeOp::Delete),
        [verb, sub] if verb == "vm" && sub == "start" => Some(VmPipeOp::Start),
        [verb, sub] if verb == "vm" && sub == "restart" => Some(VmPipeOp::Restart),
        [verb, sub] if verb == "vm" && sub == "resume" => Some(VmPipeOp::Resume),
        [verb, sub] if verb == "vm" && sub == "force-stop" => Some(VmPipeOp::ForceStop),
        [verb, sub] if verb == "vm" && sub == "stop" && force => Some(VmPipeOp::ForceStop),
        [verb, sub] if verb == "vm" && sub == "create" => Some(VmPipeOp::Create),
        [verb, sub] if verb == "vm" && sub == "import" => Some(VmPipeOp::Import),
        [verb, sub] if verb == "vm" && sub == "set" => Some(VmPipeOp::Set),
        _ => None,
    }
}

/// Handles one request line: focus flips the flag the GUI tick consumes;
/// everything else dispatches through the shared CLI executor.
fn handle_line(
    root: &Path,
    focus_requested: &AtomicBool,
    op_inflight: &AtomicBool,
    vm_event: &AtomicU8,
    line: &str,
) -> String {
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
    // Re-validate the v2 VM target here: the client validates its own
    // `--vm` flag, but a hand-crafted request must never reach a path
    // join. An unsafe name is a usage error in the reply, not a silent
    // run against some default.
    if let Some(vm) = &request.vm
        && !reims_core::contracts::is_safe_name(vm)
    {
        return Response {
            v: request.v,
            id: request.id,
            ok: false,
            data: None,
            error: Some(String::from(
                "--vm requires a VM folder name (a safe single path component)",
            )),
        }
        .encode();
    }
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
    // Liveness ping for `--background`/`--start-vm` second launches:
    // answer ok *without* setting the focus flag, so a background
    // relaunch against a live instance exits silently in the newcomer
    // and never steals focus here.
    if request.cmd.iter().any(|part| part == "ping") && request.cmd.len() == 1 {
        return Response {
            v: request.v,
            id: request.id,
            ok: true,
            data: Some(serde_json::json!({ "pong": true })),
            error: None,
        }
        .encode();
    }
    // `vm autoinstall start|resume`: the worker thread must live in
    // this (the GUI) process, so spawn it here and answer at once —
    // the direct execution path refuses GUI-less starts honestly.
    // The v2 `vm` field picks the VM (already re-validated above);
    // a v1 request without one serves the default VM.
    if request.cmd.len() == 2
        && request.cmd[0] == "vm"
        && request.cmd[1] == "autoinstall"
        && matches!(
            request.args.first().map(String::as_str),
            Some("start" | "resume")
        )
    {
        let resume = request.args.first().map(String::as_str) == Some("resume");
        let target_vm = request
            .vm
            .clone()
            .unwrap_or_else(|| String::from(reims_engine_mgr::DEFAULT_VM));
        let outcome = crate::cli_cmd::autoinstall_pipe_spawn(root, &target_vm, resume);
        return Response {
            v: request.v,
            id: request.id,
            ok: outcome.code == 0,
            data: Some(outcome.data),
            error: (outcome.code != 0).then_some(outcome.human),
        }
        .encode();
    }
    let flags = crate::cli_cmd::Flags {
        json: request.json,
        yes: request.yes,
        force: request.force,
        keep_files: request.keep_files,
        keymap: request.keymap,
        keymap_invalid: request.keymap_invalid,
        vm: request.vm,
        vm_invalid: false,
        ..Default::default()
    };
    let op = vm_pipe_op(&request.cmd, request.force);
    if op.is_some() {
        op_inflight.store(true, Ordering::Relaxed);
    }
    let outcome = crate::cli_cmd::execute(root, &request.cmd, &request.args, &flags);
    if op.is_some() {
        op_inflight.store(false, Ordering::Relaxed);
    }
    // First-launch automation: a successful pipe-driven start of a VM
    // whose saved config carries an accepted autoinstall intent (and
    // which was never started) spawns its worker right here, in the
    // GUI process. The GUI tick hook covers dashboard/wizard starts
    // of the active VM; this covers starts of any other VM by name.
    if outcome.code == 0
        && request.cmd.first().map(String::as_str) == Some("vm")
        && matches!(
            request.cmd.get(1).map(String::as_str),
            Some("start" | "restart")
        )
    {
        let target_vm = flags
            .vm
            .clone()
            .unwrap_or_else(|| String::from(reims_engine_mgr::DEFAULT_VM));
        crate::cli_cmd::autoinstall_after_vm_start(root, &target_vm);
    }
    // Record the just-finished lifecycle operation for the GUI tick to
    // consume (the next step; here it is only plumbing): 1 = deleted full,
    // 2 = deleted keep-files, 3 = started/restarted/resumed (adopt +
    // guest bridge), 4 = created/imported/changed
    // (the inventory is rescanned from disk on the next scan). Force-stop
    // raises no event, and a failed operation raises none either.
    if outcome.code == 0 {
        let event = match op {
            Some(VmPipeOp::Delete) => {
                if request.keep_files {
                    2
                } else {
                    1
                }
            }
            Some(VmPipeOp::Start | VmPipeOp::Restart | VmPipeOp::Resume) => 3,
            Some(VmPipeOp::Create | VmPipeOp::Import | VmPipeOp::Set) => 4,
            _ => 0,
        };
        if event != 0 {
            vm_event.store(event, Ordering::Relaxed);
        }
    }
    Response {
        v: request.v,
        id: request.id,
        ok: outcome.code == 0,
        data: Some(outcome.data),
        error: (outcome.code != 0).then_some(outcome.human),
    }
    .encode()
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
        assert!(
            serve(
                root.clone(),
                focus.clone(),
                Arc::new(AtomicBool::new(false)),
                Arc::new(std::sync::atomic::AtomicU8::new(0)),
            ),
            "bind pipe"
        );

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

    /// Two VM folders on a temp root, for the v2 `vm` target tests.
    fn write_two_vm_fixture(root: &Path) {
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        for name in [reims_engine_mgr::DEFAULT_VM, "other-vm"] {
            let vm_dir = root.join("vms").join(name);
            std::fs::create_dir_all(&vm_dir).expect("vm dir");
            let config = reims_core::prelude::VmConfig::new(name);
            std::fs::write(
                vm_dir.join("vm.toml"),
                toml::to_string(&config).expect("serialize"),
            )
            .expect("vm.toml");
            std::fs::write(vm_dir.join("disk.qcow2"), b"disk").expect("disk");
        }
    }

    /// Protocol v2: a request naming `other-vm` is executed against
    /// that VM by `handle_line` itself (no pipe round-trip needed to
    /// prove the target reaches the executor), and an unsafe name is
    /// refused in the reply instead of being executed.
    #[test]
    fn handle_line_targets_the_v2_vm_and_refuses_unsafe_names() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_two_vm_fixture(root);
        let flags = || {
            (
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicBool::new(false)),
                Arc::new(std::sync::atomic::AtomicU8::new(0)),
            )
        };

        let mut request = Request::new(&["vm", "status"], Vec::new(), true, false);
        request.vm = Some(String::from("other-vm"));
        let (focus, inflight, event) = flags();
        let reply = super::handle_line(root, &focus, &inflight, &event, &request.encode());
        let response = Response::decode(&reply).expect("reply decodes");
        assert!(response.ok, "error: {:?}", response.error);
        let data = response.data.expect("data");
        assert_eq!(data["name"], "other-vm");
        assert_eq!(data["launched"], false);

        // The same request without a vm still targets the default VM.
        let request = Request::new(&["vm", "status"], Vec::new(), true, false);
        let (focus, inflight, event) = flags();
        let reply = super::handle_line(root, &focus, &inflight, &event, &request.encode());
        let response = Response::decode(&reply).expect("reply decodes");
        assert!(response.ok, "error: {:?}", response.error);
        assert_eq!(
            response.data.expect("data")["name"],
            reims_engine_mgr::DEFAULT_VM
        );

        // An unsafe vm is a usage error in the reply, never executed:
        // hand-craft the line so no client-side validation can hide it.
        let (focus, inflight, event) = flags();
        let reply = super::handle_line(
            root,
            &focus,
            &inflight,
            &event,
            r#"{"v":2,"id":9,"cmd":["vm","status"],"args":[],"vm":"../escape"}"#,
        );
        let response = Response::decode(&reply).expect("reply decodes");
        assert!(!response.ok, "unsafe vm must be refused: {response:?}");
        assert!(
            response
                .error
                .as_ref()
                .expect("error")
                .contains("--vm requires a VM folder name"),
            "{response:?}"
        );
    }

    /// A `ping` answers ok but must never raise the focus flag: a
    /// `--background` second launch against this instance exits
    /// silently in the newcomer and leaves this window alone.
    #[test]
    fn pipe_ping_answers_without_requesting_focus() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().to_path_buf();
        let focus = Arc::new(AtomicBool::new(false));
        assert!(
            serve(
                root.clone(),
                focus.clone(),
                Arc::new(AtomicBool::new(false)),
                Arc::new(std::sync::atomic::AtomicU8::new(0)),
            ),
            "bind pipe"
        );

        let ping = Request::new(&["ping"], Vec::new(), false, false);
        let response = request_with_retry(&root, &ping);
        assert!(response.ok, "error: {:?}", response.error);
        let data = response.data.expect("data");
        assert_eq!(data["pong"], true);
        assert!(
            !focus.load(Ordering::Relaxed),
            "ping must not set the focus flag"
        );
    }

    /// A `vm delete` arriving over the pipe runs through the shared
    /// executor and records the lifecycle event for the GUI tick
    /// (1 = deleted full, 2 = deleted keep-files); the in-flight flag is
    /// cleared again by the time the reply lands.
    #[test]
    fn pipe_delete_records_the_vm_event() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().to_path_buf();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        let op_inflight = Arc::new(AtomicBool::new(false));
        let vm_event = Arc::new(std::sync::atomic::AtomicU8::new(0));
        assert!(
            serve(
                root.clone(),
                Arc::new(AtomicBool::new(false)),
                Arc::clone(&op_inflight),
                Arc::clone(&vm_event),
            ),
            "bind pipe"
        );

        let mut request = Request::new(&["vm", "delete"], Vec::new(), true, true);
        let response = request_with_retry(&root, &request);
        assert!(response.ok, "error: {:?}", response.error);
        let data = response.data.expect("data");
        assert_eq!(data["deleted"], true);
        assert_eq!(data["existed"], false);
        assert_eq!(vm_event.load(Ordering::Relaxed), 1);
        assert!(!op_inflight.load(Ordering::Relaxed));

        vm_event.store(0, Ordering::Relaxed);
        request.keep_files = true;
        let response = request_with_retry(&root, &request);
        assert!(response.ok, "error: {:?}", response.error);
        assert_eq!(vm_event.load(Ordering::Relaxed), 2);
        assert!(!op_inflight.load(Ordering::Relaxed));
    }

    #[test]
    fn vm_pipe_op_classifies_only_lifecycle_commands() {
        use super::{VmPipeOp, vm_pipe_op};
        let cmd = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "delete"]), false),
            Some(VmPipeOp::Delete)
        );
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "start"]), false),
            Some(VmPipeOp::Start)
        );
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "restart"]), false),
            Some(VmPipeOp::Restart)
        );
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "resume"]), false),
            Some(VmPipeOp::Resume)
        );
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "force-stop"]), false),
            Some(VmPipeOp::ForceStop)
        );
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "stop"]), true),
            Some(VmPipeOp::ForceStop)
        );
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "create"]), false),
            Some(VmPipeOp::Create)
        );
        assert_eq!(
            vm_pipe_op(&cmd(&["vm", "import"]), false),
            Some(VmPipeOp::Import)
        );
        assert_eq!(vm_pipe_op(&cmd(&["vm", "set"]), false), Some(VmPipeOp::Set));
        assert_eq!(vm_pipe_op(&cmd(&["vm", "stop"]), false), None);
        assert_eq!(vm_pipe_op(&cmd(&["vm", "status"]), true), None);
        assert_eq!(vm_pipe_op(&cmd(&["focus"]), true), None);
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

    /// Windows client parity regression: a server that accepts and
    /// answers far too late must surface as a timed-out `Failed`
    /// attempt from the client's own `IdleReadGuard` watchdog — not
    /// block the exchange until the late reply arrives (the old
    /// timeout-free behaviour), and never as `NoInstance`.
    #[cfg(windows)]
    #[test]
    fn windows_client_times_out_waiting_for_a_silent_server() {
        use super::platform::serve as platform_serve;
        use crate::pipe_proto::try_request_endpoint;
        use std::time::Instant;

        let (_directory, endpoint) = test_endpoint("silentclient");
        assert!(
            platform_serve(&endpoint, |line: &str| {
                // Answer far too late for the client's 400 ms budget.
                std::thread::sleep(Duration::from_secs(3));
                format!("reply:{line}")
            }),
            "bind pipe"
        );

        let request = Request::new(&["vm", "status"], Vec::new(), false, false);
        let started = Instant::now();
        let attempt = try_request_endpoint(&endpoint, &request, Duration::from_millis(400));
        assert!(
            matches!(
                &attempt,
                PipeAttempt::Failed(reason)
                    if reason.contains("timed out") && reason.contains("waiting for the instance reply")
            ),
            "silent server must time out as Failed, got {attempt:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "client waited for the late reply instead of timing out"
        );
    }

    /// The handler's acceptance rule: a read only counts when the
    /// watchdog race was won, bytes arrived, and the line completed before
    /// the absolute deadline.
    #[test]
    fn a_line_completed_past_the_deadline_is_rejected() {
        use super::line_accepted;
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
