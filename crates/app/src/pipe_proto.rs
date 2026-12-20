//! Wire protocol and client transport for the single-instance pipe.
//!
//! Leaf module: envelope types, endpoint naming and the bounded-wait
//! client side (`try_request`). The serving side lives in `pipe_server`
//! and the command executor in `cli_cmd`; keeping the transport separate
//! means the client side never depends on the serving side. The one piece
//! of CLI vocabulary the envelope names is
//! [`crate::cli_cmd::CommandOptions`], the typed per-command option group
//! carried by [`Request::options`].

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::time::Duration;

/// Protocol version of the pipe request/response envelope written by
/// this build. Version 2 adds the optional `vm` request field; version 3
/// adds the per-command option groups: the `options` field carries a
/// [`crate::cli_cmd::CommandOptions`] (`keymap` preset, `update check`
/// channel, `compact` extended-L2 choice and the `data migrate` switches),
/// replacing the older per-field encoding that silently dropped options
/// the client had parsed.
/// [`Request::decode`] accepts every version from
/// [`MIN_PROTOCOL_VERSION`] to this one (older requests simply lack the
/// newer fields), while an older GUI rejects a newer request with its
/// existing version-gate error.
pub(crate) const PROTOCOL_VERSION: u32 = 3;
/// The oldest pipe protocol version this build accepts on decode.
pub(crate) const MIN_PROTOCOL_VERSION: u32 = 1;
/// How long a client waits for the pipe to appear before giving up and
/// running the command itself (or launching the GUI).
/// Connect grace for the Windows named-pipe client (`WaitNamedPipeW`).
#[cfg(windows)]
const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
/// Total grace for reaching a live instance that is still starting up
/// (binding its endpoint) or whose handler thread is slow to answer (a
/// suspended-VM migration takes seconds). The server is thread-per-connection
/// now, so a busy handler no longer serializes later clients; this grace
/// covers startup and slow handlers alike. Without it a just-launching or
/// busy GUI looks absent and the caller falls back to dialing QMP
/// directly — where it collides with the GUI's own session.
const CONNECT_GRACE: Duration = Duration::from_secs(5);
/// Short spin for an endpoint that does not exist at all: a just-launching
/// instance binds within this window, so only a demonstrably busy
/// endpoint (pipe exists, every instance taken) earns the full grace
/// above. Without the split, every headless `--cli` invocation burned
/// the whole grace before running in-process.
const CONNECT_SPIN: Duration = Duration::from_millis(300);

/// One command request from a `--cli` invocation to the running GUI.
///
/// `Deserialize` is implemented by hand below over [`RequestWire`]: the
/// protocol-v2 flat `keymap`/`keymap_invalid` fields are decoded into the
/// canonical [`Request::options`] group instead of being silently ignored.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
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
    /// Power off at once (`--force` on `vm stop`, or `vm force-stop`).
    #[serde(default)]
    pub force: bool,
    /// Keep the VM's own folder on delete (`--keep-files`).
    #[serde(default)]
    pub keep_files: bool,
    /// Explicit `--vm` target (protocol v2); `None` (also the v1
    /// default when the field is absent) means the default VM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vm: Option<String>,
    /// Per-command option group (protocol v3): the parsed `--keymap`,
    /// `--channel`, `--extended-l2`/`--no-extended-l2` or `data migrate`
    /// switches, including an invalid value or a conflict of two groups, so
    /// the serving side can rebuild the executor's flags exactly as the
    /// client parsed them. Internally tagged by `kind` (see
    /// [`crate::cli_cmd::CommandOptions`]); `None` is skipped on the wire, so
    /// requests without per-command options match the older encoding.
    #[serde(
        default,
        skip_serializing_if = "crate::cli_cmd::CommandOptions::is_none"
    )]
    pub options: crate::cli_cmd::CommandOptions,
}

/// Wire shape of [`Request`]: the envelope fields plus the protocol-v2 flat
/// `keymap`/`keymap_invalid` spelling, which the canonical [`Request`] no
/// longer carries. Only the hand-written `Deserialize` impl uses it; the
/// legacy fields are never serialized back.
#[derive(serde::Deserialize)]
struct RequestWire {
    v: u32,
    id: u64,
    cmd: Vec<String>,
    args: Vec<String>,
    #[serde(default)]
    json: bool,
    #[serde(default)]
    yes: bool,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    keep_files: bool,
    #[serde(default)]
    vm: Option<String>,
    #[serde(default)]
    options: crate::cli_cmd::CommandOptions,
    /// Protocol-v2 spelling of `--keymap`: a flat optional preset.
    #[serde(default)]
    keymap: Option<reims_core::prelude::KeymapConfig>,
    /// Protocol-v2 marker: the `--keymap` value named no preset.
    #[serde(default)]
    keymap_invalid: bool,
}

