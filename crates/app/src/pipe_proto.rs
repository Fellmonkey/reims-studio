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
/// Connect grace for the Windows named-pipe client (`WaitNamedPipeW`).
#[cfg(windows)]
const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
/// Total grace for reaching a live instance that is still starting up
/// (binding its endpoint) or whose handler thread is slow to answer (a
/// bootstrap typing run takes seconds). The server is thread-per-connection
/// now, so a busy handler no longer serializes later clients; this grace
/// covers startup and slow handlers alike. Without it a just-launching or
/// busy GUI looks absent and the caller falls back to dialing QMP
/// directly — where it collides with the GUI's own session.
const CONNECT_GRACE: Duration = Duration::from_secs(5);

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
        let temp = std::env::temp_dir();
        let base = socket_base_dir(std::env::var_os("XDG_RUNTIME_DIR").as_deref(), &temp);
        base.join(format!("reims-studio-{short}.sock"))
            .to_string_lossy()
            .into_owned()
    }
}

/// Socket directory for the non-Windows endpoint: an absolute
/// `XDG_RUNTIME_DIR`, else the fallback (the temp directory). A relative
/// or otherwise invalid `XDG_RUNTIME_DIR` is ignored, mirroring the
/// absolute-path filter in `actions::ctl::qmp_runtime_dir`, so a stray
/// relative value cannot scatter sockets into the working directory.
#[cfg(not(windows))]
fn socket_base_dir(
    xdg_runtime_dir: Option<&std::ffi::OsStr>,
    fallback: &Path,
) -> std::path::PathBuf {
    xdg_runtime_dir
        .filter(|value| Path::new(value).is_absolute())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| fallback.to_path_buf())
}

/// One client attempt against the single-instance endpoint.
#[derive(Debug)]
pub(crate) enum PipeAttempt {
    /// No instance was reached (nothing listening, connect refused): the
    /// caller may run the command itself.
    NoInstance,
    /// The instance answered; its response decides the outcome.
    Answered(Response),
    /// A connection was established but the exchange failed (timeout,
    /// disconnect, malformed reply). The caller must not run the command
    /// again: the instance may still be executing it.
    Failed(String),
}

impl PipeAttempt {
    /// Pure decision for one attempt: only a connect that never reached an
    /// instance may fall back to in-process execution. Once connected, a
    /// failure is reported instead of retried elsewhere, because a second
    /// run would open a second QMP session against the same VM.
    fn classify(connected: bool, exchange: Result<Response, String>) -> Self {
        match (connected, exchange) {
            (false, _) => Self::NoInstance,
            (true, Ok(response)) => Self::Answered(response),
            (true, Err(reason)) => Self::Failed(reason),
        }
    }
}

/// How long the client waits for the instance's reply. Generous: a
/// long-running command (suspend, bootstrap typing) can take minutes.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Sends one request to the instance serving `root`, if any answers within
/// the connect timeout.
pub(crate) fn try_request(root: &Path, request: &Request) -> PipeAttempt {
    try_request_endpoint(&endpoint_for_root(root), request, REQUEST_TIMEOUT)
}

/// [`try_request`] against an explicit endpoint and reply timeout, so tests
/// can talk to a local listener with a short timeout.
fn try_request_endpoint(endpoint: &str, request: &Request, read_timeout: Duration) -> PipeAttempt {
    let Some(mut stream) = connect(endpoint) else {
        return PipeAttempt::classify(false, Err(String::new()));
    };
    #[cfg(not(windows))]
    {
        let _ = stream.set_read_timeout(Some(read_timeout));
        let _ = stream.set_write_timeout(Some(read_timeout));
    }
    #[cfg(windows)]
    let _ = read_timeout;
    PipeAttempt::classify(true, exchange(&mut stream, request))
}

/// Writes one request line and reads one reply line over an established
/// connection. Every failure here is a busy/unresponsive instance, not an
/// absent one: the connection was already accepted.
fn exchange(
    stream: &mut (impl std::io::Read + Write),
    request: &Request,
) -> Result<Response, String> {
    let mut outgoing = request.encode();
    outgoing.push('\n');
    stream
        .write_all(outgoing.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|error| format!("cannot send the request: {error}"))?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|error| format!("no reply from the instance: {error}"))?;
    if line.trim().is_empty() {
        return Err(String::from(
            "the instance closed the connection without a reply",
        ));
    }
    Response::decode(line.trim())
}

