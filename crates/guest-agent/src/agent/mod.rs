//! Guest agent loop: the 1 s tick with its legacy text path (2a)
//! and its typed files/image sync in both directions (2b), over the
//! crate's [`Pasteboard`] trait.
//!
//! The tick order, markers, state files, counters and overlay
//! channel:
//! foreground longpoll -> cadence jobs -> guest detection and upload
//! (`sync_guest_typed`: files win over image) -> legacy host text
//! apply -> legacy guest text upload -> typed apply (text, files,
//! image with background `.part` downloads, size verification,
//! ~250 ms overlay progress and mid-transfer cancel) ->
//! queued-input drain with the staged-paste machine (phase 2c:
//! snapshot + manifest/staged-cc protocol, paste signal, hold,
//! restore, wedge quarantine, keystroke fallback) -> share-sync
//! cadence -> overlay state publish. Transfers publish the
//! schema-v1 `transfer` section while they run and consume the
//! overlay cancel token. Phase 2d (`agent::share`) fills the
//! mount-tick and share-sync cadences: roots layout behind canonical
//! symlinks, the bounded mount probe/`mount_webdav`/unmount machine
//! with mode flips, and the manifest-diff HTTP sync worker, all
//! under `flock` locks on `sync.lock`/`mount.lock`. Phase 2e
//! (`agent::supervision`) fills the last stubs: the frontmost
//! identity report, the wingeom FIFO lifecycle, overlayd
//! supervision, and signal-driven graceful shutdown.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod change_gate;
mod clip_echo;
mod config;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod drag_in;
mod finder;
mod journal;
mod session;
mod share;
mod staged;
mod supervision;
mod typed;

pub use config::{AgentConfig, AgentConfigError, json_escape, read_number_file};
#[cfg_attr(
    not(any(target_os = "macos", test)),
    expect(
        unused_imports,
        reason = "only the macOS Finder runner seam and its platform-free tests name the type"
    )
)]
pub(crate) use share::BoundedRun;
pub(crate) use share::run_bounded_with_stdin;
pub use share::{
    FileLockGuard, MountBackend, RealMountBackend, cksum_signature, file_checksum_bytes,
    posix_cksum, try_acquire_file_lock,
};
pub use supervision::ShutdownHandle;

#[cfg(any(unix, test))]
use config::ps_command_matches;
use config::{
    ClipPolicy, is_reims_staged_path, parse_digits_option, path_basename, read_state_text,
    sanitize_tag,
};
pub(crate) use config::{SLIRP_BRIDGE_PORT, SLIRP_GATEWAY_HOST, guest_clip_name_ok};

use crate::Pasteboard;
use crate::bridge::{
    BridgeClient, ClipboardMetaWire, ExchangeError, PORTAL_UPLOAD_ID_HEADER, TransferOutcome,
    is_safe_download_name, macos_copy_name, percent_encode_segment, unique_macos_name,
};

/// Default legacy-text size cap in bytes
/// (`REIMS_CLIPBOARD_MAX_BYTES`).
pub const DEFAULT_MAX_BYTES: usize = 1_048_576;

/// Backoff after a clipboard transfer failure, in seconds: one gate for
/// host applies and guest uploads alike.
const RETRY_BACKOFF_SECS: u64 = 60;

/// Splits one retry record (`<signature> <deadline-epoch-secs>`): the
/// signature may itself contain a space (the guest-files cksum line), so
/// the deadline is what follows the LAST space. A record without a
/// numeric deadline returns `None` for it; readers treat that as "no
/// backoff" / "due now".
fn parse_retry_record(contents: &str) -> (&str, Option<u64>) {
    match contents.rsplit_once(' ') {
        Some((sig, until)) => (sig, until.trim().parse().ok()),
        None => (contents, None),
    }
}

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
/// The overlay journal ring bound (lines kept in
/// `overlay-events.jsonl`): the panel's scrollable journal shows
/// the last ~50 clipboard events with their destinations, so the
/// ring and the snapshot embed below share this bound.
const OVERLAY_EVENTS_MAX: usize = 50;
/// Destination stamped on every guest-to-host journal event: the
/// payload leaves the guest for the host clipboard.
const HOST_CLIPBOARD_DEST: &str = "host clipboard";