impl<'de> serde::Deserialize<'de> for Request {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire: RequestWire = serde::Deserialize::deserialize(deserializer)?;
        // Protocol v2 carried `--keymap` as two flat fields instead of the v3
        // option group. Fold them into the one representation the executor
        // reads, but only when the request has no v3 group: a v3 client's
        // explicit options always win over a stray legacy field.
        let options = match wire.options {
            crate::cli_cmd::CommandOptions::None
                if wire.keymap.is_some() || wire.keymap_invalid =>
            {
                crate::cli_cmd::CommandOptions::Keymap {
                    keymap: wire.keymap,
                    invalid: wire.keymap_invalid,
                }
            }
            options => options,
        };
        Ok(Self {
            v: wire.v,
            id: wire.id,
            cmd: wire.cmd,
            args: wire.args,
            json: wire.json,
            yes: wire.yes,
            force: wire.force,
            keep_files: wire.keep_files,
            vm: wire.vm,
            options,
        })
    }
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
    /// Terminal rendering of `data`, for clients that print text.
    ///
    /// Additive in protocol v3: older peers ignore the unknown field and
    /// older replies decode with `None` (the client then falls back to its
    /// previous behaviour, printing nothing for a served success). Machine
    /// consumers (`--json`, MCP) read `data` and ignore this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human: Option<String>,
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
            force: false,
            keep_files: false,
            vm: None,
            options: crate::cli_cmd::CommandOptions::None,
        }
    }

    /// Serializes the request as one JSON line (without the newline).
    ///
    /// # Errors
    ///
    /// Returns the serializer error. An empty frame would desync the pipe
    /// protocol, so callers must not send a fallback in its place.
    pub(crate) fn encode(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|error| format!("cannot encode request: {error}"))
    }

    /// Parses one request line; versions outside the accepted range
    /// (`MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION`) are rejected. A v1
    /// request carries no `vm` field and decodes with `vm: None`.
    pub(crate) fn decode(line: &str) -> Result<Request, String> {
        let request: Request =
            serde_json::from_str(line).map_err(|error| format!("invalid request: {error}"))?;
        if !(MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION).contains(&request.v) {
            return Err(format!("unsupported pipe protocol version {}", request.v));
        }
        Ok(request)
    }
}

impl Response {
    /// Serializes the reply as one JSON line (without the newline).
    ///
    /// # Errors
    ///
    /// Returns the serializer error; an empty frame would desync the pipe
    /// protocol, so callers on the serving side use
    /// [`encode_or_error_frame`](Self::encode_or_error_frame).
    pub(crate) fn encode(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|error| format!("cannot encode response: {error}"))
    }

    /// Serializes the reply, falling back to a minimal valid error frame
    /// when serialization fails. The fields are scalars, so a failure is
    /// theoretical, but an empty frame would desync the client: the
    /// fallback stays a well-formed response with the same version and id.
    pub(crate) fn encode_or_error_frame(&self) -> String {
        self.encode().unwrap_or_else(|_| {
            format!(
                "{{\"v\":{},\"id\":{},\"ok\":false,\"error\":\"reply could not be encoded\"}}",
                self.v, self.id
            )
        })
    }

    /// Parses one reply line.
    pub(crate) fn decode(line: &str) -> Result<Response, String> {
        serde_json::from_str(line).map_err(|error| format!("invalid response: {error}"))
    }
}

/// Pure Windows spelling normalization for the endpoint key: folds case
/// and separators, strips the `\\?\` extended-length prefix (folding
/// `\\?\UNC\server\share\...` back to the plain `\\server\share\...`
/// UNC spelling), and trims trailing separators — except the drive
/// root (`c:\`) and the `\\server\share` floor of a UNC root, which
/// must survive trimming.
///
/// Compiled on every platform (not `cfg(windows)`) so the unit tests
/// exercise the same code on non-Windows runners; only Windows
/// endpoint naming calls it in production.
#[cfg_attr(
    not(any(windows, test)),
    expect(
        dead_code,
        reason = "only Windows endpoint naming uses it in production; compiled everywhere so tests cover it"
    )
)]
pub(crate) fn normalize_windows_root_key(root: &str) -> String {
    // Fold separators first so `//?/UNC/...` spellings hit the same
    // prefix checks, then fold case before looking for the
    // (case-insensitive) extended-length prefixes.
    let lowered = root.replace('/', "\\").to_lowercase();
    let without_extended = if let Some(rest) = lowered.strip_prefix(r"\\?\unc\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = lowered.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        lowered
    };
    // The floor is the shortest key that still names the same root:
    // `c:\` for a drive root, `\\server\share` for a UNC root, and the
    // first character (or nothing, for an empty key) otherwise.
    let bytes = without_extended.as_bytes();
    let floor = if bytes.starts_with(b"\\\\") {
        let rest = &without_extended[2..];
        let mut floor = without_extended.len();
        if let Some(server_end) = rest.find('\\') {
            let share_start = server_end + 1;
            if let Some(share_end) = rest[share_start..].find('\\') {
                floor = 2 + share_start + share_end;
            }
        }
        floor
    } else if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'\\'
    {
        3
    } else if without_extended.is_empty() {
        0
    } else {
        1
    };
    let mut key = without_extended;
    while key.len() > floor && key.ends_with('\\') {
        key.pop();
    }
    key
}

