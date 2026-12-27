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

pub(crate) mod launch;

/// Per-request cap shared by the pipe client and the server: one JSON
/// request line. The client refuses to send more and the server answers a
/// dedicated "request too large" error instead of parsing a truncated line.
pub(crate) const MAX_REQUEST_BYTES: usize = 64 * 1024;

/// Protocol version of the pipe request/response envelope written by
/// this build. Version 2 adds the optional `vm` request field; version 3
/// adds the per-command option groups: the `options` field carries a
/// [`crate::cli_cmd::CommandOptions`] (`keymap` preset, `update check`
/// channel, `compact` extended-L2 choice and the `data migrate` switches),
/// replacing the older per-field encoding that silently dropped options
/// the client had parsed. Version 4 adds the additive `launch_app` request
/// (`cmd: ["launch_app"]`, optional `vm` and the `target` app) and the
/// `install_app` request (`cmd: ["install_app"]`, installer path in `args`,
/// optional `vm`); older command requests keep their exact shape.
/// [`Request::decode`] accepts every version from
/// [`MIN_PROTOCOL_VERSION`] to this one (older requests simply lack the
/// newer fields), while an older GUI rejects a newer request with its
/// existing version-gate error.
pub(crate) const PROTOCOL_VERSION: u32 = 4;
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
/// How long a "nothing is listening" result is remembered, so a burst of
/// in-process commands (every MCP tool call dispatches) does not each pay
/// the full [`CONNECT_SPIN`]. Kept short: a GUI that starts right after a
/// miss must still be found by the next command a moment later.
const MISS_TTL: Duration = Duration::from_secs(1);

/// Short-lived memory of one endpoint that had no instance.
struct MissCache {
    ttl: Duration,
    entry: std::sync::Mutex<Option<(String, std::time::Instant)>>,
}

impl MissCache {
    fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entry: std::sync::Mutex::new(None),
        }
    }

    fn recently_missed(&self, endpoint: &str, now: std::time::Instant) -> bool {
        let entry = self
            .entry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        entry.as_ref().is_some_and(|(cached, at)| {
            cached == endpoint && now.saturating_duration_since(*at) < self.ttl
        })
    }

    fn note_miss(&self, endpoint: &str, now: std::time::Instant) {
        *self
            .entry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((endpoint.to_owned(), now));
    }

    fn clear(&self, endpoint: &str) {
        let mut entry = self
            .entry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if entry.as_ref().is_some_and(|(cached, _)| cached == endpoint) {
            *entry = None;
        }
    }
}

/// The process-wide no-instance cache ([`MISS_TTL`] long).
static NO_INSTANCE: std::sync::LazyLock<MissCache> =
    std::sync::LazyLock::new(|| MissCache::new(MISS_TTL));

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
    /// Target app of a `launch_app` request (protocol v4): a bundle id or
    /// an absolute `.app` path. Absent on every other request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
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
    #[serde(default)]
    target: Option<String>,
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
            target: wire.target,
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
    /// Process exit code the served command would have returned locally:
    /// `1` operational failure, `2` usage. Additive in protocol v3: an
    /// older instance omits it and the client then falls back to `1`
    /// (which is why a usage error used to flatten to `1` when served).
    /// `ok` stays the authority for success; this field only refines a
    /// failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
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
            target: None,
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
        if let Some(alias) = launch::decode_alias(line) {
            return Ok(alias);
        }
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
        let xdg = std::env::var_os("XDG_RUNTIME_DIR");
        let user = std::env::var("USER").ok();
        socket_dir(xdg.as_deref(), &temp, current_uid(), user.as_deref())
            .join(format!("{short}.sock"))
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

/// The directory the Unix endpoint socket lives in: `reims-studio` under a
/// usable `XDG_RUNTIME_DIR` (already per-user), else a per-user
/// `reims-studio-<tag>` under the temp fallback. The fallback is shared by
/// every user of the host, and two users can run the same portable copy: a
/// fixed name there would let the first user own it and every other user's
/// bind fail with EACCES forever.
#[cfg(not(windows))]
fn socket_dir(
    xdg_runtime_dir: Option<&std::ffi::OsStr>,
    fallback: &Path,
    home_uid: Option<u32>,
    user: Option<&str>,
) -> std::path::PathBuf {
    let base = socket_base_dir(xdg_runtime_dir, fallback);
    if base == fallback {
        base.join(format!("reims-studio-{}", user_tag(home_uid, user)))
    } else {
        base.join("reims-studio")
    }
}

/// The per-user tag of the fallback socket directory: the uid owning
/// `$HOME` when readable, else the sanitized `$USER`, so two users never
/// share one directory.
#[cfg(not(windows))]
fn user_tag(home_uid: Option<u32>, user: Option<&str>) -> String {
    if let Some(uid) = home_uid {
        return format!("uid-{uid}");
    }
    let sanitized: String = user
        .unwrap_or_default()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
        .collect();
    if sanitized.is_empty() {
        String::from("unknown")
    } else {
        sanitized
    }
}