/// Outcome counters summed into the network report, in the shell
/// agent's report order (every `.count.*` per-source file; a counter
/// reads as absent when the sum is 0).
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

/// Parses one `ipconfig getifaddr <iface>` capture: the trimmed
/// address, or `None` when the capture is empty (the shell report
/// prints the iface line only for a non-empty answer).
fn parse_iface_addr(ipconfig_output: &str) -> Option<&str> {
    let addr = ipconfig_output.trim();
    (!addr.is_empty()).then_some(addr)
}

/// Parses the default gateway out of one `route -n get default`
/// capture: the token after the first line whose first token is
/// exactly `gateway:`. Absent (no such line, or the line carries no
/// value) reads as `None` and the report omits the gateway line,
/// exactly like the shell grep pipeline.
fn parse_default_gateway(route_text: &str) -> Option<&str> {
    for line in route_text.lines() {
        let mut tokens = line.split_whitespace();
        if tokens.next() == Some("gateway:") {
            return tokens.next();
        }
    }
    None
}

/// The subprocess probes of one network report, collected together so
/// the blocking half can run off the runtime thread (see
/// [`Agent::report_network`]).
#[derive(Default)]
struct NetworkProbes {
    /// `en0=...` lines in probe order, only for interfaces that answered.
    iface_lines: Vec<String>,
    /// The default gateway, when `route` named one.
    gateway: Option<String>,
    /// Mounted root labels (`ReimsShare`, `ReimsShare-<id>`), extras sorted.
    mounted: Vec<String>,
}

/// Runs every blocking probe of the network report: the three
/// `ipconfig getifaddr` captures, `route -n get default` and the
/// `mount` listing scan over the state dir. Shared by the synchronous
/// [`Agent::build_report_network`] and the async
/// [`Agent::report_network`] (which runs it on a blocking thread), so
/// the report content cannot diverge between the two paths.
fn probe_network(
    capture: &(dyn Fn(&str, &[&str]) -> String + Send + Sync),
    backend: &dyn share::MountBackend,
    state_dir: &Path,
) -> NetworkProbes {
    let mut probes = NetworkProbes::default();
    for iface in ["en0", "en1", "en2"] {
        let captured = capture("ipconfig", &["getifaddr", iface]);
        if let Some(addr) = parse_iface_addr(&captured) {
            probes.iface_lines.push(format!("{iface}={addr}"));
        }
    }
    let route = capture("route", &["-n", "get", "default"]);
    if let Some(gateway) = parse_default_gateway(&route) {
        probes.gateway = Some(gateway.to_owned());
    }
    // One listing for the whole report (the shell re-runs its
    // `mount | grep` per root; the listing text is identical).
    let listing = backend.listing();
    if share::listing_shows_mounted(&listing, &state_dir.join("mount-node")) {
        probes.mounted.push(String::from("ReimsShare"));
    }
    let mut extras: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(state_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(suffix) = name
                .to_string_lossy()
                .strip_prefix("mount-node-")
                .map(str::to_owned)
            else {
                continue;
            };
            if entry.path().is_dir() && share::listing_shows_mounted(&listing, &entry.path()) {
                extras.push(format!("ReimsShare-{suffix}"));
            }
        }
    }
    extras.sort();
    probes.mounted.extend(extras);
    probes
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
/// [`Agent::with_keystroke_runner`]): `Send` so the agent can hand it to
/// the blocking pool, and behind a mutex so the agent keeps the slot
/// while a blocking call runs (a cancelled await never loses it).
type KeystrokeRunner = Box<dyn FnMut(&Path) -> bool + Send>;

