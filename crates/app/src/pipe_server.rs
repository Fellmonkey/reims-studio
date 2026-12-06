//! Single-instance handoff between the GUI and `--cli` invocations.
//!
//! The running GUI listens on a per-portable-folder endpoint (Windows
//! named pipe, Linux Unix socket). A second launch — or a `--cli` command —
//! connects there when possible and asks the live instance instead of
//! starting a competing one; with no instance listening, commands run
//! directly in-process. Requests are one JSON object per line:
//! `{"v":1,"id":N,"cmd":"vm.status","args":[...]}` and replies mirror it
//! with `ok` plus `data` or `error`.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Protocol version of the pipe request/response envelope.
pub(crate) const PROTOCOL_VERSION: u32 = 1;
/// How long a client waits for the pipe to appear before giving up and
/// running the command itself (or launching the GUI).
const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);

/// One command request from a `--cli` invocation to the running GUI.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Request {
    /// Envelope version; must equal [`PROTOCOL_VERSION`].
    pub v: u32,
    /// Caller-chosen correlation id, echoed in the reply.
    pub id: u64,
    /// Command path words, e.g. `["vm", "status"]`.
    pub cmd: Vec<String>,
    /// Positional arguments after the command path.
    pub args: Vec<String>,
    /// Whether the caller wants machine-readable output (informational for
    /// the server; the reply data is structured either way).
    #[serde(default)]
    pub json: bool,
    /// Destructive-operation confirmation (`--yes`).
    #[serde(default)]
    pub yes: bool,
}

/// The reply to a [`Request`].
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Response {
    /// Envelope version.
    pub v: u32,
    /// Correlation id from the request.
    pub id: u64,
    /// Whether the command succeeded.
    pub ok: bool,
    /// Structured result on success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    /// Human-readable failure on `ok == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Request {
    /// Builds a request for `cmd` with a fixed id of 1 (clients are
    /// one-shot: one request, one reply, disconnect).
    pub(crate) fn new(cmd: &[&str], args: Vec<String>, json: bool, yes: bool) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id: 1,
            cmd: cmd.iter().map(|part| (*part).to_owned()).collect(),
            args,
            json,
            yes,
        }
    }

    /// Serializes the request as one JSON line (without the newline).
    pub(crate) fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Parses one request line; mismatched versions are rejected.
    pub(crate) fn decode(line: &str) -> Result<Request, String> {
        let request: Request =
            serde_json::from_str(line).map_err(|error| format!("invalid request: {error}"))?;
        if request.v != PROTOCOL_VERSION {
            return Err(format!("unsupported pipe protocol version {}", request.v));
        }
        Ok(request)
    }
}

impl Response {
    /// Serializes the reply as one JSON line (without the newline).
    pub(crate) fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Parses one reply line.
    pub(crate) fn decode(line: &str) -> Result<Response, String> {
        serde_json::from_str(line).map_err(|error| format!("invalid response: {error}"))
    }
}

/// The endpoint name for a portable folder: a short hash keeps different
/// portable copies (C:, D:, test fixtures) from seeing each other's GUI.
pub(crate) fn endpoint_for_root(root: &Path) -> String {
    let hash = reims_engine_mgr::sha256_bytes(root.to_string_lossy().as_bytes());
    let short: String = hash.chars().take(8).collect();
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\reims-studio-{short}")
    }
    #[cfg(not(windows))]
    {
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join(format!("reims-studio-{short}.sock"))
            .to_string_lossy()
            .into_owned()
    }
}

/// Sends one request to the instance serving `root`, if any answers within
/// the connect timeout. `None` means no live instance: callers fall back
/// to running the command (or the GUI) themselves.
pub(crate) fn try_request(root: &Path, request: &Request) -> Option<Response> {
    let endpoint = endpoint_for_root(root);
    let mut stream = connect(&endpoint)?;
    let mut outgoing = request.encode();
    outgoing.push('\n');
    stream.write_all(outgoing.as_bytes()).ok()?;
    stream.flush().ok()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    if line.trim().is_empty() {
        return None;
    }
    Response::decode(line.trim()).ok()
}

/// Asks the running instance (if any) to focus its window. Returns whether
/// an instance answered.
pub(crate) fn try_focus_existing(root: &Path) -> bool {
    let request = Request::new(&["focus"], Vec::new(), false, false);
    try_request(root, &request).is_some_and(|response| response.ok)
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
fn connect(endpoint: &str) -> Option<std::fs::File> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;

    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING};
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;

    let name: Vec<u16> = std::ffi::OsStr::new(endpoint)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `name` is NUL-terminated and outlives the calls.
    let waited = unsafe { WaitNamedPipeW(name.as_ptr(), CONNECT_TIMEOUT.as_millis() as u32) };
    if waited == 0 {
        return None;
    }
    // SAFETY: plain synchronous open of an existing pipe instance. No
    // FILE_FLAG_OVERLAPPED: the returned `File` is read synchronously and
    // would never complete an overlapped read.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: `handle` is a live file/pipe handle owned by the returned File.
    Some(unsafe { std::fs::File::from_raw_handle(handle as _) })
}

#[cfg(not(windows))]
fn connect(endpoint: &str) -> Option<std::os::unix::net::UnixStream> {
    use std::os::unix::net::UnixStream;

    // Mirror the Windows wait: give a just-launching instance a grace
    // period to bind the socket before reporting "no instance".
    let deadline = std::time::Instant::now() + CONNECT_TIMEOUT;
    loop {
        match UnixStream::connect(endpoint) {
            Ok(stream) => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
                return Some(stream);
            }
            Err(_) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return None,
        }
    }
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
        if super::connect(endpoint).is_none()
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
    use super::*;

    #[test]
    fn request_response_round_trip_and_version_gate() {
        let request = Request::new(&["vm", "status"], vec![String::from("--json")], true, false);
        let encoded = request.encode();
        let decoded = Request::decode(&encoded).expect("decode request");
        assert_eq!(decoded, request);

        let response = Response {
            v: PROTOCOL_VERSION,
            id: request.id,
            ok: true,
            data: Some(serde_json::json!({ "launched": false })),
            error: None,
        };
        let decoded = Response::decode(&response.encode()).expect("decode response");
        assert_eq!(decoded, response);

        let mut future = request.clone();
        future.v = PROTOCOL_VERSION + 1;
        assert!(Request::decode(&future.encode()).is_err());
    }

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
