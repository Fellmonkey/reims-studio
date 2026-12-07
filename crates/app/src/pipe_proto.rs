//! Wire protocol and client transport for the single-instance pipe.
//!
//! Leaf module: envelope types, endpoint naming and the bounded-wait
//! client side (`try_request`). The serving side lives in `pipe_server`
//! and the command executor in `cli_cmd`; keeping the protocol separate
//! means neither depends on the other.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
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
    /// Explicit `--keymap` preset for the `key` command, when given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keymap: Option<reims_core::prelude::KeymapConfig>,
    /// `--keymap` carried a value that is neither preset.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keymap_invalid: bool,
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
            keymap: None,
            keymap_invalid: false,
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
            .map(std::path::PathBuf::from)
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

#[cfg(windows)]
pub(crate) fn connect(endpoint: &str) -> Option<std::fs::File> {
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
pub(crate) fn connect(endpoint: &str) -> Option<std::os::unix::net::UnixStream> {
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

#[cfg(test)]
mod tests {
    use crate::pipe_proto::PROTOCOL_VERSION;
    use crate::pipe_proto::Request;
    use crate::pipe_proto::Response;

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
}