/// The network-report capture seam (see
/// [`Agent::with_capture_runner`]): a shared `Fn` because the async
/// report hands a clone to the blocking thread that runs the probes.
type CaptureRunner = std::sync::Arc<dyn Fn(&str, &[&str]) -> String + Send + Sync>;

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
    /// The pasteboard change gate: skips the typed probe/capture while
    /// the clipboard is unchanged (see [`change_gate`]).
    change_gate: change_gate::ChangeGate,
    policy: ClipPolicy,
    /// Last meta id the bridge answered 200 with (0 at start; the
    /// never-set id-0 slot never advances it — S8c).
    lp_since: u64,
    /// Last longpoll status as a string (`""` before the first poll).
    lp_status: String,
    /// The retained 200 meta snapshot, consumed by the typed apply
    /// and kept across 304 ticks so a failed apply retries from it.
    lp_meta: Option<ClipboardMetaWire>,
    /// The bridge session epoch adopted last (0 = none), mirrored in
    /// [`clip_echo::BRIDGE_EPOCH_STATE`]; see [`session`].
    bridge_epoch: u64,
    /// Last queued-typing outcome tag, reloaded from the persisted
    /// `input-last-error` file at startup.
    input_last_error: String,
    /// The staged-paste hold override (tests record the requested
    /// durations and act during the hold instead of really waiting);
    /// `None` sleeps the real hold on the agent thread, like the
    /// shell `sleep`.
    hold_sleeper: Option<HoldSleeper>,
    /// The keystroke-fallback runner override (tests substitute a
    /// recording double for the osascript spawn); `None` runs the
    /// real bounded `osascript` snippet (see
    /// [`run_keystroke_snippet`]). Shared with the blocking task that
    /// runs it, so the slot survives a cancelled await.
    keystroke_runner: Option<std::sync::Arc<std::sync::Mutex<KeystrokeRunner>>>,
    /// The network-report probe override (tests inject canned or
    /// deliberately slow captures instead of spawning
    /// `ipconfig`/`route`); the production default runs the real
    /// bounded captures.
    capture_runner: CaptureRunner,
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
    /// Signalled by the fast drag watcher when a guest drag starts: the
    /// tick's idle longpoll yields at once, so the drag's files upload
    /// while the person is still carrying them to the edge.
    drag_wake: Arc<tokio::sync::Notify>,
}

