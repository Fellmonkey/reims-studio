//! Phases 2a/2b guest agent loop: the shell agent's 1 s tick with
//! its legacy text path (2a) and its typed files/image sync in both
//! directions (2b), ported behind the crate's [`Pasteboard`] trait.
//!
//! The tick order, markers, state files, counters and overlay channel
//! mirror the former shell agent (`guest-agent/clip-agent.sh`, deleted
//! in phase 4) exactly:
//! foreground longpoll -> cadence jobs -> guest detection and upload
//! (`sync_guest_typed`: files win over image) -> legacy host text
//! apply -> legacy guest text upload -> typed apply (text, files,
//! image with background `.part` downloads, size verification,
//! ~250 ms overlay progress and mid-transfer cancel) ->
//! queued-input drain with the staged-paste machine (phase 2c:
//! snapshot/manifest/staged-cc protocol, paste signal, hold,
//! restore, wedge quarantine, keystroke fallback) -> share-sync
//! cadence -> overlay state publish. Transfers publish the
//! schema-v1 `transfer` section while they run and consume the
//! overlay cancel token, as the shell `transfer_wait_bg` loop does.
//! Phase 2d (`agent::share`) fills the mount-tick and share-sync
//! cadences: roots layout behind canonical symlinks, the bounded
//! mount probe/`mount_webdav`/unmount machine with mode flips, and
//! the manifest-diff HTTP sync worker, all under `flock` locks on
//! the shell's `sync.lock`/`mount.lock` files. Phase 2e
//! (`agent::supervision`) fills the last stubs: the frontmost
//! identity report, the wingeom FIFO lifecycle, overlayd
//! supervision, and signal-driven graceful shutdown. The
//! production switch (install/plist) is phase 4; nothing here is
//! deployed yet.

use std::ffi::OsStr;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod finder;
mod share;
mod staged;
mod supervision;

pub use share::{
    FileLockGuard, MountBackend, RealMountBackend, cksum_signature, file_checksum_bytes,
    posix_cksum, try_acquire_file_lock,
};
pub use supervision::ShutdownHandle;

use crate::Pasteboard;
use crate::bridge::{
    BridgeClient, ClipboardMetaWire, ExchangeError, PolicyHeader, TransferOutcome,
    is_safe_download_name, percent_encode_segment,
};

/// Default legacy-text size cap in bytes (the shell agent's
/// `REIMS_CLIPBOARD_MAX_BYTES` default).
pub const DEFAULT_MAX_BYTES: usize = 1_048_576;

/// Bridge clipboard files cap mirrored guest-side
/// (`MAX_CLIPBOARD_FILES_BYTES`): a guest batch over this is refused
/// visibly before the first upload.
const GUEST_FILES_MAX_TOTAL_BYTES: u64 = 134_217_728;
/// Maximum files in one guest upload batch (the sh `gu_count -gt 64`
/// gate).
const GUEST_FILES_MAX_COUNT: usize = 64;
/// Captured guest image cap in bytes (the sh `16777216` gate).
const GUEST_IMAGE_MAX_BYTES: usize = 16_777_216;
/// Upload deadline scaling (`bridge_post_file_bg` callers): 10 s up
/// to 2 MiB, else the 120 s background bound.
const GUEST_UPLOAD_SMALL_MAX_TIME: Duration = Duration::from_secs(10);
const GUEST_UPLOAD_LARGE_MAX_TIME: Duration = Duration::from_secs(120);
const GUEST_UPLOAD_SMALL_LIMIT: u64 = 2_097_152;

/// Outcome counters summed into the network report, in the shell
/// agent's report order (legacy `.count` file plus every `.count.*`
/// per-source file; a counter reads as absent when the sum is 0).
const REPORT_COUNTERS: [&str; 14] = [
    "typed_files_applied",
    "typed_files_failed",
    "typed_image_applied",
    "typed_image_failed",
    "input_typed",
    "input_failed",
    "input_wedged",
    "sync_downloaded",
    "sync_uploaded",
    "sync_conflicts",
    "sync_errors",
    "sync_deleted",
    "guest_files_uploaded",
    "guest_files_failed",
];

/// Reads the numeric contents of a state file: the plain non-negative
/// integer in `path`, or `default` when the file is missing or holds
/// anything else (the shell `read_number_file`). One trailing CR/LF
/// pair is tolerated; every file this agent writes itself is digits
/// with no newline, byte-identical to the shell forms.
#[must_use]
pub fn read_number_file(path: &Path, default: u64) -> u64 {
    let Ok(bytes) = fs::read(path) else {
        return default;
    };
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim_end_matches(['\r', '\n']);
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return default;
    }
    text.bytes().fold(0u64, |value, byte| {
        value
            .saturating_mul(10)
            .saturating_add(u64::from(byte - b'0'))
    })
}

/// Escapes one string for embedding in a JSON string exactly like the
/// shell `json_escape`: backslash, quote, tab, CR and LF are escaped;
/// other control characters are stripped; everything else (including
/// non-ASCII) passes through unchanged.
#[must_use]
pub fn json_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\t' => escaped.push_str("\\t"),
            '\r' => escaped.push_str("\\r"),
            '\n' => escaped.push_str("\\n"),
            ch if ch.is_control() => {}
            ch => escaped.push(ch),
        }
    }
    escaped
}

/// Sanitizes an error tag to `[a-z0-9-]` (the shell `tr -dc` filter
/// used for `input_last_error`).
fn sanitize_tag(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || *ch == '-')
        .collect()
}

/// Reads a small state text file the way a shell `$(cat ...)`
/// capture does: trailing CR/LF characters are stripped (command
/// substitution drops trailing newlines) and a missing or unreadable
/// file reads as empty.
fn read_state_text(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_default()
        .trim_end_matches(['\r', '\n'])
        .to_owned()
}

/// The final path segment of a probe path string (the shell
/// `${path##*/}`; backslashes are segment separators here too so
/// Windows test paths basename the same way).
fn path_basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// True when `path` names a file staged by a host-to-guest files
/// apply (`$HOME/ReimsClipboard-<id>/<name>`, the echo filter): the
/// home-relative prefix plus at least one further segment.
fn is_reims_staged_path(home: &Path, path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let home_normalized = home.to_string_lossy().replace('\\', "/");
    let prefix = format!("{home_normalized}/ReimsClipboard-");
    normalized
        .strip_prefix(&prefix)
        .is_some_and(|rest| rest.contains('/'))
}

/// True when `base` may register under upload `prefix` — the shell
/// `guest_clip_name_ok` mirror: non-empty, not `.`/`..`, no edge
/// space, no trailing dot, prefix+basename within 255 bytes, and no
/// separator/reserved/control characters (the perl class
/// `[/\\:*?"<>|\x00-\x1f\x7f]`). Unicode and internal spaces pass.
fn guest_clip_name_ok(base: &str, prefix: &str) -> bool {
    if base.is_empty()
        || base == "."
        || base == ".."
        || base.starts_with(' ')
        || base.ends_with(' ')
        || base.ends_with('.')
    {
        return false;
    }
    if prefix.len() + base.len() > 255 {
        return false;
    }
    !base.chars().any(|character| {
        matches!(
            character,
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\u{0}'..='\u{1f}' | '\u{7f}'
        )
    })
}

/// Runs one short-lived probe command (the macOS `ipconfig`/`route`/
/// `mount` lookups the shell report uses) and returns its stdout.
/// Any failure — missing binary, non-zero exit, timeout — reads as
/// empty, like the shell's `2>/dev/null || true` captures.
fn run_capture(program: &str, args: &[&str]) -> String {
    let os_args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let run = share::run_bounded(program, &os_args, Duration::from_secs(5), true);
    if run.success() {
        String::from_utf8_lossy(&run.stdout).into_owned()
    } else {
        String::new()
    }
}

/// True when the `mount` listing shows a filesystem mounted on `path`
/// (the shell `is_mounted`: a literal `on <path> (` substring).
#[must_use]
pub fn is_mounted(path: &Path) -> bool {
    let needle = format!("on {} (", path.display());
    run_capture("mount", &[]).contains(&needle)
}

/// The cached clipboard policy from the bridge's `X-Clip-Policy`
/// header. Until the first longpoll answer the defaults allow
/// everything — exactly the shell agent's pre-policy behaviour.
#[derive(Debug, Clone)]
struct ClipPolicy {
    enabled: bool,
    direction: String,
    text: bool,
    files: bool,
    images: bool,
}

impl Default for ClipPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            direction: String::from("bidirectional"),
            text: true,
            files: true,
            images: true,
        }
    }
}

impl ClipPolicy {
    fn apply(&mut self, header: &PolicyHeader) {
        self.enabled = header.enabled;
        self.direction.clone_from(&header.direction);
        self.text = header.text;
        self.files = header.files;
        self.images = header.images;
    }

    fn syncs(&self, kind: &str) -> bool {
        match kind {
            "text" => self.text,
            "files" => self.files,
            "image" => self.images,
            _ => false,
        }
    }

    /// The shell `guest_upload_allowed`: master switch, a
    /// guest-to-host-capable direction, and the kind's sync bit.
    fn guest_upload_allowed(&self, kind: &str) -> bool {
        self.enabled
            && matches!(self.direction.as_str(), "bidirectional" | "guest_to_host")
            && self.syncs(kind)
    }

    /// The shell `host_apply_allowed`: the mirror image.
    fn host_apply_allowed(&self, kind: &str) -> bool {
        self.enabled
            && matches!(self.direction.as_str(), "bidirectional" | "host_to_guest")
            && self.syncs(kind)
    }
}

/// Agent configuration: bridge authority/token, the state directory
/// and the legacy-text size cap — the shell agent's env surface
/// (`REIMS_BRIDGE_TOKEN` required, `REIMS_BRIDGE_HOST` /
/// `REIMS_BRIDGE_PORT` with the slirp-gateway defaults,
/// `REIMS_CLIPBOARD_MAX_BYTES`), plus
/// `REIMS_AGENT_STATE_DIR` overriding the default
/// `~/.local/share/reims` state dir (the test/fixture knob; the
/// shell agent hardcodes `$HOME/.local/share/reims`).
#[derive(Debug, Clone)]
pub struct AgentConfig {
    authority: String,
    token: String,
    state_dir: PathBuf,
    home_dir: PathBuf,
    max_bytes: usize,
    longpoll_wait_secs: u64,
}

/// The user's home directory from the environment (`HOME`, then
/// `USERPROFILE`), or `.` when neither is set.
fn env_home_dir() -> PathBuf {
    for name in ["HOME", "USERPROFILE"] {
        if let Some(value) = std::env::var_os(name)
            && !value.is_empty()
        {
            return PathBuf::from(value);
        }
    }
    PathBuf::from(".")
}

/// Derives the home directory for a state dir passed to
/// [`AgentConfig::new`]: the production layout keeps state at
/// `$HOME/.local/share/reims`, so the ancestor three levels up is
/// home; test fixtures keep state one level under their root
/// (`<root>/state`), whose parent is the fixture home the
/// `ReimsClipboard-*` staging dirs must share. (`from_env` uses the
/// real `$HOME` outright.)
fn derive_home_dir(state_dir: &Path) -> PathBuf {
    let production_layout = state_dir.file_name().is_some_and(|name| name == "reims")
        && state_dir
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "share")
        && state_dir
            .parent()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .is_some_and(|name| name == ".local");
    if production_layout
        && let Some(home) = state_dir
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
        && !home.as_os_str().is_empty()
    {
        return home.to_path_buf();
    }
    if let Some(parent) = state_dir.parent()
        && !parent.as_os_str().is_empty()
    {
        return parent.to_path_buf();
    }
    env_home_dir()
}

/// Failures of [`AgentConfig::from_env`].
#[derive(Debug, thiserror::Error)]
pub enum AgentConfigError {
    /// `REIMS_BRIDGE_TOKEN` is unset or empty (the shell agent's
    /// `${REIMS_BRIDGE_TOKEN:?...}` startup requirement).
    #[error("REIMS_BRIDGE_TOKEN is required")]
    MissingToken,
}