/// Asks the running instance (if any) to focus its window. Returns whether
/// an instance answered.
pub(crate) fn try_focus_existing(root: &Path) -> bool {
    let request = Request::new(&["focus"], Vec::new(), false, false);
    matches!(
        try_request(root, &request),
        PipeAttempt::Answered(response) if response.ok
    )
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
    // SAFETY: `name` is NUL-terminated and outlives the calls. Retry in
    // slices until the grace deadline: a just-starting or busy instance
    // must look "busy", not "absent".
    let deadline = std::time::Instant::now() + CONNECT_GRACE;
    loop {
        let waited = unsafe { WaitNamedPipeW(name.as_ptr(), CONNECT_TIMEOUT.as_millis() as u32) };
        if waited != 0 {
            // SAFETY: plain synchronous open of an existing pipe instance.
            // No FILE_FLAG_OVERLAPPED: the returned `File` is read
            // synchronously and would never complete an overlapped read.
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
            if handle != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
                // SAFETY: `handle` is a live file/pipe handle owned by the returned File.
                return Some(unsafe { std::fs::File::from_raw_handle(handle as _) });
            }
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(not(windows))]
pub(crate) fn connect(endpoint: &str) -> Option<std::os::unix::net::UnixStream> {
    use std::os::unix::net::UnixStream;

    // Mirror the Windows wait: give a just-launching (or busy) instance a
    // grace period to bind the socket before reporting "no instance".
    let deadline = std::time::Instant::now() + CONNECT_GRACE;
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

    /// The fallback rule: in-process execution only when no instance was
    /// reached. A connected-but-silent endpoint must surface as `Failed`
    /// (the caller reports it), never as `NoInstance` (the caller runs the
    /// command a second time while the instance still executes it).
    #[test]
    fn only_an_unreached_instance_allows_the_in_process_fallback() {
        use crate::pipe_proto::PipeAttempt;

        let unreached = PipeAttempt::classify(false, Err(String::from("connection refused")));
        assert!(matches!(unreached, PipeAttempt::NoInstance));

        let response = Response {
            v: PROTOCOL_VERSION,
            id: 1,
            ok: true,
            data: None,
            error: None,
        };
        let answered = PipeAttempt::classify(true, Ok(response));
        assert!(matches!(answered, PipeAttempt::Answered(reply) if reply.ok));

        let timed_out = PipeAttempt::classify(true, Err(String::from("timed out")));
        assert!(
            matches!(timed_out, PipeAttempt::Failed(reason) if reason.contains("timed out")),
            "a reached instance that timed out is a failure, not an absence"
        );
    }

    /// A listener that accepts and never answers must be reported as a
    /// failed attempt after the short test timeout, not as "no instance".
    #[cfg(not(windows))]
    #[test]
    fn silent_server_is_a_failure_not_an_absent_instance() {
        use crate::pipe_proto::PipeAttempt;
        use crate::pipe_proto::try_request_endpoint;
        use std::os::unix::net::UnixListener;
        use std::time::Duration;

        let directory = tempfile::tempdir().expect("temp dir");
        let endpoint = directory
            .path()
            .join("silent.sock")
            .to_string_lossy()
            .into_owned();
        let listener = UnixListener::bind(&endpoint).expect("bind silent server");
        let server = std::thread::spawn(move || {
            let (_stream, _) = listener.accept().expect("accept");
            // Hold the connection open without replying until the client
            // has given up, then drop it.
            std::thread::sleep(Duration::from_millis(500));
        });

        let request = Request::new(&["vm", "status"], Vec::new(), false, false);
        let attempt = try_request_endpoint(&endpoint, &request, Duration::from_millis(150));
        assert!(
            matches!(attempt, PipeAttempt::Failed(_)),
            "silent server must be a failure, got {attempt:?}"
        );
        server.join().expect("silent server thread");
    }

    #[cfg(not(windows))]
    #[test]
    fn socket_dir_requires_an_absolute_xdg_runtime_dir() {
        use crate::pipe_proto::socket_base_dir;
        use std::path::{Path, PathBuf};

        let fallback = Path::new("/tmp/fallback");
        assert_eq!(
            socket_base_dir(Some(std::ffi::OsStr::new("/run/user/1000")), fallback),
            PathBuf::from("/run/user/1000")
        );
        // Relative or empty values are ignored, like an unset variable.
        for invalid in ["relative/dir", "", ".", "run/user"] {
            assert_eq!(
                socket_base_dir(Some(std::ffi::OsStr::new(invalid)), fallback),
                fallback.to_path_buf(),
                "{invalid:?} must fall back"
            );
        }
        assert_eq!(socket_base_dir(None, fallback), fallback.to_path_buf());
    }
}