/// This process's user id: the owner of `$HOME`, read from its metadata
/// (no libc dependency). `None` when `$HOME` is unset or unreadable;
/// [`socket_dir`] then tags the fallback with the user name instead, and
/// the pipe server refuses a directory owned by another user before
/// making it owner-only.
#[cfg(not(windows))]
pub(crate) fn current_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;

    let home = std::env::var_os("HOME")?;
    std::fs::metadata(Path::new(&home))
        .ok()
        .map(|metadata| metadata.uid())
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
    if outgoing.len() > MAX_REQUEST_BYTES {
        return Err(format!(
            "the request is too large for the pipe ({} bytes, the limit is {MAX_REQUEST_BYTES}); shorten its arguments",
            outgoing.len()
        ));
    }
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

    // A miss noted a moment ago: do not pay the spin again.
    if NO_INSTANCE.recently_missed(endpoint, std::time::Instant::now()) {
        return None;
    }
    let name: Vec<u16> = std::ffi::OsStr::new(endpoint)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `name` is NUL-terminated and outlives the calls. Retry in
    // slices: a short spin while the pipe does not exist yet (no
    // instance, or one still starting), the full grace once the pipe
    // demonstrably exists but every instance is busy
    // (ERROR_SEM_TIMEOUT/ERROR_PIPE_BUSY) — a just-starting or busy
    // instance must look "busy", not "absent", but an absent one must
    // not cost the grace.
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
                NO_INSTANCE.clear(endpoint);
                // SAFETY: `handle` is a live file/pipe handle owned by the returned File.
                return Some(unsafe { std::fs::File::from_raw_handle(handle as _) });
            }
        }
        // SAFETY: GetLastError has no preconditions.
        if wait_error_is_busy(unsafe { GetLastError() }) {
            busy_seen = true;
        }
        let deadline = if busy_seen {
            grace_deadline
        } else {
            spin_deadline
        };
        if std::time::Instant::now() >= deadline {
            if !busy_seen {
                NO_INSTANCE.note_miss(endpoint, std::time::Instant::now());
            }
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Whether a failed wait/open means "the pipe exists but no instance is
/// free" (keep waiting up to the grace) rather than "no pipe at all"
/// (give up after the short spin). `WaitNamedPipeW` reports the former as
/// `ERROR_SEM_TIMEOUT`; `CreateFileW` can race in and report
/// `ERROR_PIPE_BUSY`.
#[cfg(windows)]
fn wait_error_is_busy(code: u32) -> bool {
    use windows_sys::Win32::Foundation::{ERROR_PIPE_BUSY, ERROR_SEM_TIMEOUT};

    code == ERROR_SEM_TIMEOUT || code == ERROR_PIPE_BUSY
}

#[cfg(not(windows))]
pub(crate) fn connect(endpoint: &str) -> Option<std::os::unix::net::UnixStream> {
    use std::os::unix::net::UnixStream;

    // A miss noted a moment ago: do not pay the spin again.
    if NO_INSTANCE.recently_missed(endpoint, std::time::Instant::now()) {
        return None;
    }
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
                NO_INSTANCE.clear(endpoint);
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
                    if !busy_seen {
                        NO_INSTANCE.note_miss(endpoint, std::time::Instant::now());
                    }
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

#[cfg(test)]
mod tests;

/// Inline tests for the per-user endpoint directory: the main suite lives
/// in `tests.rs`, these pin the fallback split (the shared temp directory
/// must never be used as-is).
#[cfg(all(test, not(windows)))]
mod socket_dir_tests {
    use super::socket_dir;
    use std::ffi::OsStr;
    use std::path::Path;

    /// With a usable `XDG_RUNTIME_DIR` the endpoint stays in the existing
    /// per-user runtime dir; with the temp fallback the directory name is
    /// per-user, so two users (or two users running one portable copy)
    /// never collide on one `0700` directory.
    #[cfg(unix)]
    #[test]
    fn the_temp_fallback_socket_dir_is_per_user() {
        let fallback = Path::new("/tmp");

        assert_eq!(
            socket_dir(
                Some(OsStr::new("/run/user/1000")),
                fallback,
                Some(1000),
                None
            ),
            Path::new("/run/user/1000/reims-studio")
        );

        let alice = socket_dir(None, fallback, Some(1000), None);
        let bob = socket_dir(None, fallback, Some(1001), None);
        assert_eq!(alice, Path::new("/tmp/reims-studio-uid-1000"));
        assert_ne!(
            alice, bob,
            "two users must not share the fallback directory"
        );

        // No home metadata: the sanitized user name keeps it per-user, and
        // a hostile name cannot escape the directory.
        assert_eq!(
            socket_dir(None, fallback, None, Some("alice")),
            Path::new("/tmp/reims-studio-alice")
        );
        assert_eq!(
            socket_dir(None, fallback, None, Some("../bob")),
            Path::new("/tmp/reims-studio-bob")
        );
        assert_eq!(
            socket_dir(None, fallback, None, None),
            Path::new("/tmp/reims-studio-unknown")
        );
    }
}
