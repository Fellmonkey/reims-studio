//! Single-instance handoff between the GUI and `--cli` invocations.
//!
//! The running GUI listens on a per-portable-folder endpoint (Windows
//! named pipe, Linux Unix socket). A second launch — or a `--cli` command —
//! connects there when possible and asks the live instance instead of
//! starting a competing one; with no instance listening, commands run
//! directly in-process. Requests are one JSON object per line:
//! `{"v":1,"id":N,"cmd":"vm.status","args":[...]}` and replies mirror it
//! with `ok` plus `data` or `error`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::pipe_proto::{PROTOCOL_VERSION, Request, Response};

/// Client-side helpers re-exported so existing `pipe_server::…` paths in
/// `lib` keep working; the definitions live in the `pipe_proto` leaf.
pub(crate) use crate::pipe_proto::{endpoint_for_root, try_focus_existing};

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
    use std::io::{BufRead, BufReader, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;

    use windows_sys::Win32::Foundation::ERROR_PIPE_CONNECTED;
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    /// Binds the named pipe and serves request lines until the process
    /// exits (the thread is simply abandoned at shutdown).
    pub(super) fn serve<F>(endpoint: &str, handle_line: F) -> bool
    where
        F: FnMut(&str) -> String + Send + 'static,
    {
        let name: Vec<u16> = OsStr::new(endpoint)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `name` is NUL-terminated and outlives the whole loop below.
        let server = unsafe {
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
        };
        if server == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return false;
        }
        // The raw handle crosses into the serving thread as a `usize`
        // (closures capture disjoint fields, so a bare `*mut c_void` in a
        // wrapper struct would not be `Send`); ownership moves with it and
        // it is never closed (the thread serves until exit).
        let server_addr = server as usize;
        let mut handle_line = handle_line;
        std::thread::spawn(move || {
            let server = server_addr as *mut std::ffi::c_void;
            loop {
                // SAFETY: `server` is a valid pipe handle owned by this thread.
                let connected = unsafe { ConnectNamedPipe(server, std::ptr::null_mut()) };
                if connected == 0
                    && std::io::Error::last_os_error().raw_os_error()
                        != Some(ERROR_PIPE_CONNECTED as i32)
                {
                    break;
                }
                // SAFETY: `server` is a valid pipe handle owned by this thread
                // for the process lifetime; the File wrapper borrows it and is
                // forgotten each round so the raw handle stays reusable.
                let file = unsafe { std::fs::File::from_raw_handle(server as _) };
                let mut reader = BufReader::new(&file);
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) > 0 {
                    let response = handle_line(line.trim());
                    let mut outgoing = response;
                    outgoing.push('\n');
                    let _ = (&file).write_all(outgoing.as_bytes());
                    let _ = (&file).flush();
                }
                std::mem::forget(file);
                // SAFETY: client is done; disconnect keeps the handle reusable.
                unsafe {
                    DisconnectNamedPipe(server);
                }
            }
        });
        true
    }
}

#[cfg(not(windows))]
mod platform {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::path::Path;

    /// Binds the Unix socket (clearing a stale socket file first when no
    /// live instance answers) and serves request lines on a thread.
    pub(super) fn serve<F>(endpoint: &str, mut handle_line: F) -> bool
    where
        F: FnMut(&str) -> String + Send + 'static,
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
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    continue;
                };
                // A failed clone loses this one client, never the server.
                let Ok(reader_stream) = stream.try_clone() else {
                    continue;
                };
                let mut reader = BufReader::new(reader_stream);
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) > 0 {
                    let mut outgoing = handle_line(line.trim());
                    outgoing.push('\n');
                    let _ = stream.write_all(outgoing.as_bytes());
                    let _ = stream.flush();
                }
            }
        });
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

    use crate::pipe_proto::try_request;

    #[test]
    fn pipe_round_trip_answers_status_for_an_empty_root() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().to_path_buf();
        let focus = Arc::new(AtomicBool::new(false));
        assert!(serve(root.clone(), focus.clone()), "bind pipe");
        std::thread::sleep(Duration::from_millis(100));

        let request = Request::new(&["vm", "status"], Vec::new(), true, false);
        let response = try_request(&root, &request).expect("pipe answered");
        assert!(response.ok, "error: {:?}", response.error);
        let data = response.data.expect("data");
        assert_eq!(data["launched"], false);

        let focus_request = Request::new(&["focus"], Vec::new(), false, false);
        let focus_response = try_request(&root, &focus_request).expect("focus answered");
        assert!(focus_response.ok);
        assert!(focus.load(Ordering::Relaxed));
    }
}