/// The endpoint name for a portable folder: a short hash keeps different
/// portable copies (C:, D:, test fixtures) from seeing each other's GUI.
///
/// The hashed key is the canonicalized root when the path exists, so
/// spelling variants of one folder (relative vs absolute, symlinks,
/// and on Windows case, trailing separators or the `\\?\` prefix)
/// hash to one endpoint instead of splitting into two GUI instances.
/// A root that does not exist yet (or cannot be canonicalized) falls
/// back to the path as given, still Windows-normalized there.
pub(crate) fn endpoint_for_root(root: &Path) -> String {
    let canonical = crate::fsutil::canonical_or_self(root);
    let spelling = canonical.to_string_lossy();
    #[cfg(windows)]
    let key = normalize_windows_root_key(&spelling);
    #[cfg(not(windows))]
    let key = spelling.into_owned();
    let hash = reims_engine_mgr::sha256_bytes(key.as_bytes());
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
    crate::fsutil::xdg_runtime_dir(xdg_runtime_dir, fallback)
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

/// How long the client waits for the instance's reply for most commands.
/// Generous: a long-running command (an unattended install) can take minutes.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// How long the client waits for a long-running command's reply: a
/// `vm suspend` / `vm resume` migration scales with the VM's RAM and
/// disk speed (a 10.5 GiB vmstate already exceeded the default 120 s on
/// an 8 GiB host), and a `vm create` / `vm import` downloads an
/// installer or converts a disk, so these four commands get a much
/// longer budget instead of the default. Everything else keeps
/// [`REQUEST_TIMEOUT`]; see [`reply_timeout_for`].
const LONG_REQUEST_TIMEOUT: Duration = Duration::from_secs(900);

/// The reply timeout for one parsed command path.
///
/// `command` is the exact token path after `--cli` parsing (the
/// `path` from `cli_cmd::parse_cli`, carried as `Request::cmd`): the
/// same tokens the dispatcher matches on, with every flag already
/// stripped wherever it appeared. Only the exact two-token paths
/// `["vm", "suspend"]`, `["vm", "resume"]`, `["vm", "create"]` and
/// `["vm", "import"]` get the long timeout — no substring matching, so
/// e.g. `vm discard-suspend` keeps the default. All other commands
/// (including `focus`/`ping`) keep [`REQUEST_TIMEOUT`].
pub(crate) fn reply_timeout_for(command: &[String]) -> Duration {
    match command {
        [verb, sub]
            if verb == "vm"
                && matches!(sub.as_str(), "suspend" | "resume" | "create" | "import") =>
        {
            LONG_REQUEST_TIMEOUT
        }
        _ => REQUEST_TIMEOUT,
    }
}

/// Sends one request to the instance serving `root`, if any answers within
/// the connect timeout.
pub(crate) fn try_request(root: &Path, request: &Request) -> PipeAttempt {
    try_request_endpoint(
        &endpoint_for_root(root),
        request,
        reply_timeout_for(&request.cmd),
    )
}

/// [`try_request`] against an explicit endpoint and reply timeout, so tests
/// can talk to a local listener with a short timeout.
pub(crate) fn try_request_endpoint(
    endpoint: &str,
    request: &Request,
    read_timeout: Duration,
) -> PipeAttempt {
    let Some(mut stream) = connect(endpoint) else {
        return PipeAttempt::classify(false, Err(String::new()));
    };
    #[cfg(not(windows))]
    {
        // The `let _` discards are deliberate: failing to *set* a
        // timeout does not mean the instance is absent, so proceed with
        // the exchange anyway (with whatever timeout the kernel
        // defaults to) instead of misreporting a reached instance as
        // `NoInstance` and running the command a second time
        // in-process. Any exchange error still classifies as `Failed`.
        let _ = stream.set_read_timeout(Some(read_timeout));
        let _ = stream.set_write_timeout(Some(read_timeout));
        PipeAttempt::classify(true, exchange(&mut stream, request))
    }
    #[cfg(windows)]
    {
        // Synchronous (`PIPE_WAIT`) pipe handles have no read-timeout
        // API, so bound the whole exchange with [`IdleReadGuard`]:
        // its watchdog cancels this thread's blocked write/read at the
        // deadline instead of letting a wedged instance block the
        // client forever. If the timeout claimed the race first the
        // attempt is a timeout failure — never `NoInstance`, which
        // would run the command again while the instance may still be
        // executing it.
        let deadline = std::time::Instant::now() + read_timeout;
        let guard = IdleReadGuard::install(deadline);
        let result = exchange(&mut stream, request);
        // `None` means the guard could not be installed (duplication
        // or watchdog spawn failed); proceed with the unguarded
        // exchange result rather than losing a reached instance.
        let won = guard.as_ref().is_none_or(IdleReadGuard::disarm);
        if won {
            PipeAttempt::classify(true, result)
        } else {
            PipeAttempt::Failed(String::from("timed out waiting for the instance reply"))
        }
    }
}

/// Writes one request line and reads one reply line over an established
/// connection. Every failure here is a busy/unresponsive instance, not an
/// absent one: the connection was already accepted.
fn exchange(
    stream: &mut (impl std::io::Read + Write),
    request: &Request,
) -> Result<Response, String> {
    let mut outgoing = request
        .encode()
        .map_err(|error| format!("cannot send the request: {error}"))?;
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

/// Pings the running instance (if any) without asking it to focus.
/// Returns whether an instance answered. Used by `--background` /
/// `--start-vm` second launches, which must stay silent and must not
/// steal focus from the running instance.
pub(crate) fn try_ping_existing(root: &Path) -> bool {
    let request = Request::new(&["ping"], Vec::new(), false, false);
    matches!(
        try_request(root, &request),
        PipeAttempt::Answered(response) if response.ok
    )
}

// ---------------------------------------------------------------------
// Windows idle-read watchdog (moved from `pipe_server`, where the
// serving side uses it for blocked handler reads; the client side
// above uses the same guard to bound its exchange). Synchronous
// pipe handles have no read-timeout API on either side.
// ---------------------------------------------------------------------

#[cfg(windows)]
use std::sync::{Arc, Condvar, Mutex};
#[cfg(windows)]
use std::time::Instant;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{
    CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, FALSE, INVALID_HANDLE_VALUE,
};
#[cfg(windows)]
use windows_sys::Win32::System::IO::CancelSynchronousIo;
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};

/// Who currently owns the idle-read race: handler, watchdog, or neither.
#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum IdleWatch {
    Pending,
    Completed,
    TimedOut,
}