impl AgentConfig {
    /// Builds a config for `authority` (`host:port`) and `token`,
    /// with the shell defaults for cap and longpoll wait.
    #[must_use]
    pub fn new(
        authority: impl Into<String>,
        token: impl Into<String>,
        state_dir: impl Into<PathBuf>,
    ) -> Self {
        let state_dir = state_dir.into();
        let home_dir = derive_home_dir(&state_dir);
        Self {
            authority: authority.into(),
            token: token.into(),
            state_dir,
            home_dir,
            max_bytes: DEFAULT_MAX_BYTES,
            longpoll_wait_secs: 1,
        }
    }

    /// Builds a config for a loopback `addr` (tests and fixtures).
    #[must_use]
    pub fn loopback(
        addr: SocketAddr,
        token: impl Into<String>,
        state_dir: impl Into<PathBuf>,
    ) -> Self {
        Self::new(addr.to_string(), token, state_dir)
    }

    /// Reads the configuration from the environment, as the shell
    /// agent does at startup.
    ///
    /// # Errors
    ///
    /// Returns [`AgentConfigError::MissingToken`] when
    /// `REIMS_BRIDGE_TOKEN` is unset or empty.
    pub fn from_env() -> Result<Self, AgentConfigError> {
        let token = std::env::var("REIMS_BRIDGE_TOKEN")
            .ok()
            .filter(|value| !value.is_empty())
            .ok_or(AgentConfigError::MissingToken)?;
        let non_empty = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let port = non_empty("REIMS_BRIDGE_PORT").unwrap_or_else(|| String::from("8080"));
        let host = non_empty("REIMS_BRIDGE_HOST")
            .unwrap_or_else(|| String::from("REPLACE_WITH_SLIRP_GATEWAY"));
        let max_bytes = non_empty("REIMS_CLIPBOARD_MAX_BYTES")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(DEFAULT_MAX_BYTES);
        let state_dir = match std::env::var_os("REIMS_AGENT_STATE_DIR") {
            Some(value) if !value.is_empty() => PathBuf::from(value),
            _ => match std::env::var_os("HOME") {
                Some(home) if !home.is_empty() => PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("reims"),
                _ => PathBuf::from(".local/share/reims"),
            },
        };
        let home_dir = env_home_dir();
        Ok(Self {
            authority: format!("{host}:{port}"),
            token,
            state_dir,
            home_dir,
            max_bytes,
            longpoll_wait_secs: 1,
        })
    }

    /// Overrides the legacy-text size cap in bytes.
    #[must_use]
    pub fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Overrides the longpoll wait in seconds (the shell tick waits
    /// 1 s; tests shorten it).
    #[must_use]
    pub fn with_longpoll_wait_secs(mut self, wait_secs: u64) -> Self {
        self.longpoll_wait_secs = wait_secs;
        self
    }

    /// The state directory every state file lives under.
    #[must_use]
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// Overrides the home directory the `ReimsClipboard-<id>`
    /// staging dirs live under (derived from the state dir layout;
    /// `$HOME` itself in the production layout).
    #[must_use]
    pub fn with_home_dir(mut self, home_dir: impl Into<PathBuf>) -> Self {
        self.home_dir = home_dir.into();
        self
    }

    /// The home directory every `ReimsClipboard-<id>` staging dir
    /// lives under.
    #[must_use]
    pub fn home_dir(&self) -> &Path {
        &self.home_dir
    }
}

/// What one [`Agent::tick`] did, for callers and tests.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TickOutcome {
    /// The longpoll status of this tick as the shell records it
    /// (`200`, `304`, `503`, another HTTP code, or `000` when the
    /// request itself failed), empty before the first tick.
    pub lp_status: String,
    /// True when this tick's host-to-guest blocks may run (a
    /// successful longpoll answered 200 or 304).
    pub clipboard_block_ok: bool,
    /// This tick's guest-detection flag: the pasteboard held file
    /// paths at detection time (before any host apply overwrote it).
    pub clip_has_files: bool,
    /// True when the legacy host text was applied to the pasteboard.
    pub legacy_host_applied: bool,
    /// True when the legacy guest text was uploaded to the bridge.
    pub legacy_guest_uploaded: bool,
}

/// The in-flight transfer the overlay panel renders (the shell
/// `overlay_transfer_*` globals): set while a host-to-guest download
/// or a guest-to-host upload runs, cleared when it ends. Downloads
/// report the `.part` byte count; uploads leave `bytes` at 0 (sent
/// bytes are not observable — the panel shows an indeterminate bar).
#[derive(Debug, Clone)]
struct OverlayTransfer {
    dir: String,
    kind: String,
    name: String,
    index: u64,
    count: u64,
    bytes: u64,
    total: u64,
}

