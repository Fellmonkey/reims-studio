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
            .encode_or_error_frame();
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
        .encode_or_error_frame();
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
        .encode_or_error_frame();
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
        .encode_or_error_frame();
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
        .encode_or_error_frame();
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