impl Agent {
    /// Creates an agent over `pasteboard`, creating the state
    /// directory if needed and seeding the legacy markers from the
    /// current pasteboard (the shell startup seed, so loading the
    /// agent does not immediately upload whatever is already there).
    pub fn new(config: AgentConfig, pasteboard: Box<dyn Pasteboard>) -> Self {
        let _ = fs::create_dir_all(config.state_dir());
        // A crash inside a share download's fallback replace may have
        // stranded a destination under an aside name; restore it before
        // any sync work runs.
        share::recover_move_asides(config.state_dir());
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
            change_gate: change_gate::ChangeGate::default(),
            policy: ClipPolicy::default(),
            lp_since: 0,
            lp_status: String::new(),
            lp_meta: None,
            bridge_epoch: 0,
            input_last_error,
            hold_sleeper: None,
            keystroke_runner: None,
            capture_runner: std::sync::Arc::new(run_capture),
            overlay_last_error: String::new(),
            transfer: None,
            mount_backend,
            mount_ticks: 0,
            front_ticks: 0,
            sync_ticks: 0,
            helpers: supervision::HelperState::default(),
            shutdown: ShutdownHandle::default(),
            drag_wake: Arc::new(tokio::sync::Notify::new()),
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
    /// production default runs the real bounded snippet. The closure
    /// must be `Send` because it runs on the blocking pool.
    #[must_use]
    pub fn with_keystroke_runner(
        mut self,
        runner: impl FnMut(&Path) -> bool + Send + 'static,
    ) -> Self {
        self.keystroke_runner = Some(std::sync::Arc::new(std::sync::Mutex::new(Box::new(runner))));
        self
    }

    /// Overrides the network-report probes (the test seam for the
    /// `ipconfig`/`route` captures: canned output, or a deliberately
    /// slow runner proving the async report keeps the runtime
    /// responsive). The production default runs the real bounded
    /// captures.
    #[must_use]
    pub fn with_capture_runner(
        mut self,
        runner: impl Fn(&str, &[&str]) -> String + Send + Sync + 'static,
    ) -> Self {
        self.capture_runner = std::sync::Arc::new(runner);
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

    /// Sums one outcome counter exactly like the shell report: every
    /// `<name>.count.*` per-source file (the `.count-tmp-` scratch
    /// files never match).
    #[must_use]
    pub fn counter_sum(&self, name: &str) -> u64 {
        let mut total = 0_u64;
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

    /// Records a retry-after deadline for `sig` in `retry_file`:
    /// `"<sig> <now+RETRY_BACKOFF_SECS>\n"`. The signature may itself
    /// contain a space (the guest-files cksum line), so readers split
    /// on the LAST space (see [`parse_retry_record`]).
    fn record_retry_after(&self, retry_file: &str, sig: &str) {
        let deadline = epoch_secs().saturating_add(RETRY_BACKOFF_SECS);
        let _ = fs::write(self.state_path(retry_file), format!("{sig} {deadline}\n"));
    }

    /// True while `retry_file`'s record names `sig` with a deadline
    /// still in the future.
    fn retry_backed_off(&self, retry_file: &str, sig: &str) -> bool {
        let contents = read_state_text(&self.state_path(retry_file));
        if contents.is_empty() {
            return false;
        }
        let (recorded_sig, until) = parse_retry_record(&contents);
        recorded_sig == sig && until.is_some_and(|until| epoch_secs() < until)
    }

    /// Removes `retry_file`'s record, but only when it names `sig`.
    fn clear_retry_record(&self, retry_file: &str, sig: &str) {
        let path = self.state_path(retry_file);
        let contents = read_state_text(&path);
        if parse_retry_record(&contents).0 == sig {
            let _ = fs::remove_file(&path);
        }
    }

    /// The host-apply gate: false while backed off; otherwise records
    /// the retry deadline first and returns true. Host applies
    /// pre-record because they clobber the pasteboard and must not
    /// re-run every tick after a crash/timeout; guest uploads instead
    /// record only on failure (see their call sites).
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
        self.overlay_note_event_full(
            "g2h",
            "files",
            name,
            bytes,
            "failed",
            tag,
            "done",
            HOST_CLIPBOARD_DEST,
            "copy",
            "",
        );
    }

    /// Builds the guest network report body (`name=value` lines):
    /// interface addresses, gateway, our implementation tags, the
    /// outcome counters, the last typing error tag and the mounted
    /// roots — the shell `report_network` fields, plus
    /// `agent_impl=rust` and `agent_version=<crate version>`.
    ///
    /// Synchronous on purpose: the probes run inline here. The agent
    /// tick uses [`Self::report_network`], which offloads the same
    /// probes to a blocking thread.
    #[must_use]
    pub fn build_report_network(&self) -> String {
        let probes = probe_network(
            self.capture_runner.as_ref(),
            self.mount_backend.as_ref(),
            self.config.state_dir(),
        );
        self.render_report_network(probes)
    }

    /// Formats the report from collected probes: identity first and
    /// unconditionally (like the shell report), then the probed
    /// interface/gateway lines, counters, typing error, DNS proxy
    /// state and mounted roots.
    fn render_report_network(&self, probes: NetworkProbes) -> String {
        let mut report = String::new();
        report.push_str("agent_impl=rust\n");
        report.push_str(&format!("agent_version={}\n", env!("CARGO_PKG_VERSION")));
        for line in &probes.iface_lines {
            report.push_str(line);
            report.push('\n');
        }
        if let Some(gateway) = &probes.gateway {
            report.push_str(&format!("gateway={gateway}\n"));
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
        // Host-DNS proxy state from its status heartbeat (written by
        // the separate `--dns-proxy` daemon; both false when the
        // daemon never ran or its file is gone).
        let (dns_active, dns_stale) = crate::dns_proxy::dns_status();
        report.push_str(&format!(
            "dns_active={}\ndns_stale={}\n",
            u32::from(dns_active),
            u32::from(dns_stale)
        ));
        if !probes.mounted.is_empty() {
            report.push_str(&format!("mounted={}\n", probes.mounted.join(",")));
        }
        report
    }

    /// Builds and posts the network report detached (the shell
    /// background `bridge_post_stdin`), so a bridge outage here
    /// cannot stall the relay loop. The subprocess probes (`ipconfig`
    /// x3, `route`, the `mount` listing) run on a blocking thread:
    /// the agent runtime is current-thread, so running them inline
    /// would stall clipboard work, the 10 s paste wait and signal
    /// handling.
    pub async fn report_network(&self) {
        let capture = std::sync::Arc::clone(&self.capture_runner);
        let backend = std::sync::Arc::clone(&self.mount_backend);
        let state_dir = self.config.state_dir().to_path_buf();
        let probes = tokio::task::spawn_blocking(move || {
            probe_network(capture.as_ref(), backend.as_ref(), &state_dir)
        })
        .await
        .unwrap_or_default();
        let report = self.render_report_network(probes);
        if report.is_empty() {
            return;
        }
        let client = self.client.clone();
        tokio::spawn(async move {
            let _ = client.post_network(&report).await;
        });
    }

    /// Guest detection and typed upload (the shell `sync_guest_typed`),
    /// change-gated; a failed probe assumes files (the safe legacy guard).
    async fn sync_guest_typed(&mut self) {
        self.clip_has_files = false;
        // A drag in progress is the person's gesture: its files go with the
        // `drag` method, which the host turns into its own drag, and the
        // general pasteboard is not uploaded this tick.
        if let Ok(Some(drag)) = self.pasteboard.drag_probe()
            && !drag.file_paths().is_empty()
        {
            let change_count = u64::try_from(drag.change_count).unwrap_or(0);
            let paths: Vec<String> = drag.file_paths().to_vec();
            self.sync_guest_files(change_count, &paths, true).await;
            return;
        }
        if let Some(has_files) = self.change_gate.open(
            self.pasteboard.as_ref(),
            self.config.state_dir(),
            &self.policy,
        ) {
            self.clip_has_files = has_files;
            return;
        }
        let probe = match self.pasteboard.probe_detection() {
            Ok(probe) => probe,
            Err(_) => {
                self.change_gate.invalidate();
                self.clip_has_files = true;
                return;
            }
        };
        self.clip_has_files = self.change_gate.record(!probe.file_paths().is_empty());
        if self.clip_has_files {
            let change_count = u64::try_from(probe.change_count).unwrap_or(0);
            let paths: Vec<String> = probe.file_paths().to_vec();
            self.sync_guest_files(change_count, &paths, false).await;
            return;
        }
        self.sync_guest_image().await;
    }

    /// Uploads the changed pasteboard image: PNG first, raw TIFF second.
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
        if read_state_text(&self.state_path(clip_echo::IMAGE_ECHO_STATE)) == sig {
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
                let _ = fs::write(self.state_path(clip_echo::IMAGE_ECHO_STATE), &sig);
                self.overlay_last_error = String::from("cancelled");
                let dim = journal::png_dimensions(&bytes);
                self.overlay_note_event_full(
                    "g2h",
                    "image",
                    "image",
                    size_u64,
                    "failed",
                    "cancelled",
                    "done",
                    HOST_CLIPBOARD_DEST,
                    "copy",
                    &dim,
                );
            }
            Ok(TransferOutcome::Completed { .. }) => {
                let _ = fs::write(self.state_path(clip_echo::IMAGE_ECHO_STATE), &sig);
                self.clear_retry_record("clipboard-guest-image.retry", &sig);
                let dim = journal::png_dimensions(&bytes);
                self.overlay_note_event_full(
                    "g2h",
                    "image",
                    "image",
                    size_u64,
                    "ok",
                    "",
                    "done",
                    HOST_CLIPBOARD_DEST,
                    "copy",
                    &dim,
                );
            }
            Err(_) => {
                self.record_retry_after("clipboard-guest-image.retry", &sig);
                self.overlay_last_error = String::from("upload-failed");
                let dim = journal::png_dimensions(&bytes);
                self.overlay_note_event_full(
                    "g2h",
                    "image",
                    "image",
                    size_u64,
                    "failed",
                    "upload-failed",
                    "done",
                    HOST_CLIPBOARD_DEST,
                    "copy",
                    &dim,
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
        let dest = self.pasteboard_dest();
        self.overlay_note_event_full(
            "h2g",
            "text",
            "",
            u64::try_from(remote.len()).unwrap_or(u64::MAX),
            "ok",
            "",
            "done",
            &dest,
            "copy",
            "",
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
                self.overlay_note_event_full(
                    "g2h",
                    "text",
                    "",
                    u64::try_from(local_clip.len()).unwrap_or(u64::MAX),
                    "ok",
                    "",
                    "done",
                    HOST_CLIPBOARD_DEST,
                    "copy",
                    "",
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
    /// recorded only after success.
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
                        let dest = self.pasteboard_dest();
                        self.overlay_note_event_full(
                            "h2g",
                            "text",
                            "",
                            u64::try_from(remote.len()).unwrap_or(u64::MAX),
                            "ok",
                            "",
                            "done",
                            &dest,
                            journal::meta_method(&meta),
                            "",
                        );
                    }
                }
                // Record the applied id so a lost write never re-applies.
                let _ = fs::write(
                    self.state_path("clipboard-host-last-id"),
                    meta.id.to_string(),
                );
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
        // never-set slot waits like any unchanged id (S8c). A guest
        // drag starting wakes the wait at once: its files must reach
        // the bridge while the person is still carrying them to the
        // window's edge, not up to a longpoll later.
        let mut clipboard_block_ok = true;
        let mut drag_wake_skipped = false;
        let answer = {
            let longpoll = self
                .client
                .longpoll_meta_full(self.lp_since, self.config.longpoll_wait_secs);
            tokio::pin!(longpoll);
            tokio::select! {
                biased;
                _ = self.drag_wake.notified() => {
                    drag_wake_skipped = true;
                    None
                }
                got = &mut longpoll => Some(got),
            }
        };
        match answer {
            None => {
                // The drag's upload is this tick's work; the host's
                // payloads are left for the next tick's longpoll.
                clipboard_block_ok = false;
            }
            Some(Ok(response)) => {
                self.lp_status = response.status.to_string();
                if let Some(policy) = &response.policy {
                    self.policy.apply(policy);
                    self.adopt_bridge_epoch(policy.epoch);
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
            Some(Err(error)) => {
                self.lp_status = error
                    .status()
                    .map_or_else(|| String::from("000"), |code| code.to_string());
                clipboard_block_ok = false;
            }
        }
        outcome.lp_status.clone_from(&self.lp_status);
        outcome.clipboard_block_ok = clipboard_block_ok || drag_wake_skipped;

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

        // 3. Sample the local clipboard (the user's copy is captured here).
        let mut local_clip = self.pbpaste_safe();
        self.sync_guest_typed().await;
        outcome.clip_has_files = self.clip_has_files;

        // 4. Guest text upload first: a fresh copy must survive host applies.
        outcome.legacy_guest_uploaded = self.legacy_guest_text_upload(&local_clip).await;

        // 5. Host text apply (longpoll-gated), skipped when the copy just went out.
        if clipboard_block_ok && !outcome.legacy_guest_uploaded {
            outcome.legacy_host_applied = self.legacy_host_text_apply(&mut local_clip).await;
        }

        // 6. Typed apply over the longpoll snapshot (gated likewise).
        if clipboard_block_ok && !outcome.legacy_guest_uploaded {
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
        // The drag pasteboard is watched on a thread of its own, faster
        // than the tick loop's longpoll: a drag's files start uploading
        // the moment Finder starts the drag (see `drag_wake`).
        #[cfg(target_os = "macos")]
        crate::macos::spawn_drag_watcher(Arc::clone(&self.drag_wake));
        #[cfg(target_os = "macos")]
        drag_in::spawn(self.client.clone(), self.config.state_dir().to_path_buf());
        // A fresh agent clears an earlier process's mount retry stamp and
        // starts the mount pass at once, so a manual start after a boot-time
        // attempt without network gets the live WebDAV mount without waiting.
        share::clear_mount_attempts(self.config.state_dir());
        self.maybe_start_mount_tick();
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
mod tests;