/// Owned duplicated thread handle: dropping it closes the handle, so
/// whichever side `take()`s it out of the state slot is the only
/// closer.
#[cfg(windows)]
struct DuplicatedThreadHandle(usize);

#[cfg(windows)]
impl Drop for DuplicatedThreadHandle {
    fn drop(&mut self) {
        // SAFETY: this wrapper is the sole owner of the duplicated
        // handle (see `IdleReadGuard::install`); it is closed once here.
        unsafe { CloseHandle(self.0 as _) };
    }
}

#[cfg(windows)]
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
#[cfg(windows)]
pub(crate) struct IdleReadGuard {
    state: Arc<(Mutex<IdleState>, Condvar)>,
}

#[cfg(windows)]
impl IdleReadGuard {
    /// Duplicates the current thread's handle and starts the watchdog
    /// for the absolute `deadline`. Returns `None` only if duplication
    /// or the watchdog spawn fails, in which case the handler keeps the
    /// old timeout-free (still byte-capped) read behaviour rather than
    /// losing the connection.
    pub(crate) fn install(deadline: Instant) -> Option<Self> {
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
        if duplicated_ok == FALSE || duplicated.is_null() || duplicated == INVALID_HANDLE_VALUE {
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
                let mut state = crate::qmp::lock_unpoisoned(mutex);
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
            let handle = crate::qmp::lock_unpoisoned(&state.0).handle.take();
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
    pub(crate) fn disarm(&self) -> bool {
        let (mutex, cvar) = &*self.state;
        let (won, handle) = {
            let mut state = crate::qmp::lock_unpoisoned(mutex);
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

#[cfg(windows)]
impl Drop for IdleReadGuard {
    fn drop(&mut self) {
        // Best effort: claim completion (waking a still-waiting
        // watchdog so it exits) and close the handle if still owned.
        let _ = self.disarm();
    }
}

#[cfg(windows)]
pub(crate) fn connect(endpoint: &str) -> Option<std::fs::File> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;

    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, GetLastError};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING};
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;

    let name: Vec<u16> = std::ffi::OsStr::new(endpoint)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `name` is NUL-terminated and outlives the calls. Retry in
    // slices: a short spin while the pipe does not exist yet (no
    // instance, or one still starting), the full grace once the pipe
    // demonstrably exists but every instance is busy
    // (ERROR_SEM_TIMEOUT) — a just-starting or busy instance must look
    // "busy", not "absent", but an absent one must not cost the grace.
    let spin_deadline = std::time::Instant::now() + CONNECT_SPIN;
    let grace_deadline = std::time::Instant::now() + CONNECT_GRACE;
    let mut busy_seen = false;
    loop {
        let waited = unsafe {
            WaitNamedPipeW(
                name.as_ptr(),
                u32::try_from(CONNECT_TIMEOUT.as_millis()).unwrap_or(u32::MAX),
            )
        };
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
        // SAFETY: GetLastError has no preconditions.
        if unsafe { GetLastError() } == windows_sys::Win32::Foundation::ERROR_SEM_TIMEOUT {
            busy_seen = true;
        }
        let deadline = if busy_seen {
            grace_deadline
        } else {
            spin_deadline
        };
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(not(windows))]
pub(crate) fn connect(endpoint: &str) -> Option<std::os::unix::net::UnixStream> {
    use std::os::unix::net::UnixStream;

    // Mirror the Windows wait: a short spin while no socket exists
    // (no instance, or one still starting), the full grace once a
    // refused connection proves a socket file is there but nobody
    // accepts yet (busy/starting instance).
    let spin_deadline = std::time::Instant::now() + CONNECT_SPIN;
    let grace_deadline = std::time::Instant::now() + CONNECT_GRACE;
    let mut busy_seen = false;
    loop {
        match UnixStream::connect(endpoint) {
            Ok(stream) => {
                let _ = stream.set_read_timeout(Some(REQUEST_TIMEOUT));
                return Some(stream);
            }
            Err(error) => {
                if error.kind() == std::io::ErrorKind::ConnectionRefused {
                    busy_seen = true;
                }
                let deadline = if busy_seen {
                    grace_deadline
                } else {
                    spin_deadline
                };
                if std::time::Instant::now() >= deadline {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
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
        let encoded = request.encode().expect("request encodes");
        let decoded = Request::decode(&encoded).expect("decode request");
        assert_eq!(decoded, request);

        let response = Response {
            v: PROTOCOL_VERSION,
            id: request.id,
            ok: true,
            data: Some(serde_json::json!({ "launched": false })),
            error: None,
            human: Some(String::from("stopped")),
        };
        let decoded = Response::decode(&response.encode().expect("response encodes"))
            .expect("decode response");
        assert_eq!(decoded, response);

        let mut future = request.clone();
        future.v = PROTOCOL_VERSION + 1;
        assert!(Request::decode(&future.encode().expect("request encodes")).is_err());
    }

    /// The serving side never sends an empty frame: a response encodes to
    /// a decodable line, and the error-frame fallback stays a valid
    /// response carrying the same version and id.
    #[test]
    fn response_encoding_falls_back_to_a_valid_error_frame() {
        let response = Response {
            v: PROTOCOL_VERSION,
            id: 9,
            ok: false,
            data: None,
            error: Some(String::from("boom")),
            human: None,
        };
        let decoded = Response::decode(&response.encode_or_error_frame()).expect("reply decodes");
        assert_eq!(decoded.id, 9);
        assert_eq!(decoded.error.as_deref(), Some("boom"));
    }

    /// The `human` rendering is additive on the reply: a v2/v3 response
    /// written before the field existed decodes with `None` (the client
    /// falls back to its old behaviour), an absent field is skipped when
    /// re-encoding (old peers keep seeing the old shape), and a reply that
    /// carries the rendering round-trips it.
    #[test]
    fn response_human_is_optional_and_backwards_compatible() {
        let old = Response::decode(r#"{"v":2,"id":7,"ok":true,"data":{"launched":false}}"#)
            .expect("v2 response decodes");
        assert_eq!(old.human, None);
        assert_eq!(
            old.data.as_ref().expect("data")["launched"],
            serde_json::json!(false)
        );
        assert!(
            !old.encode().expect("re-encodes").contains("\"human\":"),
            "an absent human is skipped on the wire"
        );

        let current = Response {
            v: PROTOCOL_VERSION,
            id: 8,
            ok: true,
            data: Some(serde_json::json!({ "launched": false })),
            error: None,
            human: Some(String::from("stopped")),
        };
        let encoded = current.encode().expect("response encodes");
        assert!(encoded.contains(r#""human":"stopped""#), "{encoded}");
        assert_eq!(Response::decode(&encoded).expect("decodes"), current);
    }

    /// A request written by an older client (no `force`/`keep_files`
    /// fields) still decodes, with both flags off.
    #[test]
    fn a_request_without_the_new_flags_decodes_with_them_off() {
        let decoded = Request::decode(
            r#"{"v":1,"id":7,"cmd":["vm","status"],"args":[],"json":true,"yes":false}"#,
        )
        .expect("old request decodes");
        assert!(!decoded.force);
        assert!(!decoded.keep_files);
        // A v1 request has no `vm` field: it targets the default VM.
        assert_eq!(decoded.vm, None);
    }

    /// Protocol v3 carries every per-command option group the client
    /// parses: dropping one would silently run the default inside the GUI.
    /// The wire shape stays readable: an internally tagged `kind` object
    /// with the variant's own fields.
    #[test]
    fn per_command_flags_round_trip_through_the_pipe() {
        use crate::cli_cmd::CommandOptions;
        use crate::cli_cmd::options::DataMigrateOptions;
        use crate::update_check::UpdateChannel;

        let cases = [
            (
                CommandOptions::Keymap {
                    keymap: reims_core::prelude::KeymapConfig::from_preset_name("mac").ok(),
                    invalid: false,
                },
                r#"{"kind":"keymap","keymap":"#,
            ),
            (
                CommandOptions::UpdateCheck {
                    channel: Some(UpdateChannel::Alpha),
                    invalid: false,
                },
                r#"{"kind":"update-check","channel":"alpha","invalid":false}"#,
            ),
            (
                CommandOptions::Compact {
                    extended_l2: Some(false),
                },
                r#"{"kind":"compact","extended_l2":false}"#,
            ),
            (
                CommandOptions::DataMigrate(DataMigrateOptions {
                    check: true,
                    skip_cache: false,
                    delete_old: true,
                    repair_only: false,
                }),
                r#"{"kind":"data-migrate","check":true,"skip_cache":false,"delete_old":true,"repair_only":false}"#,
            ),
            (
                CommandOptions::Conflict {
                    first: String::from("--keymap"),
                    second: String::from("--channel"),
                },
                r#"{"kind":"conflict","first":"--keymap","second":"--channel"}"#,
            ),
        ];
        for (options, wire) in cases {
            let mut request = Request::new(&["update", "check"], Vec::new(), true, false);
            request.options = options.clone();
            let encoded = request.encode().expect("request encodes");
            assert!(
                encoded.contains(wire),
                "{wire} must appear in the encoded request: {encoded}"
            );
            let decoded = Request::decode(&encoded).expect("decode request");
            assert_eq!(decoded, request);
            assert_eq!(decoded.options, options);
            assert_eq!(
                decoded.options.update_channel(),
                match options {
                    CommandOptions::UpdateCheck { channel, .. } => channel,
                    _ => None,
                }
            );
        }
        let mut request = Request::new(&["update", "check"], Vec::new(), true, false);
        request.options = CommandOptions::UpdateCheck {
            channel: Some(UpdateChannel::Alpha),
            invalid: false,
        };
        assert_eq!(
            Request::decode(&request.encode().expect("request encodes"))
                .expect("decode request")
                .options
                .update_channel(),
            Some(UpdateChannel::Alpha)
        );

        // A request without per-command options (v1/v2, or a v3 client
        // that set none) omits the field and decodes with `None`.
        for line in [
            r#"{"v":2,"id":1,"cmd":["update","check"],"args":[],"vm":"a"}"#,
            r#"{"v":3,"id":1,"cmd":["update","check"],"args":[]}"#,
        ] {
            let decoded = Request::decode(line).expect("request decodes");
            assert_eq!(decoded.options, CommandOptions::None, "{line}");
        }
        let bare = Request::new(&["vm", "status"], Vec::new(), true, false)
            .encode()
            .expect("request encodes");
        assert!(
            !bare.contains("\"options\":"),
            "no per-command option is skipped on the wire: {bare}"
        );
    }

    /// Protocol v2 carried `--keymap` as two flat request fields
    /// (`keymap`, `keymap_invalid`); v3 moved them into the `options`
    /// group. A v2 client talking to this GUI must still get its flag: the
    /// decode folds the legacy fields into [`CommandOptions::Keymap`], so
    /// the rebuilt flags and the usage error match the v3 encoding exactly.
    /// The legacy fields are deserialization-only and never re-serialized.
    #[test]
    fn legacy_v2_keymap_fields_fold_into_the_option_group() {
        use crate::cli_cmd::flags_from_request;

        let cases = [
            (
                r#"{"v":2,"id":3,"cmd":["key"],"args":["ctrl+c"],"json":true,"keymap":{"ctrl":"meta","alt":"alt","super":"meta","shift":"shift"}}"#,
                r#"{"v":3,"id":3,"cmd":["key"],"args":["ctrl+c"],"json":true,"options":{"kind":"keymap","keymap":{"ctrl":"meta","alt":"alt","super":"meta","shift":"shift"},"invalid":false}}"#,
            ),
            (
                r#"{"v":2,"id":4,"cmd":["key"],"args":["ctrl+c"],"keymap_invalid":true}"#,
                r#"{"v":3,"id":4,"cmd":["key"],"args":["ctrl+c"],"options":{"kind":"keymap","keymap":null,"invalid":true}}"#,
            ),
            (
                r#"{"v":2,"id":5,"cmd":["key"],"args":["ctrl+c"],"keymap":{"ctrl":"meta","alt":"alt","super":"meta","shift":"shift"},"keymap_invalid":true}"#,
                r#"{"v":3,"id":5,"cmd":["key"],"args":["ctrl+c"],"options":{"kind":"keymap","keymap":{"ctrl":"meta","alt":"alt","super":"meta","shift":"shift"},"invalid":true}}"#,
            ),
        ];
        for (legacy, current) in cases {
            let legacy = Request::decode(legacy).expect("v2 request decodes");
            let current = Request::decode(current).expect("v3 request decodes");
            assert_eq!(legacy.options, current.options);
            let legacy_flags = flags_from_request(&legacy);
            let current_flags = flags_from_request(&current);
            assert_eq!(legacy_flags, current_flags);
            assert_eq!(
                legacy_flags.options.usage_error(),
                current_flags.options.usage_error()
            );
            // Deserialization-only: the flat v2 spelling never comes back.
            let reencoded: serde_json::Value =
                serde_json::from_str(&legacy.encode().expect("re-encodes")).expect("json");
            assert!(reencoded.get("keymap").is_none(), "{reencoded}");
            assert!(reencoded.get("keymap_invalid").is_none(), "{reencoded}");
        }
    }

    /// The legacy flat fields only fill an absent `options` group: a v3
    /// client's explicit group wins over a stray legacy field.
    #[test]
    fn v3_options_win_over_legacy_keymap_fields() {
        let decoded = Request::decode(
            r#"{"v":3,"id":6,"cmd":["key"],"args":[],"keymap_invalid":true,"options":{"kind":"compact","extended_l2":false}}"#,
        )
        .expect("mixed request decodes");
        assert_eq!(
            decoded.options,
            crate::cli_cmd::CommandOptions::Compact {
                extended_l2: Some(false)
            }
        );
    }

    /// The optional VM target round-trips, and a request without one omits
    /// the field on the wire (keeping the encoding byte-compatible for the
    /// fields older versions had).
    #[test]
    fn a_request_round_trips_its_vm_target() {
        let mut request = Request::new(&["vm", "status"], Vec::new(), true, false);
        assert_eq!(request.v, PROTOCOL_VERSION);
        assert_eq!(request.vm, None);
        assert!(
            !request
                .encode()
                .expect("request encodes")
                .contains("\"vm\":"),
            "an absent vm is skipped on the wire: {}",
            request.encode().expect("request encodes")
        );

        request.vm = Some(String::from("other-vm"));
        let decoded = Request::decode(&request.encode().expect("request encodes"))
            .expect("v2 request decodes");
        assert_eq!(decoded, request);
        assert_eq!(decoded.vm.as_deref(), Some("other-vm"));

        // v1 and v2 decode; anything newer is rejected by the gate.
        assert_eq!(
            Request::decode(r#"{"v":2,"id":7,"cmd":["vm","status"],"args":[],"vm":"other-vm"}"#)
                .expect("v2 literal decodes")
                .vm
                .as_deref(),
            Some("other-vm")
        );
        let mut future = request.clone();
        future.v = PROTOCOL_VERSION + 1;
        assert!(Request::decode(&future.encode().expect("request encodes")).is_err());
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
            human: None,
        };
        let answered = PipeAttempt::classify(true, Ok(response));
        assert!(matches!(answered, PipeAttempt::Answered(reply) if reply.ok));

        let timed_out = PipeAttempt::classify(true, Err(String::from("timed out")));
        assert!(
            matches!(timed_out, PipeAttempt::Failed(reason) if reason.contains("timed out")),
            "a reached instance that timed out is a failure, not an absence"
        );
    }

    /// Per-command reply timeouts: only the exact parsed paths
    /// `vm suspend` / `vm resume` / `vm create` / `vm import` wait
    /// 900 s (migrating guest RAM, downloading an installer and
    /// converting a disk all scale past the default); every other
    /// command keeps the 120 s default — including look-alikes that
    /// merely contain the words as a substring (`vm discard-suspend`).
    #[test]
    fn reply_timeout_is_long_only_for_suspend_resume_create_and_import() {
        use crate::pipe_proto::reply_timeout_for;
        use std::time::Duration;

        let long = Duration::from_secs(900);
        let default = Duration::from_secs(120);
        let cases: &[(&[&str], Duration)] = &[
            (&["vm", "suspend"], long),
            (&["vm", "resume"], long),
            (&["vm", "create"], long),
            (&["vm", "import"], long),
            (&["vm", "set"], default),
            (&["vm", "start"], default),
            (&["vm", "stop"], default),
            (&["vm", "delete"], default),
            (&["vm", "status"], default),
            (&["doctor"], default),
            (&["vm", "discard-suspend"], default),
            (&["vm", "force-stop"], default),
            (&["focus"], default),
            (&["ping"], default),
            (&["suspend"], default),
            (&["vm"], default),
            (&[], default),
            (&["vm", "Suspend"], default),
            (&["vm", "suspend", "extra"], default),
        ];
        for (command, expected) in cases {
            let owned: Vec<String> = command.iter().map(|word| (*word).to_owned()).collect();
            assert_eq!(
                reply_timeout_for(&owned),
                *expected,
                "{command:?} must wait {expected:?}"
            );
        }
    }

    /// Even with the long suspend budget, a reply that still never
    /// arrives is a reached-instance `Failed` attempt — never
    /// `NoInstance`, which would let the caller run the command a
    /// second time in-process while the instance may still be
    /// executing the first suspend/resume.
    #[test]
    fn a_timed_out_suspend_attempt_is_failed_not_no_instance() {
        use crate::pipe_proto::PipeAttempt;

        let timed_out = PipeAttempt::classify(
            true,
            Err(String::from("timed out waiting for the instance reply")),
        );
        assert!(
            matches!(timed_out, PipeAttempt::Failed(_)),
            "a timed-out suspend must not fall back to a second run, got {timed_out:?}"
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

    /// Windows endpoint keys must not depend on the spelling of the
    /// same folder: case, trailing separators, forward slashes and the
    /// `\\?\` extended-length prefix all fold to one key.
    #[test]
    fn windows_root_key_folds_case_separators_and_the_extended_prefix() {
        use crate::pipe_proto::normalize_windows_root_key;

        let expected = normalize_windows_root_key(r"C:\Foo\Bar");
        assert_eq!(expected, r"c:\foo\bar");
        for variant in [
            r"c:\foo\bar",
            r"C:\FOO\BAR\",
            r"\\?\C:\Foo\Bar",
            r"\\?\c:\foo\bar\",
            "C:/Foo/Bar/",
            "c:\\foo\\bar\\",
        ] {
            assert_eq!(
                normalize_windows_root_key(variant),
                expected,
                "{variant:?} must fold to the same key"
            );
        }
    }

    /// Trimming must stop at the drive root: `C:\` is a different
    /// folder than an empty key, and stays `c:\`.
    #[test]
    fn windows_root_key_keeps_the_drive_root() {
        use crate::pipe_proto::normalize_windows_root_key;

        assert_eq!(normalize_windows_root_key(r"C:\"), r"c:\");
        assert_eq!(normalize_windows_root_key(r"\\?\C:\"), r"c:\");
        assert_eq!(normalize_windows_root_key("C:/"), r"c:\");
        assert_eq!(normalize_windows_root_key(r"C:\Foo\"), r"c:\foo");
    }

    /// `\\?\UNC\server\share\...` is the extended spelling of the
    /// plain `\\server\share\...` UNC root and must fold to it,
    /// share root included (its trailing separator still trims).
    #[test]
    fn windows_root_key_folds_the_extended_unc_prefix_to_plain_unc() {
        use crate::pipe_proto::normalize_windows_root_key;

        let expected = normalize_windows_root_key(r"\\Server\Share\Foo");
        assert_eq!(expected, r"\\server\share\foo");
        for variant in [
            r"\\?\UNC\Server\Share\Foo\",
            r"\\?\unc\server\share\foo",
            "//?/UNC/Server/Share/Foo/",
        ] {
            assert_eq!(
                normalize_windows_root_key(variant),
                expected,
                "{variant:?} must fold to the same key"
            );
        }
        assert_eq!(
            normalize_windows_root_key(r"\\?\UNC\Server\Share\"),
            r"\\server\share"
        );
    }

    /// End to end on Windows: spelling variants of one (even
    /// nonexistent, so canonicalize falls back) root name one pipe.
    #[cfg(windows)]
    #[test]
    fn endpoint_for_root_ignores_windows_spelling_variants() {
        use crate::pipe_proto::endpoint_for_root;
        use std::path::Path;

        let expected = endpoint_for_root(Path::new(r"C:\Foo\Bar"));
        for variant in [r"c:\foo\bar", r"C:\FOO\BAR\", r"\\?\C:\Foo\Bar"] {
            assert_eq!(
                endpoint_for_root(Path::new(variant)),
                expected,
                "{variant:?} must name the same endpoint"
            );
        }
    }
}