/// Increments one outcome counter in its per-source file
/// `<name>.count.<src>` (temp outside the `.count.*` glob plus
/// rename, as in the shell `bump_counter`): `src` is `main` on the
/// tick thread, `mount` in the mount-tick worker and `sync` in the
/// background sync worker, so concurrent writers never
/// read-modify-write the same file.
pub(super) fn bump_counter_in(state_dir: &Path, name: &str, src: &str) {
    let file = state_dir.join(format!("{name}.count.{src}"));
    let value = read_number_file(&file, 0).saturating_add(1);
    let tmp = state_dir.join(format!("{name}.count-tmp-{src}-{}", std::process::id()));
    if fs::write(&tmp, value.to_string()).is_ok() && fs::rename(&tmp, &file).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// The staged-paste hold override seam (see
/// [`Agent::with_paste_hold_sleeper`]).
type HoldSleeper = Box<dyn FnMut(Duration)>;

/// The keystroke-fallback runner seam (see
/// [`Agent::with_keystroke_runner`]).
type KeystrokeRunner = Box<dyn FnMut(&Path) -> bool>;

/// The phase-2a/2b/2c agent: bridge client, pasteboard and the
/// in-memory tick state (legacy markers, cached policy, longpoll
/// snapshot, cadence counters, in-flight transfer). Constructed over
/// any [`Pasteboard`] backend; the binary wires
/// [`crate::system_pasteboard`], tests wire the fake.
pub struct Agent {
    config: AgentConfig,
    client: BridgeClient,
    pasteboard: Box<dyn Pasteboard>,
    /// Legacy text marker: last text known synced/applied.
    last: String,
    /// Last legacy text observed but NOT synced (ineligible).
    seen_text: String,
    /// This tick's detection result (file paths present).
    clip_has_files: bool,
    policy: ClipPolicy,
    /// Last meta id the bridge answered 200 with (0 at start; the
    /// never-set id-0 slot never advances it — S8c).
    lp_since: u64,
    /// Last longpoll status as a string (`""` before the first poll).
    lp_status: String,
    /// The retained 200 meta snapshot, consumed by the typed apply
    /// and kept across 304 ticks so a failed apply retries from it.
    lp_meta: Option<ClipboardMetaWire>,
    /// Last queued-typing outcome tag, reloaded from the persisted
    /// `input-last-error` file at startup like the shell agent.
    input_last_error: String,
    /// The staged-paste hold override (tests record the requested
    /// durations and act during the hold instead of really waiting);
    /// `None` sleeps the real hold on the agent thread, like the
    /// shell `sleep`.
    hold_sleeper: Option<HoldSleeper>,
    /// The keystroke-fallback runner override (tests substitute a
    /// recording double for the osascript spawn); `None` runs the
    /// real bounded `osascript` snippet (see
    /// [`run_keystroke_snippet`]).
    keystroke_runner: Option<KeystrokeRunner>,
    /// Last guest-file upload failure tag.
    overlay_last_error: String,
    /// The in-flight transfer published in the overlay snapshot;
    /// `None` when idle (the snapshot's `transfer` is then `null`).
    transfer: Option<OverlayTransfer>,
    /// The mount backend (real subprocesses in production, a fake
    /// in tests): mount listing, live probe, `mount_webdav` spawn
    /// and force-unmount behind one seam (see [`share`]).
    mount_backend: std::sync::Arc<dyn share::MountBackend>,
    mount_ticks: u64,
    front_ticks: u64,
    sync_ticks: u64,
    /// Resident-helper supervision state (phase 2e: owned wingeom/
    /// overlayd children, the FIFO reader thread, generation
    /// counter — see [`supervision`]).
    helpers: supervision::HelperState,
    /// The graceful-shutdown trigger shared with the signal
    /// watcher and with tests (phase 2e).
    shutdown: ShutdownHandle,
}

impl Agent {
    /// Creates an agent over `pasteboard`, creating the state
    /// directory if needed and seeding the legacy markers from the
    /// current pasteboard (the shell startup seed, so loading the
    /// agent does not immediately upload whatever is already there).
    pub fn new(config: AgentConfig, pasteboard: Box<dyn Pasteboard>) -> Self {
        let _ = fs::create_dir_all(config.state_dir());
        let client = BridgeClient::new(config.authority.clone(), config.token.clone());
        let seed = match pasteboard.text() {
            Ok(Some(text)) => text,
            _ => String::new(),
        };
        let input_last_error = sanitize_tag(
            &fs::read_to_string(config.state_dir().join("input-last-error")).unwrap_or_default(),
        );
        let mount_backend: std::sync::Arc<dyn share::MountBackend> =
            std::sync::Arc::new(share::RealMountBackend::new(
                format!("http://{}", config.authority),
                config.token.clone(),
                config.state_dir().to_path_buf(),
            ));
        Self {
            config,
            client,
            pasteboard,
            last: seed.clone(),
            seen_text: seed,
            clip_has_files: false,
            policy: ClipPolicy::default(),
            lp_since: 0,
            lp_status: String::new(),
            lp_meta: None,
            input_last_error,
            hold_sleeper: None,
            keystroke_runner: None,
            overlay_last_error: String::new(),
            transfer: None,
            mount_backend,
            mount_ticks: 0,
            front_ticks: 0,
            sync_ticks: 0,
            helpers: supervision::HelperState::default(),
            shutdown: ShutdownHandle::default(),
        }
    }

    /// Overrides the staged-paste hold sleep (the test seam for the
    /// hold durations: record them, or copy as the user during the
    /// hold, instead of really waiting). The production default
    /// sleeps the computed hold.
    #[must_use]
    pub fn with_paste_hold_sleeper(mut self, sleeper: impl FnMut(Duration) + 'static) -> Self {
        self.hold_sleeper = Some(Box::new(sleeper));
        self
    }

    /// Overrides the keystroke-fallback runner (the test seam for
    /// the osascript spawn; the closure receives the staged text
    /// file path and reports the snippet's ok verdict). The
    /// production default runs the real bounded snippet.
    #[must_use]
    pub fn with_keystroke_runner(mut self, runner: impl FnMut(&Path) -> bool + 'static) -> Self {
        self.keystroke_runner = Some(Box::new(runner));
        self
    }

    /// The last synced/applied legacy text marker.
    #[must_use]
    pub fn last_text(&self) -> &str {
        &self.last
    }

    /// The last observed-but-unsynced legacy text marker.
    #[must_use]
    pub fn seen_text(&self) -> &str {
        &self.seen_text
    }

    /// This tick's file-detection flag.
    #[must_use]
    pub fn clip_has_files(&self) -> bool {
        self.clip_has_files
    }

    /// The last longpoll status string (`""` before the first tick).
    #[must_use]
    pub fn lp_status(&self) -> &str {
        &self.lp_status
    }

    /// True while clipboard sync is enabled in the cached policy.
    #[must_use]
    pub fn clip_enabled(&self) -> bool {
        self.policy.enabled
    }

    /// The last guest upload failure tag published as the overlay
    /// `last_error` (empty until the first failure).
    #[must_use]
    pub fn overlay_last_error(&self) -> &str {
        &self.overlay_last_error
    }

    fn state_path(&self, name: &str) -> PathBuf {
        self.config.state_dir().join(name)
    }

    /// The taped-over `pbpaste` equivalent: the current pasteboard
    /// text, or empty on any failure/absent text (the shell bounded
    /// read's failure path).
    fn pbpaste_safe(&self) -> String {
        match self.pasteboard.text() {
            Ok(Some(text)) => text,
            _ => String::new(),
        }
    }

    /// Sums one outcome counter exactly like the shell report: the
    /// legacy `<name>.count` file plus every `<name>.count.*`
    /// per-source file (the `.count-tmp-` scratch files never match).
    #[must_use]
    pub fn counter_sum(&self, name: &str) -> u64 {
        let mut total = read_number_file(&self.state_path(&format!("{name}.count")), 0);
        let prefix = format!("{name}.count.");
        if let Ok(entries) = fs::read_dir(self.config.state_dir()) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() && entry.file_name().to_string_lossy().starts_with(&prefix) {
                    total = total.saturating_add(read_number_file(&path, 0));
                }
            }
        }
        total
    }

    /// Increments one outcome counter in its per-source file
    /// `<name>.count.main` (temp outside the `.count.*` glob plus
    /// rename, as in the shell `bump_counter`).
    pub fn bump_counter(&self, name: &str) {
        bump_counter_in(self.config.state_dir(), name, "main");
    }

    /// Records a 60 s retry-after deadline for `sig` in `retry_file`
    /// (the shell `record_retry_after`):
    /// `"<sig> <now+60>\n"`. The signature may itself contain a
    /// space (the guest-files cksum line), so readers split on the
    /// LAST space.
    fn record_retry_after(&self, retry_file: &str, sig: &str) {
        let deadline = epoch_secs().saturating_add(60);
        let _ = fs::write(self.state_path(retry_file), format!("{sig} {deadline}\n"));
    }

    /// True while `retry_file`'s record names `sig` with a deadline
    /// still in the future (the shell `retry_backed_off`).
    fn retry_backed_off(&self, retry_file: &str, sig: &str) -> bool {
        let contents = read_state_text(&self.state_path(retry_file));
        if contents.is_empty() {
            return false;
        }
        let (recorded_sig, until_text) = match contents.rsplit_once(' ') {
            Some((sig_part, until_part)) => (sig_part, until_part),
            None => (contents.as_str(), contents.as_str()),
        };
        if recorded_sig != sig
            || until_text.is_empty()
            || !until_text.bytes().all(|byte| byte.is_ascii_digit())
        {
            return false;
        }
        let Ok(until) = until_text.parse::<u64>() else {
            return false;
        };
        epoch_secs() < until
    }

    /// Removes `retry_file`'s record, but only when it names `sig`
    /// (the shell `clear_retry_record`).
    fn clear_retry_record(&self, retry_file: &str, sig: &str) {
        let path = self.state_path(retry_file);
        let contents = read_state_text(&path);
        let recorded_sig = contents
            .rsplit_once(' ')
            .map_or(contents.as_str(), |(sig_part, _)| sig_part);
        if recorded_sig == sig {
            let _ = fs::remove_file(&path);
        }
    }

    /// The host-apply gate (the shell `retry_gate`): false while
    /// backed off; otherwise records the 60 s deadline first and
    /// returns true. Host applies pre-record because they clobber
    /// the pasteboard and must not re-run every tick after a
    /// crash/timeout; guest uploads instead record only on failure
    /// (see their call sites).
    fn retry_gate(&self, retry_file: &str, sig: &str) -> bool {
        if self.retry_backed_off(retry_file, sig) {
            return false;
        }
        self.record_retry_after(retry_file, sig);
        true
    }

    /// Records a typed-apply failure counter at most once per
    /// payload id (the shell `note_typed_failure`): a bridge outage
    /// retrying every second must not inflate the counter.
    fn note_typed_failure(&self, counter: &str, id: &str) {
        let failed_file = self.state_path(&format!("{counter}-failed-id"));
        if read_state_text(&failed_file) != id {
            let _ = fs::write(&failed_file, id);
            self.bump_counter(counter);
        }
    }

    /// Records one failed/rejected guest-to-host file (the shell
    /// `guest_note_reject`): failed counter + last-error tag + ring
    /// event with the short reason code.
    fn guest_note_reject(&mut self, name: &str, bytes: u64, tag: &str) {
        self.bump_counter("guest_files_failed");
        self.overlay_last_error = tag.to_owned();
        self.overlay_note_event("g2h", "files", name, bytes, "failed", tag, "done");
    }

    /// Appends one event to the overlay ring (best effort, like the
    /// shell: visibility must never break the relay), then trims the
    /// ring to its last 30 lines through a temp plus rename.
    /// `dir`/`kind` outside `h2g|g2h` / `text|files|image` are
    /// dropped, a result other than `ok` reads as `failed`, and an
    /// unknown stage reads as `done` — the shell validations.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the shell overlay_note_event positional contract"
    )]
    pub fn overlay_note_event(
        &self,
        dir: &str,
        kind: &str,
        name: &str,
        bytes: u64,
        result: &str,
        error: &str,
        stage: &str,
    ) {
        if !matches!(dir, "h2g" | "g2h") || !matches!(kind, "text" | "files" | "image") {
            return;
        }
        let result = if result == "ok" { "ok" } else { "failed" };
        let stage = match stage {
            "started" | "progress" | "done" => stage,
            _ => "done",
        };
        let line = format!(
            "{{\"ts\":{},\"dir\":\"{dir}\",\"kind\":\"{kind}\",\"name\":\"{}\",\"bytes\":{bytes},\"result\":\"{result}\",\"error\":\"{}\",\"stage\":\"{stage}\"}}\n",
            epoch_secs(),
            json_escape(name),
            json_escape(error),
        );
        let events_file = self.state_path("overlay-events.jsonl");
        let append = (|| -> std::io::Result<()> {
            use std::io::Write as _;
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&events_file)?;
            file.write_all(line.as_bytes())
        })();
        if append.is_err() {
            return;
        }
        // Ring bound: keep only the last thirty lines.
        let Ok(contents) = fs::read_to_string(&events_file) else {
            return;
        };
        let lines: Vec<&str> = contents.lines().collect();
        let keep = &lines[lines.len().saturating_sub(30)..];
        let mut trimmed = String::new();
        for kept in keep {
            trimmed.push_str(kept);
            trimmed.push('\n');
        }
        let tmp = tmp_path(&events_file);
        if fs::write(&tmp, trimmed).is_ok() && fs::rename(&tmp, &events_file).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }

    /// Records the in-flight transfer (the shell
    /// `overlay_transfer_set`): `bytes_done` is the current file's
    /// downloaded count (0 at set time), `total` its expected size
    /// (0 when unknown). Uploads keep `bytes` at 0 throughout.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the shell overlay_transfer_set positional contract"
    )]
    fn overlay_transfer_set(
        &mut self,
        dir: &str,
        kind: &str,
        name: &str,
        index: u64,
        count: u64,
        bytes_done: u64,
        total: u64,
    ) {
        self.transfer = Some(OverlayTransfer {
            dir: dir.to_owned(),
            kind: kind.to_owned(),
            name: name.to_owned(),
            index,
            count,
            bytes: bytes_done,
            total,
        });
    }

    /// Updates the in-flight transfer's downloaded byte count (the
    /// shell poll loop's `overlay_transfer_bytes` stat assignment).
    fn overlay_transfer_set_bytes(&mut self, bytes: u64) {
        if let Some(transfer) = &mut self.transfer {
            transfer.bytes = bytes;
        }
    }

    /// Clears the in-flight transfer (the shell
    /// `overlay_transfer_clear`); the next snapshot reads `null`.
    fn overlay_transfer_clear(&mut self) {
        self.transfer = None;
    }

    /// True (and consumes the action file) when the overlay helper
    /// asked to cancel the in-flight transfer (the shell
    /// `overlay_take_cancel`): polled by the transfer loops on
    /// their ~250 ms cadence, so a cancel lands mid-transfer, not
    /// at tick end.
    fn overlay_take_cancel(&self) -> bool {
        let action = self.state_path("overlay-action.txt");
        if !action.exists() {
            return false;
        }
        let token = read_state_text(&action);
        let _ = fs::remove_file(&action);
        token == "cancel"
    }

    /// Publishes the overlay state snapshot (schema v1) atomically:
    /// one line to a temp file, renamed over `overlay-state.json`.
    /// Called once per tick after all clipboard work, and on the
    /// ~250 ms transfer poll cadence while a transfer runs. The
    /// embedded `transfer` is the in-flight object or `null` when
    /// idle.
    pub fn overlay_write_state(&self) {
        let lp_status_json = if !self.lp_status.is_empty()
            && self.lp_status.bytes().all(|byte| byte.is_ascii_digit())
        {
            self.lp_status.clone()
        } else {
            String::new()
        };
        let bit = |on: bool| u32::from(on);
        let mut events_json = String::new();
        if let Ok(contents) = fs::read_to_string(self.state_path("overlay-events.jsonl")) {
            let lines: Vec<&str> = contents.lines().filter(|line| !line.is_empty()).collect();
            for line in &lines[lines.len().saturating_sub(5)..] {
                if !events_json.is_empty() {
                    events_json.push(',');
                }
                events_json.push_str(line);
            }
        }
        let transfer_json = match &self.transfer {
            Some(transfer) => format!(
                "{{\"dir\":\"{}\",\"kind\":\"{}\",\"name\":\"{}\",\"index\":{},\"count\":{},\"bytes\":{},\"total\":{}}}",
                json_escape(&transfer.dir),
                json_escape(&transfer.kind),
                json_escape(&transfer.name),
                transfer.index,
                transfer.count,
                transfer.bytes,
                transfer.total,
            ),
            None => String::from("null"),
        };
        let line = format!(
            "{{\"v\":1,\"ts\":{},\"agent_pid\":{},\"lp_status\":\"{lp_status_json}\",\"clip_enabled\":{},\"clip_direction\":\"{}\",\"clip_text\":{},\"clip_files\":{},\"clip_images\":{},\"share_mounted\":{},\"last_error\":\"{}\",\"counters\":{{\"guest_files_uploaded\":{},\"guest_files_failed\":{},\"typed_files_applied\":{},\"typed_files_failed\":{},\"typed_image_applied\":{},\"typed_image_failed\":{}}},\"transfer\":{transfer_json},\"events\":[{events_json}]}}\n",
            epoch_secs(),
            std::process::id(),
            bit(self.policy.enabled),
            json_escape(&self.policy.direction),
            bit(self.policy.text),
            bit(self.policy.files),
            bit(self.policy.images),
            bit(self
                .mount_backend
                .is_mounted(&self.state_path("mount-node")),),
            json_escape(&self.overlay_last_error),
            self.counter_sum("guest_files_uploaded"),
            self.counter_sum("guest_files_failed"),
            self.counter_sum("typed_files_applied"),
            self.counter_sum("typed_files_failed"),
            self.counter_sum("typed_image_applied"),
            self.counter_sum("typed_image_failed"),
        );
        let state_file = self.state_path("overlay-state.json");
        let tmp = tmp_path(&state_file);
        if fs::write(&tmp, line).is_ok() && fs::rename(&tmp, &state_file).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }

    /// Consumes the overlay helper's action token file, if present
    /// (read-and-remove; outside a transfer every token is discarded,
    /// as in the shell tick-end consume).
    pub fn overlay_consume_action(&self) {
        let _ = fs::remove_file(self.state_path("overlay-action.txt"));
    }

    /// Creates `overlay.conf` with the helper defaults when (and
    /// only when) it does not exist yet, published by hardlink so an
    /// existing user config always wins the race. Best effort.
    pub fn overlay_ensure_conf(&self) {
        let conf_file = self.state_path("overlay.conf");
        if conf_file.exists() {
            return;
        }
        const CONF: &str = "\
# Reims overlay panel configuration. overlayd re-reads this
# file automatically when it changes; invalid values fall
# back to the defaults shown here.
# position: top-right | top-left | bottom-right | bottom-left
position=top-right
# Seconds after a finished transfer before the panel hides
# itself; 0 = never autohide.
autohide_secs=6
# 1 = clicks pass through the panel background; the action
# buttons (Open ReimsShare/Cancel/Hide) stay clickable.
clickthrough=0
# 1 = show the panel when overlayd starts; 0 = start hidden
# and only appear on transfers or new clipboard events.
show_on_start=1
";
        let tmp = tmp_path(&conf_file);
        if fs::write(&tmp, CONF).is_ok() {
            let _ = fs::hard_link(&tmp, &conf_file);
            let _ = fs::remove_file(&tmp);
        }
    }

    /// Builds the guest network report body (`name=value` lines):
    /// interface addresses, gateway, our implementation tags, the
    /// outcome counters, the last typing error tag and the mounted
    /// roots — the shell `report_network` fields, plus
    /// `agent_impl=rust` and `agent_version=<crate version>`.
    #[must_use]
    pub fn build_report_network(&self) -> String {
        // Agent identity first and unconditionally, like the shell
        // report: every report names the implementation and revision.
        let mut report = String::new();
        report.push_str("agent_impl=rust\n");
        report.push_str(&format!("agent_version={}\n", env!("CARGO_PKG_VERSION")));
        for iface in ["en0", "en1", "en2"] {
            let addr = run_capture("ipconfig", &["getifaddr", iface]);
            let addr = addr.trim();
            if !addr.is_empty() {
                report.push_str(&format!("{iface}={addr}\n"));
            }
        }
        let route = run_capture("route", &["-n", "get", "default"]);
        for line in route.lines() {
            let mut tokens = line.split_whitespace();
            if tokens.next() == Some("gateway:") {
                if let Some(gateway) = tokens.next() {
                    report.push_str(&format!("gateway={gateway}\n"));
                }
                break;
            }
        }
        for counter_name in REPORT_COUNTERS {
            let value = self.counter_sum(counter_name);
            if value != 0 {
                report.push_str(&format!("{counter_name}={value}\n"));
            }
        }
        let mut report_last_error = sanitize_tag(&self.input_last_error);
        if report_last_error.is_empty() {
            report_last_error = sanitize_tag(
                &fs::read_to_string(self.state_path("input-last-error")).unwrap_or_default(),
            );
        }
        if report_last_error.is_empty() {
            report_last_error = String::from("none");
        }
        report.push_str(&format!("input_last_error={report_last_error}\n"));
        let mut mounted: Vec<String> = Vec::new();
        // One listing for the whole report (the shell re-runs its
        // `mount | grep` per root; the listing text is identical).
        let listing = self.mount_backend.listing();
        let listing_shows = |path: &Path| listing.contains(&format!("on {} (", path.display()));
        if listing_shows(&self.state_path("mount-node")) {
            mounted.push(String::from("ReimsShare"));
        }
        let mut extras: Vec<String> = Vec::new();
        if let Ok(entries) = fs::read_dir(self.config.state_dir()) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(suffix) = name
                    .to_string_lossy()
                    .strip_prefix("mount-node-")
                    .map(str::to_owned)
                else {
                    continue;
                };
                if entry.path().is_dir() && listing_shows(&entry.path()) {
                    extras.push(format!("ReimsShare-{suffix}"));
                }
            }
        }
        extras.sort();
        mounted.extend(extras);
        if !mounted.is_empty() {
            report.push_str(&format!("mounted={}\n", mounted.join(",")));
        }
        report
    }

    /// Builds and posts the network report detached (the shell
    /// background `bridge_post_stdin`), so a bridge outage here
    /// cannot stall the relay loop.
    pub async fn report_network(&self) {
        let report = self.build_report_network();
        if report.is_empty() {
            return;
        }
        let client = self.client.clone();
        tokio::spawn(async move {
            let _ = client.post_network(&report).await;
        });
    }

    /// Guest detection and typed upload (the shell
    /// `sync_guest_typed`): when neither typed kind may upload, the
    /// probe is skipped entirely; a failed probe assumes files (the
    /// safe legacy guard) and skips the image capture; a file
    /// pasteboard wins over an image pasteboard. Runs before any
    /// host apply can overwrite the pasteboard, so the user's copy
    /// is captured and `clip_has_files` is this tick's flag.
    async fn sync_guest_typed(&mut self) {
        self.clip_has_files = false;
        if !self.policy.guest_upload_allowed("files") && !self.policy.guest_upload_allowed("image")
        {
            return;
        }
        let probe = match self.pasteboard.probe() {
            Ok(probe) => probe,
            Err(_) => {
                self.clip_has_files = true;
                return;
            }
        };
        self.clip_has_files = !probe.file_paths().is_empty();
        if self.clip_has_files {
            let change_count = u64::try_from(probe.change_count).unwrap_or(0);
            let paths: Vec<String> = probe.file_paths().to_vec();
            self.sync_guest_files(change_count, &paths).await;
            return;
        }
        self.sync_guest_image().await;
    }

    /// Uploads every file on the guest pasteboard to the bridge file
    /// portal and registers them as ONE files payload (the shell
    /// `sync_guest_files`). `change_count` is the pasteboard count
    /// at detection: the dedup signature covers cc + each
    /// `path|size|mtime`, so re-copying the same unchanged file (new
    /// cc) uploads again. Files staged under
    /// `~/ReimsClipboard-*` (our own host-applied payloads) are
    /// never re-uploaded.
    async fn sync_guest_files(&mut self, change_count: u64, paths: &[String]) {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum WorkStatus {
            Ok,
            Dir,
            Missing,
        }
        struct WorkEntry {
            path: String,
            size: u64,
            status: WorkStatus,
            echo: bool,
        }
        struct UploadEntry {
            path: String,
            size: u64,
            base: String,
            upload_name: String,
        }

        let home = self.config.home_dir().to_path_buf();
        let count = paths.len();
        // Pass 1: signature + per-file status.
        let mut sig_input = format!("cc={change_count}");
        let mut total_size: u64 = 0;
        let mut first_name = String::new();
        let mut all_echo = true;
        let mut work: Vec<WorkEntry> = Vec::new();
        for path_text in paths {
            if path_text.is_empty() {
                continue;
            }
            let echo = is_reims_staged_path(&home, path_text);
            if !echo {
                all_echo = false;
                if first_name.is_empty() {
                    first_name = path_basename(path_text).to_owned();
                }
            }
            let metadata = fs::metadata(path_text);
            let (size, status) = match &metadata {
                Ok(metadata) if metadata.is_file() => {
                    let mtime = metadata
                        .modified()
                        .ok()
                        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                        .map_or(0, |duration| duration.as_secs());
                    sig_input.push_str(&format!("{path_text}|{}|{mtime}", metadata.len()));
                    (metadata.len(), WorkStatus::Ok)
                }
                Ok(metadata) if metadata.is_dir() => {
                    sig_input.push_str(&format!("{path_text}|dir"));
                    (0, WorkStatus::Dir)
                }
                _ => {
                    sig_input.push_str(&format!("{path_text}|missing"));
                    (0, WorkStatus::Missing)
                }
            };
            if status == WorkStatus::Ok {
                total_size = total_size.saturating_add(size);
            }
            work.push(WorkEntry {
                path: path_text.clone(),
                size,
                status,
                echo,
            });
        }
        let sig = cksum_signature(&sig_input);
        if read_state_text(&self.state_path("clipboard-guest-files.hash")) == sig {
            return;
        }
        if all_echo {
            let _ = fs::write(self.state_path("clipboard-guest-files.hash"), &sig);
            return;
        }
        if count > GUEST_FILES_MAX_COUNT {
            let _ = fs::write(self.state_path("clipboard-guest-files.hash"), &sig);
            self.guest_note_reject(&first_name, total_size, "too-many-files");
            return;
        }
        // Policy gate: refuse ONCE per pasteboard copy (the reject
        // marker), leaving the signature unstored so enabling files
        // uploads this same copy on a later tick.
        if !self.policy.guest_upload_allowed("files") {
            let marker = format!("{sig}|policy-files-off");
            if read_state_text(&self.state_path("clipboard-guest-files.reject")) != marker {
                let _ = fs::write(self.state_path("clipboard-guest-files.reject"), &marker);
                self.guest_note_reject(&first_name, total_size, "policy-files-off");
            }
            return;
        }
        if self.retry_backed_off("clipboard-guest-files.retry", &sig) {
            return;
        }
        let guest_counter = read_number_file(&self.state_path("clipboard-guest-counter"), 0);
        let guest_counter_next = guest_counter.saturating_add(1);
        let prefix = format!("clip-{guest_counter_next}-");
        // Pass 2: classify. Permanent per-file problems (folder,
        // missing, unregistrable name) are refused visibly for just
        // that file; the rest of the batch still uploads.
        let mut uploads: Vec<UploadEntry> = Vec::new();
        let mut used_names: Vec<String> = Vec::new();
        let mut upload_bytes_total: u64 = 0;
        let mut first_upload_base = String::new();
        for entry in &work {
            if entry.echo {
                continue;
            }
            let base = path_basename(&entry.path).to_owned();
            match entry.status {
                WorkStatus::Dir => {
                    self.guest_note_reject(&base, 0, "is-dir");
                    continue;
                }
                WorkStatus::Missing => {
                    self.guest_note_reject(&base, 0, "missing");
                    continue;
                }
                WorkStatus::Ok => {}
            }
            if !guest_clip_name_ok(&base, &prefix) {
                self.guest_note_reject(&base, entry.size, "bad-name");
                continue;
            }
            let mut upload_name = format!("{prefix}{base}");
            let mut suffix: u64 = 2;
            while used_names.contains(&upload_name) {
                upload_name = format!("{prefix}{base}-{suffix}");
                suffix = suffix.saturating_add(1);
            }
            if upload_name.len() > 255 {
                self.guest_note_reject(&base, entry.size, "bad-name");
                continue;
            }
            used_names.push(upload_name.clone());
            if first_upload_base.is_empty() {
                first_upload_base.clone_from(&base);
            }
            upload_bytes_total = upload_bytes_total.saturating_add(entry.size);
            uploads.push(UploadEntry {
                path: entry.path.clone(),
                size: entry.size,
                base,
                upload_name,
            });
        }
        if uploads.is_empty() {
            // Everything was permanently refused (or echoed): this
            // copy is handled; a re-copy (new cc) re-evaluates.
            let _ = fs::write(self.state_path("clipboard-guest-files.hash"), &sig);
            return;
        }
        if upload_bytes_total > GUEST_FILES_MAX_TOTAL_BYTES {
            self.guest_note_reject(&first_upload_base, upload_bytes_total, "too-large");
            let _ = fs::write(self.state_path("clipboard-guest-files.hash"), &sig);
            return;
        }
        self.overlay_note_event(
            "g2h",
            "files",
            &first_upload_base,
            upload_bytes_total,
            "ok",
            "",
            "started",
        );
        let upload_count = uploads.len();
        for (index, entry) in uploads.iter().enumerate() {
            self.overlay_transfer_set(
                "g2h",
                "files",
                &entry.base,
                u64::try_from(index + 1).unwrap_or(0),
                u64::try_from(upload_count).unwrap_or(0),
                0,
                entry.size,
            );
            let max_time = if entry.size <= GUEST_UPLOAD_SMALL_LIMIT {
                GUEST_UPLOAD_SMALL_MAX_TIME
            } else {
                GUEST_UPLOAD_LARGE_MAX_TIME
            };
            let client = self.client.clone();
            let portal_path = format!("/files/{}", percent_encode_segment(&entry.upload_name));
            let src = PathBuf::from(&entry.path);
            // Uploads are indeterminate in the panel (sent bytes are
            // unobservable): the callback only republishes state and
            // consumes a cancel token, never the byte count.
            let result = client
                .post_file_streaming(&portal_path, &src, max_time, |_sent| {
                    self.overlay_write_state();
                    self.overlay_take_cancel()
                })
                .await;
            match result {
                Ok(TransferOutcome::Cancelled { .. }) => {
                    self.overlay_transfer_clear();
                    // Cancelled copy: store its signature so the same
                    // pasteboard content is not resent unprompted; a
                    // re-copy (new cc) sends.
                    let _ = fs::write(self.state_path("clipboard-guest-files.hash"), &sig);
                    self.guest_note_reject(&entry.base, entry.size, "cancelled");
                    return;
                }
                Ok(TransferOutcome::Completed { .. }) => {
                    self.overlay_note_event(
                        "g2h",
                        "files",
                        &entry.base,
                        entry.size,
                        "ok",
                        "",
                        "progress",
                    );
                }
                Err(_) => {
                    self.overlay_transfer_clear();
                    self.record_retry_after("clipboard-guest-files.retry", &sig);
                    self.guest_note_reject(&entry.base, entry.size, "upload-failed");
                    return;
                }
            }
        }
        self.overlay_transfer_clear();
        // Register once for the whole batch. The id= line keeps the
        // request shape older bridges expect; the bridge assigns the
        // real id and returns it in the body (fallback: our counter).
        let names: Vec<String> = uploads
            .iter()
            .map(|entry| entry.upload_name.clone())
            .collect();
        let client = self.client.clone();
        match client
            .register_from_files_with_requested_id(&names, guest_counter_next)
            .await
        {
            Err(_) => {
                self.record_retry_after("clipboard-guest-files.retry", &sig);
                self.guest_note_reject(&first_upload_base, upload_bytes_total, "register-failed");
            }
            Ok(server_id) => {
                self.clear_retry_record("clipboard-guest-files.retry", &sig);
                let _ = fs::write(
                    self.state_path("clipboard-guest-counter"),
                    guest_counter_next.to_string(),
                );
                // This payload originated here; record the
                // bridge-assigned id as already applied so the
                // host-to-guest step does not download the same
                // files back.
                let _ = fs::write(
                    self.state_path("clipboard-host-last-id"),
                    server_id.to_string(),
                );
                let _ = fs::write(self.state_path("clipboard-guest-files.hash"), &sig);
                for _ in 0..upload_count {
                    self.bump_counter("guest_files_uploaded");
                }
                self.overlay_note_event(
                    "g2h",
                    "files",
                    &first_upload_base,
                    upload_bytes_total,
                    "ok",
                    "",
                    "done",
                );
            }
        }
    }

    /// Uploads the pasteboard image when its bytes changed since
    /// the last successful upload (the shell `sync_guest_image`).
    /// Capture goes through the trait: on macOS `image_png` already
    /// re-encodes a TIFF-only pasteboard to PNG (`NSBitmapImageRep`,
    /// the in-process `sips` equivalent); the raw-TIFF fallback
    /// mirrors the shell capture order (PNG, then TIFF).
    async fn sync_guest_image(&mut self) {
        // Policy gate first: a forbidden image kind must not even
        // pay the capture below.
        if !self.policy.guest_upload_allowed("image") {
            return;
        }
        let captured = match self.pasteboard.image_png() {
            Ok(Some(bytes)) if !bytes.is_empty() => Some(bytes),
            _ => match self.pasteboard.image_tiff() {
                Ok(Some(bytes)) if !bytes.is_empty() => Some(bytes),
                _ => None,
            },
        };
        let Some(bytes) = captured else {
            return;
        };
        let size = bytes.len();
        if size == 0 || size > GUEST_IMAGE_MAX_BYTES {
            return;
        }
        let sig = file_checksum_bytes(&bytes);
        if read_state_text(&self.state_path("clipboard-guest-image.hash")) == sig {
            return;
        }
        if self.retry_backed_off("clipboard-guest-image.retry", &sig) {
            return;
        }
        self.overlay_transfer_set(
            "g2h",
            "image",
            "image",
            1,
            1,
            0,
            u64::try_from(size).unwrap_or(0),
        );
        let client = self.client.clone();
        let result = client
            .post_bytes_streaming(
                "/clipboard/image",
                &bytes,
                GUEST_UPLOAD_LARGE_MAX_TIME,
                |_sent| {
                    self.overlay_write_state();
                    self.overlay_take_cancel()
                },
            )
            .await;
        self.overlay_transfer_clear();
        let size_u64 = u64::try_from(size).unwrap_or(0);
        match result {
            Ok(TransferOutcome::Cancelled { .. }) => {
                // Cancelled: remember this capture so it is not
                // resent unprompted; a different image (different
                // checksum) uploads normally.
                let _ = fs::write(self.state_path("clipboard-guest-image.hash"), &sig);
                self.overlay_last_error = String::from("cancelled");
                self.overlay_note_event(
                    "g2h",
                    "image",
                    "image",
                    size_u64,
                    "failed",
                    "cancelled",
                    "done",
                );
            }
            Ok(TransferOutcome::Completed { .. }) => {
                let _ = fs::write(self.state_path("clipboard-guest-image.hash"), &sig);
                self.clear_retry_record("clipboard-guest-image.retry", &sig);
                self.overlay_note_event("g2h", "image", "image", size_u64, "ok", "", "done");
            }
            Err(_) => {
                self.record_retry_after("clipboard-guest-image.retry", &sig);
                self.overlay_last_error = String::from("upload-failed");
                self.overlay_note_event(
                    "g2h",
                    "image",
                    "image",
                    size_u64,
                    "failed",
                    "upload-failed",
                    "done",
                );
            }
        }
    }

    /// The legacy host-to-guest text apply (shell main loop): fetch
    /// the plaintext mirror and, when it is new and not already the
    /// local clipboard, write it to the pasteboard, advancing both
    /// markers and resampling `local_clip`. Gated by the caller on a
    /// successful longpoll tick.
    async fn legacy_host_text_apply(&mut self, local_clip: &mut String) -> bool {
        if !self.policy.host_apply_allowed("text") {
            return false;
        }
        let remote = self.client.get_clipboard_text().await.unwrap_or_default();
        if remote.is_empty() || remote == self.last || remote == *local_clip {
            return false;
        }
        if self.pasteboard.write_text(&remote, false).is_err() {
            return false;
        }
        self.last.clone_from(&remote);
        self.seen_text.clone_from(&remote);
        self.overlay_note_event(
            "h2g",
            "text",
            "",
            u64::try_from(remote.len()).unwrap_or(u64::MAX),
            "ok",
            "",
            "done",
        );
        *local_clip = self.pbpaste_safe();
        true
    }

    /// The legacy guest-to-host text upload (shell main loop):
    /// unconditional per tick, policy-gated inside. File paths never
    /// upload as text (`clip_has_files` from this tick's detection,
    /// plus the existing-file check); a policy-forbidden text leaves
    /// both markers behind so re-enabling retries it, while ineligible
    /// text (empty, oversized, a file path) is remembered as seen.
    async fn legacy_guest_text_upload(&mut self, local_clip: &str) -> bool {
        if local_clip == self.last || local_clip == self.seen_text {
            return false;
        }
        if self.clip_has_files {
            return false;
        }
        let eligible = !local_clip.is_empty()
            && local_clip.len() <= self.config.max_bytes
            && !Path::new(local_clip).is_file();
        if !eligible {
            self.seen_text = local_clip.to_owned();
            return false;
        }
        if !self.policy.guest_upload_allowed("text") {
            return false;
        }
        match self.client.post_legacy_text(local_clip).await {
            Ok(()) => {
                self.last = local_clip.to_owned();
                self.seen_text = local_clip.to_owned();
                self.overlay_note_event(
                    "g2h",
                    "text",
                    "",
                    u64::try_from(local_clip.len()).unwrap_or(u64::MAX),
                    "ok",
                    "",
                    "done",
                );
                true
            }
            Err(_) => false,
        }
    }

    /// The typed host-to-guest apply over the retained longpoll
    /// snapshot (the shell `apply_typed_from_host`): text via the
    /// lazy plaintext fetch, files and image via background `.part`
    /// downloads with size verification before any pasteboard write,
    /// ~250 ms overlay progress, mid-transfer cancel, a 60 s
    /// retry gate and a probe-verified timeout path. Each kind is
    /// applied once per id (tracked in `clipboard-host-last-id`) and
    /// acked only after success.
    async fn apply_typed_from_host(&mut self) {
        let Some(meta) = self.lp_meta.clone() else {
            return;
        };
        if meta.id == 0 {
            return;
        }
        let typed_last_id = read_number_file(&self.state_path("clipboard-host-last-id"), 0);
        match meta.kind.as_str() {
            "text" => {
                if !self.policy.host_apply_allowed("text") || meta.id == typed_last_id {
                    return;
                }
                let remote = self.client.get_clipboard_text().await.unwrap_or_default();
                if !remote.is_empty() && remote != self.last {
                    let local = self.pbpaste_safe();
                    if remote != local && self.pasteboard.write_text(&remote, false).is_ok() {
                        self.last.clone_from(&remote);
                        self.seen_text.clone_from(&remote);
                        self.overlay_note_event(
                            "h2g",
                            "text",
                            "",
                            u64::try_from(remote.len()).unwrap_or(u64::MAX),
                            "ok",
                            "",
                            "done",
                        );
                    }
                }
                // Record before the ack, so a lost ack never re-applies.
                let _ = fs::write(
                    self.state_path("clipboard-host-last-id"),
                    meta.id.to_string(),
                );
                let _ = self.client.ack(meta.id).await;
            }
            "files" => {
                self.apply_typed_files_from_host(&meta, typed_last_id).await;
            }
            "image" => {
                self.apply_typed_image_from_host(&meta, typed_last_id).await;
            }
            _ => {}
        }
    }

    /// Shared typed-apply pre-checks for files/image (the head of
    /// each shell branch): policy gate, the once-per-id dedup
    /// against `clipboard-host-last-id`, the user-cancelled marker
    /// (a cancelled payload is not silently re-downloaded; a new
    /// host post is), and the 60 s retry gate — which records the
    /// attempt before any download, so a failed/wedged apply cannot
    /// re-run every tick.
    fn typed_apply_precheck(&self, kind: &str, meta_id: u64, typed_last_id: u64) -> bool {
        if !self.policy.host_apply_allowed(kind) || meta_id == typed_last_id {
            return false;
        }
        if read_state_text(&self.state_path("clipboard-host-cancelled")) == meta_id.to_string() {
            return false;
        }
        self.retry_gate("clipboard-host-retry", &meta_id.to_string())
    }

    /// The typed files apply (the shell `apply_typed_from_host`
    /// files branch): each file downloads into
    /// `~/ReimsClipboard-<id>/<name>.part` with overlay progress and
    /// cancel polling, is renamed into place only at the
    /// meta-advertised size (unknown/0 from an older bridge: curl
    /// success is enough), and only then published to the
    /// pasteboard as file URLs — unless Finder is frontmost, where
    /// the batch is delivered straight into its front window's
    /// folder (see [`finder`]) and the pasteboard is cleared so the
    /// host's follow-up Cmd+V cannot duplicate the delivery. A size
    /// mismatch or a failed download refuses the whole payload
    /// before any write, and never acks.
    async fn apply_typed_files_from_host(&mut self, meta: &ClipboardMetaWire, typed_last_id: u64) {
        let meta_id = meta.id;
        if !self.typed_apply_precheck("files", meta_id, typed_last_id) {
            return;
        }
        let download_dir = self
            .config
            .home_dir()
            .join(format!("ReimsClipboard-{meta_id}"));
        let _ = fs::create_dir_all(&download_dir);
        let total_file_count = u64::try_from(meta.files.len()).unwrap_or(0);
        let expected_total_bytes: u64 = meta
            .files
            .iter()
            .fold(0_u64, |sum, file| sum.saturating_add(file.size));
        let first_name = meta
            .files
            .first()
            .map_or_else(String::new, |file| file.name.clone());
        let mut download_ok = true;
        let mut file_count: u64 = 0;
        let mut dl_bytes_done: u64 = 0;
        let mut downloaded_paths: Vec<PathBuf> = Vec::new();
        let mut started = false;
        let mut cancelled = false;
        let mut cancelled_bytes: u64 = 0;
        let mut cancelled_name = String::new();
        for file in &meta.files {
            let dl_expected = file.size;
            if !is_safe_download_name(&file.name) {
                download_ok = false;
                continue;
            }
            file_count = file_count.saturating_add(1);
            let dl_path = download_dir.join(&file.name);
            let mut part_os = dl_path.as_os_str().to_owned();
            part_os.push(".part");
            let dl_part = PathBuf::from(part_os);
            let _ = fs::remove_file(&dl_part);
            if !started {
                started = true;
                self.overlay_note_event(
                    "h2g",
                    "files",
                    &file.name,
                    expected_total_bytes,
                    "ok",
                    "",
                    "started",
                );
            }
            self.overlay_transfer_set(
                "h2g",
                "files",
                &file.name,
                file_count,
                total_file_count,
                0,
                dl_expected,
            );
            let client = self.client.clone();
            let bytes_path = format!(
                "/clipboard/bytes/{meta_id}/{}",
                percent_encode_segment(&file.name)
            );
            let result = client
                .download_to_file(&bytes_path, &dl_part, |bytes| {
                    self.overlay_transfer_set_bytes(bytes);
                    self.overlay_write_state();
                    self.overlay_take_cancel()
                })
                .await;
            match result {
                Ok(TransferOutcome::Cancelled { bytes }) => {
                    cancelled = true;
                    cancelled_bytes = bytes;
                    cancelled_name.clone_from(&file.name);
                    let _ = fs::remove_file(&dl_part);
                    break;
                }
                Ok(TransferOutcome::Completed { bytes }) => {
                    let dl_actual = fs::metadata(&dl_part).map_or(bytes, |m| m.len());
                    if dl_expected > 0 && dl_actual != dl_expected {
                        download_ok = false;
                        let _ = fs::remove_file(&dl_part);
                        continue;
                    }
                    if fs::rename(&dl_part, &dl_path).is_err() {
                        download_ok = false;
                        continue;
                    }
                    dl_bytes_done = dl_bytes_done.saturating_add(dl_actual);
                    downloaded_paths.push(dl_path);
                    self.overlay_note_event(
                        "h2g", "files", &file.name, dl_actual, "ok", "", "progress",
                    );
                }
                Err(_) => {
                    download_ok = false;
                    let _ = fs::remove_file(&dl_part);
                    continue;
                }
            }
        }
        self.overlay_transfer_clear();
        if cancelled {
            // User cancelled: nothing from this payload reaches the
            // pasteboard; the cancelled-id marker keeps later ticks
            // from re-downloading it until the host posts a new id.
            let _ = fs::write(
                self.state_path("clipboard-host-cancelled"),
                meta_id.to_string(),
            );
            self.note_typed_failure("typed_files_failed", &meta_id.to_string());
            self.overlay_last_error = String::from("cancelled");
            self.overlay_note_event(
                "h2g",
                "files",
                &cancelled_name,
                cancelled_bytes,
                "failed",
                "cancelled",
                "done",
            );
            return;
        }
        if download_ok && file_count > 0 {
            // Applying phase: keep the panel honest while the
            // probe+write below run (download bytes are complete).
            self.overlay_transfer_set(
                "h2g",
                "files",
                &first_name,
                file_count,
                total_file_count,
                dl_bytes_done,
                expected_total_bytes,
            );
            self.overlay_write_state();
            // Capture the changeCount before applying so a
            // timeout-after-write can be probed instead of counted
            // as a failure.
            let cc_before = self.pasteboard.probe().ok().map(|probe| probe.change_count);
            // Finder-targeted delivery first: with Finder frontmost
            // the files land in its front window's folder (or the
            // Desktop) directly; the cleared pasteboard keeps the
            // host's follow-up Cmd+V from pasting a second copy
            // from staging. Any failure rolls back to the
            // pasteboard delivery below.
            let mut typed_applied = false;
            if let Some(folder) = finder::finder_target_folder(&*self.pasteboard)
                && finder::deliver_files_to_folder(&downloaded_paths, &folder)
            {
                let _ = self.pasteboard.restore_flavors(&[]);
                typed_applied = true;
            }
            if !typed_applied {
                let write_result = self.pasteboard.write_files(&downloaded_paths);
                typed_applied = write_result.is_ok();
                if !typed_applied && self.timeout_write_landed_files(cc_before, &downloaded_paths) {
                    typed_applied = true;
                }
            }
            self.overlay_transfer_clear();
            if typed_applied {
                // Record before the ack: an ack failure must never
                // re-apply this payload and clobber copies the user
                // made meanwhile.
                let _ = fs::write(
                    self.state_path("clipboard-host-last-id"),
                    meta_id.to_string(),
                );
                self.clear_retry_record("clipboard-host-retry", &meta_id.to_string());
                self.prune_old_clipboard_dirs(&download_dir);
                if self.client.ack(meta_id).await.is_ok() {
                    self.bump_counter("typed_files_applied");
                    self.overlay_note_event(
                        "h2g",
                        "files",
                        &first_name,
                        dl_bytes_done,
                        "ok",
                        "",
                        "done",
                    );
                }
                let last = self.pbpaste_safe();
                self.last.clone_from(&last);
                self.seen_text.clone_from(&last);
            } else {
                self.note_typed_failure("typed_files_failed", &meta_id.to_string());
                self.overlay_note_event(
                    "h2g",
                    "files",
                    &first_name,
                    dl_bytes_done,
                    "failed",
                    "apply-failed",
                    "done",
                );
            }
        } else if file_count > 0 {
            self.note_typed_failure("typed_files_failed", &meta_id.to_string());
            self.overlay_note_event(
                "h2g",
                "files",
                &first_name,
                dl_bytes_done,
                "failed",
                "download-failed",
                "done",
            );
        }
    }

    /// The typed image apply (the shell `apply_typed_from_host`
    /// image branch): background `.part` download with the same
    /// progress/cancel polling, renamed only at the meta `size=`
    /// byte count, written to the pasteboard, echo-hash seeded so
    /// capturing it back is not uploaded as a new payload, then
    /// acked. Bytes identical to the last guest upload are our own
    /// payload coming back — ack and record, never re-apply.
    async fn apply_typed_image_from_host(&mut self, meta: &ClipboardMetaWire, typed_last_id: u64) {
        let meta_id = meta.id;
        if !self.typed_apply_precheck("image", meta_id, typed_last_id) {
            return;
        }
        let host_png_file = self.state_path("clipboard-host.png");
        let mut part_os = host_png_file.as_os_str().to_owned();
        part_os.push(".part");
        let img_part = PathBuf::from(part_os);
        let _ = fs::remove_file(&img_part);
        let meta_size = meta.size.unwrap_or(0);
        self.overlay_transfer_set("h2g", "image", "image", 1, 1, 0, meta_size);
        self.overlay_note_event("h2g", "image", "image", meta_size, "ok", "", "started");
        let client = self.client.clone();
        let result = client
            .download_to_file("/clipboard/image", &img_part, |bytes| {
                self.overlay_transfer_set_bytes(bytes);
                self.overlay_write_state();
                self.overlay_take_cancel()
            })
            .await;
        self.overlay_transfer_clear();
        let downloaded_bytes = match result {
            Ok(TransferOutcome::Cancelled { bytes }) => {
                let _ = fs::remove_file(&img_part);
                let _ = fs::write(
                    self.state_path("clipboard-host-cancelled"),
                    meta_id.to_string(),
                );
                self.note_typed_failure("typed_image_failed", &meta_id.to_string());
                self.overlay_last_error = String::from("cancelled");
                self.overlay_note_event(
                    "h2g",
                    "image",
                    "image",
                    bytes,
                    "failed",
                    "cancelled",
                    "done",
                );
                return;
            }
            Ok(TransferOutcome::Completed { bytes }) => bytes,
            Err(_) => {
                let _ = fs::remove_file(&img_part);
                self.note_typed_failure("typed_image_failed", &meta_id.to_string());
                self.overlay_note_event(
                    "h2g",
                    "image",
                    "image",
                    0,
                    "failed",
                    "download-failed",
                    "done",
                );
                return;
            }
        };
        let img_actual = fs::metadata(&img_part).map_or(downloaded_bytes, |m| m.len());
        if meta_size > 0 && img_actual != meta_size {
            let _ = fs::remove_file(&img_part);
            self.note_typed_failure("typed_image_failed", &meta_id.to_string());
            self.overlay_note_event(
                "h2g",
                "image",
                "image",
                img_actual,
                "failed",
                "download-failed",
                "done",
            );
            return;
        }
        if fs::rename(&img_part, &host_png_file).is_err() {
            self.note_typed_failure("typed_image_failed", &meta_id.to_string());
            self.overlay_note_event(
                "h2g",
                "image",
                "image",
                img_actual,
                "failed",
                "download-failed",
                "done",
            );
            return;
        }
        self.overlay_note_event("h2g", "image", "image", img_actual, "ok", "", "progress");
        let host_png_bytes = fs::read(&host_png_file).unwrap_or_default();
        // An unreadable/empty download has no checksum (the shell
        // `file_checksum` prints nothing when the file cannot be
        // read), so it can neither echo-match nor seed the hash.
        let host_png_sum = if host_png_bytes.is_empty() {
            String::new()
        } else {
            file_checksum_bytes(&host_png_bytes)
        };
        // Own echo: bytes identical to the last guest upload are our
        // own payload coming back — ack and record, never re-apply.
        if !host_png_sum.is_empty()
            && host_png_sum == read_state_text(&self.state_path("clipboard-guest-image.hash"))
        {
            let _ = fs::write(
                self.state_path("clipboard-host-last-id"),
                meta_id.to_string(),
            );
            self.clear_retry_record("clipboard-host-retry", &meta_id.to_string());
            let _ = self.client.ack(meta_id).await;
            return;
        }
        // Capture the changeCount before applying (timeout-after-write
        // probe below, as in the files branch).
        let cc_before = self.pasteboard.probe().ok().map(|probe| probe.change_count);
        let write_result = self.pasteboard.write_image_png(&host_png_bytes);
        let mut typed_applied = write_result.is_ok();
        if !typed_applied && self.timeout_write_landed_image(cc_before, &host_png_sum) {
            typed_applied = true;
        }
        if typed_applied {
            // Record before the ack (see the files branch): an ack
            // failure must not cause a re-apply over interim user
            // copies.
            let _ = fs::write(
                self.state_path("clipboard-host-last-id"),
                meta_id.to_string(),
            );
            self.clear_retry_record("clipboard-host-retry", &meta_id.to_string());
            let applied_bytes = fs::read(&host_png_file).unwrap_or_default();
            let applied_sum = if applied_bytes.is_empty() {
                String::new()
            } else {
                file_checksum_bytes(&applied_bytes)
            };
            if !applied_sum.is_empty() {
                // Seed the guest-to-host image hash with the bytes
                // just applied so capturing this same pasteboard
                // image is not uploaded straight back.
                let _ = fs::write(self.state_path("clipboard-guest-image.hash"), &applied_sum);
            }
            if self.client.ack(meta_id).await.is_ok() {
                self.bump_counter("typed_image_applied");
                let done_bytes = fs::metadata(&host_png_file).map_or(img_actual, |m| m.len());
                self.overlay_note_event("h2g", "image", "image", done_bytes, "ok", "", "done");
            }
            let last = self.pbpaste_safe();
            self.last.clone_from(&last);
            self.seen_text.clone_from(&last);
        } else {
            self.note_typed_failure("typed_image_failed", &meta_id.to_string());
            self.overlay_note_event("h2g", "image", "image", 0, "failed", "apply-failed", "done");
        }
    }

    /// Decides whether a timed-out typed files write actually
    /// landed (the shell `timeout_write_landed` files shape): the
    /// changeCount captured before the write must have moved AND
    /// the pasteboard path SET must equal the expected downloaded
    /// set — a different file copy made meanwhile must not read as
    /// landed.
    fn timeout_write_landed_files(
        &self,
        cc_before: Option<i64>,
        expected_paths: &[PathBuf],
    ) -> bool {
        let Some(before) = cc_before.filter(|cc| *cc >= 0) else {
            return false;
        };
        let Ok(probe) = self.pasteboard.probe() else {
            return false;
        };
        if probe.change_count < 0 || probe.change_count == before {
            return false;
        }
        let mut expected: Vec<String> = expected_paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        expected.sort();
        let mut actual: Vec<String> = probe.file_paths().to_vec();
        actual.sort();
        expected == actual
    }

    /// The image shape of `timeout_write_landed`: the changeCount
    /// must have moved AND the pasteboard image bytes (through the
    /// trait's probe-temp equivalent, `image_png`) must checksum
    /// exactly like the downloaded host PNG. Same conservative
    /// limitation as the shell: a re-encoded representation whose
    /// bytes differ reads as NOT landed.
    fn timeout_write_landed_image(&self, cc_before: Option<i64>, expected_sum: &str) -> bool {
        if expected_sum.is_empty() {
            return false;
        }
        let Some(before) = cc_before.filter(|cc| *cc >= 0) else {
            return false;
        };
        let Ok(probe) = self.pasteboard.probe() else {
            return false;
        };
        if probe.change_count < 0 || probe.change_count == before {
            return false;
        }
        match self.pasteboard.image_png() {
            Ok(Some(bytes)) if !bytes.is_empty() => file_checksum_bytes(&bytes) == expected_sum,
            _ => false,
        }
    }

    /// Prunes `~/ReimsClipboard-<id>/` staging dirs after a files
    /// payload was successfully applied (the shell
    /// `prune_old_clipboard_dirs`): keeps the just-applied dir plus
    /// the freshest other dir by mtime (an app may still read the
    /// previous payload through the file reference it pasted), and
    /// removes every older real staging dir. Best effort; callers
    /// invoke this only after a successful apply.
    fn prune_old_clipboard_dirs(&self, current_dir: &Path) {
        let home = self.config.home_dir();
        let Ok(entries) = fs::read_dir(home) else {
            return;
        };
        let mut dirs: Vec<(u64, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("ReimsClipboard-") {
                continue;
            }
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.file_type().is_dir() {
                continue;
            }
            let mtime = metadata
                .modified()
                .ok()
                .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |duration| duration.as_secs());
            dirs.push((mtime, path));
        }
        dirs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let freshest_other = dirs
            .iter()
            .rev()
            .find(|(_, path)| path != current_dir)
            .map(|(_, path)| path.clone());
        for (_, path) in &dirs {
            if path != current_dir && freshest_other.as_ref() != Some(path) {
                let _ = fs::remove_dir_all(path);
            }
        }
    }

    /// Bounds the launchd stderr log in place (past 1 MiB it is
    /// truncated), the shell `prune_err_log`.
    fn prune_err_log(&self) {
        const ERR_LOG: &str = "/tmp/reims-clip-agent.err.log";
        if let Ok(metadata) = fs::metadata(ERR_LOG)
            && metadata.len() > 1_048_576
        {
            let _ = fs::write(ERR_LOG, "");
        }
    }

    /// One agent tick, in the shell loop's order. The longpoll paces
    /// the loop (the bridge waits when nothing changed); error/503
    /// ticks skip only the host-to-guest applies — guest detection
    /// and the (self-gating) guest text upload run every tick.
    pub async fn tick(&mut self) -> TickOutcome {
        let mut outcome = TickOutcome::default();

        // 1. Foreground longpoll: refreshes the cached policy and the
        // meta snapshot the blocks below consume. since=lp_since; the
        // never-set slot waits like any unchanged id (S8c).
        let mut clipboard_block_ok = true;
        match self
            .client
            .longpoll_meta_full(self.lp_since, self.config.longpoll_wait_secs)
            .await
        {
            Ok(response) => {
                self.lp_status = response.status.to_string();
                if let Some(policy) = &response.policy {
                    self.policy.apply(policy);
                }
                match response.status {
                    200 => {
                        if let Some(meta) = response.meta {
                            if meta.id > 0 {
                                self.lp_since = meta.id;
                            }
                            self.lp_meta = Some(meta);
                        }
                    }
                    304 => {}
                    503 => {
                        clipboard_block_ok = false;
                        self.policy.enabled = false;
                    }
                    _ => {
                        clipboard_block_ok = false;
                    }
                }
            }
            Err(error) => {
                self.lp_status = error
                    .status()
                    .map_or_else(|| String::from("000"), |code| code.to_string());
                clipboard_block_ok = false;
            }
        }
        outcome.lp_status.clone_from(&self.lp_status);
        outcome.clipboard_block_ok = clipboard_block_ok;

        // 2. Cadences that run even when the longpoll failed: mount
        // maintenance (with the wingeom/overlay starters and the
        // network report) every 15 ticks, tick 1 first; the
        // frontmost identity report every 4 ticks.
        self.mount_ticks += 1;
        if self.mount_ticks % 15 == 1 {
            self.maybe_start_mount_tick();
            self.maybe_start_wingeom();
            self.maybe_start_overlay();
            self.report_network().await;
            self.prune_err_log();
        }
        self.front_ticks += 1;
        if self.front_ticks.is_multiple_of(4) {
            self.report_frontmost().await;
        }

        // 3. Sample the local clipboard, then guest detection BEFORE
        // any host apply can overwrite the pasteboard — the user's
        // copy is captured (and `clip_has_files` is this tick's flag).
        let mut local_clip = self.pbpaste_safe();
        self.sync_guest_typed().await;
        outcome.clip_has_files = self.clip_has_files;

        // 4. Legacy host text apply (gated on the longpoll tick).
        if clipboard_block_ok {
            outcome.legacy_host_applied = self.legacy_host_text_apply(&mut local_clip).await;
        }

        // 5. Legacy guest text upload (every tick; self-gating).
        outcome.legacy_guest_uploaded = self.legacy_guest_text_upload(&local_clip).await;

        // 6. Typed apply over the longpoll snapshot (gated likewise).
        if clipboard_block_ok {
            self.apply_typed_from_host().await;
        }

        // 7. Queued-input drain: after all clipboard work, always.
        self.type_queued_input().await;

        // 8. Share-sync cadence: background worker under flock.
        self.sync_ticks += 1;
        if self.sync_ticks.is_multiple_of(5) {
            self.sync_share_roots();
        }

        // 9. Overlay channel last: consume one action token, then
        // publish this tick's snapshot on every tick.
        self.overlay_consume_action();
        self.overlay_write_state();

        outcome
    }

    /// Runs the tick loop until graceful shutdown (the `--agent`
    /// mode): a healthy tick is paced by the bridge-side longpoll
    /// wait; an error/503 tick gets the fixed 2 s pause instead of
    /// spinning against a dead or disabled bridge. SIGTERM and
    /// Ctrl-C (the shell trap's INT TERM) set the shutdown flag
    /// through the watcher task — a signal racing a tick only
    /// drops the tick future at its next await, never touching
    /// agent state — and the loop then terminates and reaps the
    /// owned helpers via [`Agent::cleanup_children`] (no final
    /// overlay publish, like the trap) before returning.
    pub async fn run(&mut self) {
        self.install_signal_watcher();
        loop {
            if self.shutdown_requested() {
                break;
            }
            let shutdown = self.shutdown_handle();
            let outcome = tokio::select! {
                _ = shutdown.wait() => break,
                outcome = self.tick() => outcome,
            };
            if self.shutdown_requested() {
                break;
            }
            if !outcome.clipboard_block_ok {
                tokio::select! {
                    _ = shutdown.wait() => break,
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {},
                }
            }
        }
        self.cleanup_children();
    }
}

fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// The shell-style scratch path for atomic publishes:
/// `<path>.tmp-<pid>` beside the destination.
fn tmp_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_owned();
    os.push(format!(".tmp-{}", std::process::id()));
    PathBuf::from(os)
}

#[cfg(test)]
mod tests {
    use super::staged::{KEYSTROKE_SNIPPET, base64_decode_line, paste_hold_for_bundle};
    use super::*;
    use crate::FakePasteboard;

    fn test_agent(dir: &Path) -> Agent {
        Agent::new(
            AgentConfig::new("127.0.0.1:9", "secret", dir.to_path_buf()),
            Box::new(FakePasteboard::new()),
        )
    }

    #[test]
    fn read_number_file_defaults_and_parses_digits() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("n");
        assert_eq!(read_number_file(&path, 7), 7, "missing file");
        fs::write(&path, "42").expect("write");
        assert_eq!(read_number_file(&path, 7), 42);
        fs::write(&path, "42\n").expect("write");
        assert_eq!(read_number_file(&path, 7), 42, "one trailing LF tolerated");
        for bad in ["", "abc", "4x", " 42", "-3"] {
            fs::write(&path, bad).expect("write");
            assert_eq!(read_number_file(&path, 7), 7, "rejects {bad:?}");
        }
    }

    #[test]
    fn counters_keep_the_shell_file_formats_and_sum() {
        let dir = tempfile::tempdir().expect("temp dir");
        let agent = test_agent(dir.path());
        // Legacy file + per-source files sum; the tmp scratch and
        // other counters' files never leak in.
        fs::write(dir.path().join("typed_image_applied.count"), "2").expect("write");
        fs::write(dir.path().join("typed_image_applied.count.main"), "3").expect("write");
        fs::write(dir.path().join("typed_image_applied.count.sync"), "bad").expect("write");
        fs::write(
            dir.path().join("typed_image_applied.count-tmp-main-999"),
            "100",
        )
        .expect("write");
        fs::write(dir.path().join("typed_files_applied.count.main"), "50").expect("write");
        assert_eq!(agent.counter_sum("typed_image_applied"), 5);

        agent.bump_counter("typed_image_applied");
        let main = fs::read_to_string(dir.path().join("typed_image_applied.count.main"))
            .expect("main counter");
        assert_eq!(main, "4", "digits, no newline, incremented in place");
        assert_eq!(agent.counter_sum("typed_image_applied"), 6);
        assert!(
            !dir.path()
                .join(format!(
                    "typed_image_applied.count-tmp-main-{}",
                    std::process::id()
                ))
                .exists(),
            "tmp scratch renamed away"
        );
    }

    #[test]
    fn paste_hold_table_matches_the_shell_terminal_list() {
        for bundle_id in [
            "com.apple.Terminal",
            "com.googlecode.iterm2",
            "com.mitchellh.ghostty",
            "org.alacritty",
            "net.kovidgoyal.kitty",
            "io.wezfurlong.wezterm",
            "dev.warp.Warp-Stable",
            "com.github.wez.wezterm",
        ] {
            assert_eq!(
                paste_hold_for_bundle(Some(bundle_id)),
                Duration::from_millis(1200),
                "{bundle_id} holds longer"
            );
        }
        for bundle_id in [
            None,
            Some(""),
            Some("com.apple.finder"),
            Some("COM.APPLE.TERMINAL"),
        ] {
            assert_eq!(
                paste_hold_for_bundle(bundle_id),
                Duration::from_secs(1),
                "{bundle_id:?} holds the default"
            );
        }
    }

    #[test]
    fn base64_decode_line_matches_the_drain_lines() {
        assert_eq!(
            base64_decode_line(b"aGVsbG8=").expect("padded"),
            b"hello".to_vec()
        );
        assert_eq!(
            base64_decode_line(b"aGVsbG8").expect("unpadded"),
            b"hello".to_vec()
        );
        // "🚀" (f0 9f 9a 80) as the bridge drain would send it.
        assert_eq!(
            base64_decode_line(b"8J+agA==").expect("emoji"),
            vec![0xF0, 0x9F, 0x9A, 0x80]
        );
        assert_eq!(base64_decode_line(b"").expect("empty"), Vec::<u8>::new());
        assert_eq!(base64_decode_line(b"a!b"), None, "outside the alphabet");
    }

    #[test]
    fn keystroke_snippet_is_the_shell_fallback_verbatim() {
        // Normalize first: a Windows checkout may deliver CRLF despite
        // the eol=lf gitattributes pin if the file predates it.
        let snippet = KEYSTROKE_SNIPPET.replace("\r\n", "\n");
        assert!(snippet.starts_with("use framework \"AppKit\"\n"));
        assert!(snippet.contains("on run argv"), "argv contract: {snippet}");
        assert!(
            snippet.contains("tell application \"System Events\" to keystroke typeText"),
            "the System Events keystroke line: {snippet}"
        );
        assert!(
            snippet.contains("dataWithContentsOfFile:(item 1 of argv)"),
            "reads the staged text file: {snippet}"
        );
        assert!(snippet.trim_end().ends_with("end run"));
    }

    #[test]
    fn quarantine_wedged_snap_prunes_to_the_latest_three() {
        let dir = tempfile::tempdir().expect("temp dir");
        let agent = test_agent(dir.path());
        let snap = dir.path().join("paste-snap");
        fs::create_dir_all(&snap).expect("snap dir");
        fs::write(
            snap.join("manifest.txt"),
            "0\tpublic.utf8-plain-text\tsnap-0-0.bin\n",
        )
        .expect("manifest");
        for ts in [100_u64, 200, 300, 400] {
            let wedged = dir.path().join(format!("paste-snap.wedged.{ts}"));
            fs::create_dir_all(&wedged).expect("wedged dir");
            fs::write(wedged.join("manifest.txt"), "old").expect("old manifest");
        }

        assert!(agent.quarantine_wedged_paste_snap());
        assert!(!snap.exists(), "the snap dir was renamed aside");
        assert_eq!(agent.counter_sum("input_wedged"), 1);
        for ts in [100_u64, 200] {
            assert!(
                !dir.path().join(format!("paste-snap.wedged.{ts}")).exists(),
                "oldest wedged dir {ts} pruned"
            );
        }
        for ts in [300_u64, 400] {
            assert!(
                dir.path().join(format!("paste-snap.wedged.{ts}")).exists(),
                "newer wedged dir {ts} kept"
            );
        }
        let kept: Vec<String> = fs::read_dir(dir.path())
            .expect("state dir")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("paste-snap.wedged."))
            .collect();
        assert_eq!(kept.len(), 3, "latest three wedged dirs kept: {kept:?}");
    }

    #[test]
    fn json_escape_matches_the_shell_escaping() {
        assert_eq!(json_escape("plain"), "plain");
        assert_eq!(
            json_escape("a\"b\\c\td\re\nf\u{1}g\u{7f}h"),
            "a\\\"b\\\\c\\td\\re\\nfgh"
        );
        assert_eq!(json_escape("отчёт.pdf"), "отчёт.pdf");
    }

    #[test]
    fn overlay_events_ring_trims_to_thirty_and_state_embeds_last_five() {
        let dir = tempfile::tempdir().expect("temp dir");
        let agent = test_agent(dir.path());
        agent.overlay_note_event("sideways", "files", "x", 1, "ok", "", "done");
        agent.overlay_note_event("g2h", "bogus", "x", 1, "ok", "", "done");
        assert!(
            !dir.path().join("overlay-events.jsonl").exists(),
            "invalid dir/kind events are dropped before any file"
        );
        for i in 0..35 {
            agent.overlay_note_event(
                "g2h",
                "files",
                &format!("file-{i}"),
                10,
                "ok",
                "",
                "progress",
            );
        }
        agent.overlay_note_event("h2g", "text", "", 3, "yes", "", "bogus-stage");
        let events =
            fs::read_to_string(dir.path().join("overlay-events.jsonl")).expect("events ring");
        let lines: Vec<&str> = events.lines().collect();
        assert_eq!(lines.len(), 30);
        assert!(lines[0].contains("\"name\":\"file-6\""), "oldest kept");
        let last = serde_json::from_str::<serde_json::Value>(lines[29]).expect("last event");
        assert_eq!(last["result"], "failed", "non-ok reads as failed");
        assert_eq!(last["stage"], "done", "unknown stage reads as done");

        agent.overlay_write_state();
        let raw =
            fs::read_to_string(dir.path().join("overlay-state.json")).expect("state snapshot");
        assert!(
            raw.ends_with('\n') && raw.lines().count() == 1,
            "single line"
        );
        assert!(
            raw.starts_with("{\"v\":1,\"ts\":"),
            "schema-v1 field order opens the line: {raw}"
        );
        assert!(raw.contains("\"transfer\":null"), "idle transfer is null");
        let state: serde_json::Value = serde_json::from_str(&raw).expect("state parses");
        assert_eq!(state["v"], 1);
        assert_eq!(state["agent_pid"], std::process::id());
        assert_eq!(state["lp_status"], "");
        assert_eq!(state["clip_enabled"], 1);
        assert_eq!(state["clip_direction"], "bidirectional");
        assert_eq!(state["transfer"], serde_json::Value::Null);
        let embedded = state["events"].as_array().expect("events array");
        assert_eq!(embedded.len(), 5);
        assert_eq!(embedded[4]["kind"], "text");
    }

    #[test]
    fn overlay_conf_defaults_are_created_once_and_preserved() {
        let dir = tempfile::tempdir().expect("temp dir");
        let agent = test_agent(dir.path());
        agent.overlay_ensure_conf();
        let created = fs::read_to_string(dir.path().join("overlay.conf")).expect("conf");
        assert!(created.contains("position=top-right\n"));
        assert!(created.contains("autohide_secs=6\n"));
        assert!(created.contains("clickthrough=0\n"));
        assert!(created.contains("show_on_start=1\n"));
        fs::write(dir.path().join("overlay.conf"), "position=bottom-left\n").expect("edit");
        agent.overlay_ensure_conf();
        assert_eq!(
            fs::read_to_string(dir.path().join("overlay.conf")).expect("conf kept"),
            "position=bottom-left\n",
            "an existing user config is never overwritten"
        );
    }

    #[test]
    fn policy_gates_mirror_the_shell_combined_checks() {
        let mut policy = ClipPolicy::default();
        assert!(policy.guest_upload_allowed("text"));
        assert!(policy.host_apply_allowed("image"));
        assert!(!policy.guest_upload_allowed("bogus"));

        policy.direction = String::from("host_to_guest");
        assert!(!policy.guest_upload_allowed("text"));
        assert!(policy.host_apply_allowed("text"));

        policy.direction = String::from("guest_to_host");
        assert!(policy.guest_upload_allowed("files"));
        assert!(!policy.host_apply_allowed("files"));

        policy.direction = String::from("bidirectional");
        policy.files = false;
        assert!(!policy.guest_upload_allowed("files"));
        assert!(!policy.host_apply_allowed("files"));

        policy.enabled = false;
        assert!(!policy.guest_upload_allowed("text"));
        assert!(!policy.host_apply_allowed("text"));
    }

    #[test]
    fn report_body_carries_counters_tags_and_impl_lines() {
        let dir = tempfile::tempdir().expect("temp dir");
        let agent = test_agent(dir.path());
        fs::write(dir.path().join("sync_errors.count.main"), "3").expect("write");
        fs::write(dir.path().join("input-last-error"), "decode-failed").expect("write");
        // A fresh agent reloads the persisted tag at startup; this
        // one predates the write, so the report must fall back to
        // the file exactly like the shell subshell does.
        let report = agent.build_report_network();
        assert!(report.contains("agent_impl=rust\n"), "{report}");
        assert!(
            report.contains(&format!("agent_version={}\n", env!("CARGO_PKG_VERSION"))),
            "{report}"
        );
        assert!(report.contains("sync_errors=3\n"), "{report}");
        assert!(
            !report.contains("typed_files_applied="),
            "zero counters are omitted: {report}"
        );
        assert!(
            report.contains("input_last_error=decode-failed\n"),
            "{report}"
        );
    }

    #[test]
    fn posix_cksum_matches_the_system_tool() {
        // Golden vectors captured from the real `cksum` binary
        // (Git's coreutils build), `<crc> <len>` pairs.
        assert_eq!(cksum_signature(""), "4294967295 0");
        assert_eq!(cksum_signature("a"), "1220704766 1");
        assert_eq!(cksum_signature("hello\n"), "3015617425 6");
        assert_eq!(cksum_signature("123456789"), "930766865 9");
        let all_bytes: Vec<u8> = (0_u8..=255).collect();
        assert_eq!(posix_cksum(&all_bytes), 1_313_719_201);
        assert_eq!(
            file_checksum_bytes(&crate::SAMPLE_PNG_1X1),
            format!("{}-68", posix_cksum(&crate::SAMPLE_PNG_1X1))
        );
        assert!(
            file_checksum_bytes(&crate::SAMPLE_PNG_1X1).ends_with("-68"),
            "byte count rides after the dash"
        );
    }

    #[test]
    fn guest_clip_name_ok_mirrors_the_shell_validator() {
        assert!(guest_clip_name_ok("отчёт (1).pdf", "clip-1-"));
        assert!(guest_clip_name_ok("a+b#c[d].txt", "clip-12-"));
        for bad in ["", ".", "..", " lead.txt", "trail.txt ", "trail."] {
            assert!(!guest_clip_name_ok(bad, "clip-1-"), "reject {bad:?}");
        }
        for bad_char in [
            '/', '\\', ':', '*', '?', '"', '<', '>', '|', '\t', '\u{1f}', '\u{7f}',
        ] {
            let name = format!("a{bad_char}b.txt");
            assert!(!guest_clip_name_ok(&name, "clip-1-"), "reject {name:?}");
        }
        // prefix + basename byte length over the 255 portal cap.
        let long_base = "a".repeat(250);
        assert!(!guest_clip_name_ok(&long_base, "clip-123-"));
        let fits = "a".repeat(243);
        assert!(guest_clip_name_ok(&fits, "clip-123-"));
    }

    #[test]
    fn retry_markers_record_gate_and_clear_like_the_shell() {
        let dir = tempfile::tempdir().expect("temp dir");
        let agent = test_agent(dir.path());
        // A signature containing a space (the cksum `crc len` form)
        // round-trips: the deadline is the last field.
        let sig = "2173882212 13";
        agent.record_retry_after("clipboard-host-retry", sig);
        let raw = fs::read_to_string(dir.path().join("clipboard-host-retry")).expect("retry file");
        let (recorded_sig, deadline) = raw.trim_end().rsplit_once(' ').expect("deadline field");
        assert_eq!(recorded_sig, sig);
        let deadline: u64 = deadline.parse().expect("deadline digits");
        let now = epoch_secs();
        assert!(
            deadline >= now + 59 && deadline <= now + 61,
            "60 s deadline: {deadline} vs now {now}"
        );
        assert!(agent.retry_backed_off("clipboard-host-retry", sig));
        assert!(!agent.retry_backed_off("clipboard-host-retry", "other"));
        assert!(agent.retry_gate("clipboard-guest-files.retry", sig));
        assert!(!agent.retry_gate("clipboard-guest-files.retry", sig));

        // Time manipulation through the state file directly: a past
        // deadline disarms the gate, clearing removes only a
        // matching record.
        fs::write(
            dir.path().join("clipboard-host-retry"),
            format!("{sig} 1\n"),
        )
        .expect("write");
        assert!(
            !agent.retry_backed_off("clipboard-host-retry", sig),
            "past deadline is not backed off"
        );
        agent.clear_retry_record("clipboard-host-retry", "other-sig");
        assert!(
            dir.path().join("clipboard-host-retry").exists(),
            "clearing a foreign sig leaves the record"
        );
        agent.clear_retry_record("clipboard-host-retry", sig);
        assert!(
            !dir.path().join("clipboard-host-retry").exists(),
            "clearing the matching sig removes the record"
        );
    }

    #[test]
    fn typed_failure_counter_counts_once_per_id() {
        let dir = tempfile::tempdir().expect("temp dir");
        let agent = test_agent(dir.path());
        agent.note_typed_failure("typed_files_failed", "7");
        agent.note_typed_failure("typed_files_failed", "7");
        assert_eq!(agent.counter_sum("typed_files_failed"), 1);
        assert_eq!(
            fs::read_to_string(dir.path().join("typed_files_failed-failed-id")).expect("id file"),
            "7"
        );
        agent.note_typed_failure("typed_files_failed", "8");
        assert_eq!(agent.counter_sum("typed_files_failed"), 2);
    }

    #[test]
    fn overlay_transfer_serializes_and_idle_is_null() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut agent = test_agent(dir.path());
        agent.overlay_transfer_set("h2g", "files", "отчёт.bin", 1, 2, 0, 100);
        agent.overlay_transfer_set_bytes(40);
        agent.overlay_write_state();
        let raw = fs::read_to_string(dir.path().join("overlay-state.json")).expect("state");
        let state: serde_json::Value = serde_json::from_str(&raw).expect("state parses");
        assert_eq!(state["transfer"]["dir"], "h2g");
        assert_eq!(state["transfer"]["kind"], "files");
        assert_eq!(state["transfer"]["name"], "отчёт.bin");
        assert_eq!(state["transfer"]["index"], 1);
        assert_eq!(state["transfer"]["count"], 2);
        assert_eq!(state["transfer"]["bytes"], 40);
        assert_eq!(state["transfer"]["total"], 100);

        // The cancel token is consumed by the poll, exactly like the
        // shell `overlay_take_cancel`.
        fs::write(dir.path().join("overlay-action.txt"), "cancel").expect("token");
        assert!(agent.overlay_take_cancel());
        assert!(!dir.path().join("overlay-action.txt").exists());
        assert!(!agent.overlay_take_cancel(), "token consumed once");

        agent.overlay_transfer_clear();
        agent.overlay_write_state();
        let state: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(dir.path().join("overlay-state.json")).expect("state"),
        )
        .expect("state parses");
        assert_eq!(state["transfer"], serde_json::Value::Null);
    }

    #[test]
    fn staged_path_echo_filter_matches_the_shell_prefix() {
        let home = Path::new("/home/guest");
        assert!(is_reims_staged_path(
            home,
            "/home/guest/ReimsClipboard-3/a.txt"
        ));
        assert!(is_reims_staged_path(
            home,
            "/home/guest/ReimsClipboard-3/sub/a.txt"
        ));
        assert!(!is_reims_staged_path(home, "/home/guest/ReimsClipboard-3"));
        assert!(!is_reims_staged_path(home, "/home/guest/other/a.txt"));
        assert!(!is_reims_staged_path(home, "/tmp/ReimsClipboard-3/a.txt"));
        let windows_home = Path::new(r"C:\Users\guest");
        assert!(is_reims_staged_path(
            windows_home,
            r"C:\Users\guest\ReimsClipboard-3\a.txt"
        ));
    }
}
