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
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod config;
mod finder;
mod journal;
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
/// The overlay journal ring bound (lines kept in
/// `overlay-events.jsonl`): the panel's scrollable journal shows
/// the last ~50 clipboard events with their destinations, so the
/// ring and the snapshot embed below share this bound.
const OVERLAY_EVENTS_MAX: usize = 50;
/// Destination stamped on every guest-to-host journal event: the
/// payload leaves the guest for the host clipboard.
const HOST_CLIPBOARD_DEST: &str = "host clipboard";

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
    #[must_use]
    pub fn build_report_network(&self) -> String {
        // Agent identity first and unconditionally, like the shell
        // report: every report names the implementation and revision.
        let mut report = String::new();
        report.push_str("agent_impl=rust\n");
        report.push_str(&format!("agent_version={}\n", env!("CARGO_PKG_VERSION")));
        for iface in ["en0", "en1", "en2"] {
            let capture = run_capture("ipconfig", &["getifaddr", iface]);
            if let Some(addr) = parse_iface_addr(&capture) {
                report.push_str(&format!("{iface}={addr}\n"));
            }
        }
        let route = run_capture("route", &["-n", "get", "default"]);
        if let Some(gateway) = parse_default_gateway(&route) {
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
        let mut mounted: Vec<String> = Vec::new();
        // One listing for the whole report (the shell re-runs its
        // `mount | grep` per root; the listing text is identical).
        let listing = self.mount_backend.listing();
        if share::listing_shows_mounted(&listing, &self.state_path("mount-node")) {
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
                if entry.path().is_dir() && share::listing_shows_mounted(&listing, &entry.path()) {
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
                let _ = fs::write(self.state_path("clipboard-guest-image.hash"), &sig);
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
    fn overlay_events_ring_trims_to_fifty_and_state_embeds_them_all() {
        let dir = tempfile::tempdir().expect("temp dir");
        let agent = test_agent(dir.path());
        agent.overlay_note_event("sideways", "files", "x", 1, "ok", "", "done");
        agent.overlay_note_event("g2h", "bogus", "x", 1, "ok", "", "done");
        assert!(
            !dir.path().join("overlay-events.jsonl").exists(),
            "invalid dir/kind events are dropped before any file"
        );
        for i in 0..60 {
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
        agent.overlay_note_event_dest(
            "h2g",
            "files",
            "dropped.txt",
            10,
            "ok",
            "",
            "done",
            "/Users/me/Desktop",
        );
        agent.overlay_note_event("h2g", "text", "", 3, "yes", "", "bogus-stage");
        let events =
            fs::read_to_string(dir.path().join("overlay-events.jsonl")).expect("events ring");
        let lines: Vec<&str> = events.lines().collect();
        assert_eq!(lines.len(), 50);
        assert!(lines[0].contains("\"name\":\"file-12\""), "oldest kept");
        let with_dest = serde_json::from_str::<serde_json::Value>(lines[48]).expect("dest event");
        assert_eq!(
            with_dest["dest"], "/Users/me/Desktop",
            "additive dest field"
        );
        let last = serde_json::from_str::<serde_json::Value>(lines[49]).expect("last event");
        assert_eq!(last["result"], "failed", "non-ok reads as failed");
        assert_eq!(last["stage"], "done", "unknown stage reads as done");
        assert_eq!(last["dest"], "", "dest present but empty when unknown");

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
        assert_eq!(embedded.len(), 50, "the whole ring rides the snapshot");
        assert_eq!(embedded[48]["dest"], "/Users/me/Desktop");
        assert_eq!(embedded[49]["kind"], "text");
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
    fn parse_default_gateway_reads_canned_route_output() {
        // The macOS `route -n get default` shape.
        let present = "\
            route to: default\n\
            destination: default\n\
                   mask: default\n\
                gateway: 10.0.2.2\n\
              interface: en0\n\
            flags: <UP,GATEWAY,DONE>\n";
        assert_eq!(parse_default_gateway(present), Some("10.0.2.2"));
        // No gateway line at all.
        assert_eq!(
            parse_default_gateway("route to: default\ndestination: default\n"),
            None
        );
        // A gateway token glued to other text is not the anchor.
        assert_eq!(
            parse_default_gateway("xgateway: 10.0.2.2\n"),
            None,
            "the first token must be exactly gateway:"
        );
        // First gateway line wins, even when it carries no value:
        // the shell loop breaks there and prints nothing.
        assert_eq!(parse_default_gateway("gateway:\ngateway: 10.0.2.2\n"), None);
        assert_eq!(
            parse_default_gateway("gateway: 10.0.2.2\ngateway: 192.168.1.1\n"),
            Some("10.0.2.2")
        );
        // Empty and whitespace-only captures (a failed probe reads
        // as empty upstream).
        assert_eq!(parse_default_gateway(""), None);
        assert_eq!(parse_default_gateway("  \n\t\n"), None);
    }

    #[test]
    fn parse_iface_addr_trims_and_rejects_empty() {
        assert_eq!(parse_iface_addr("192.168.1.10\n"), Some("192.168.1.10"));
        assert_eq!(parse_iface_addr("  10.0.0.5 \r\n"), Some("10.0.0.5"));
        assert_eq!(parse_iface_addr(""), None);
        assert_eq!(parse_iface_addr("\n"), None);
        assert_eq!(parse_iface_addr("  \t \n"), None);
    }

    #[test]
    fn parse_digits_option_is_the_shared_pidfile_and_cc_shape() {
        assert_eq!(parse_digits_option("4242"), Some(4242));
        assert_eq!(parse_digits_option("4242\n"), Some(4242));
        assert_eq!(parse_digits_option("4242\r\n"), Some(4242));
        assert_eq!(parse_digits_option(""), None);
        assert_eq!(parse_digits_option("abc"), None);
        assert_eq!(parse_digits_option("42x"), None);
        assert_eq!(parse_digits_option("-3"), None);
        assert_eq!(parse_digits_option(" 42"), None);
        assert_eq!(
            parse_digits_option("99999999999999999999999"),
            None,
            "overflow reads as absent (unlike read_number_file's saturating counters)"
        );
    }

    #[test]
    fn ps_command_matches_requires_the_exact_binary_path() {
        let bin = Path::new("/state/wingeom");
        assert!(ps_command_matches("/state/wingeom", bin));
        assert!(!ps_command_matches("/state/wingeom-helper", bin));
        assert!(!ps_command_matches("/state/winge", bin));
        assert!(!ps_command_matches("/state/wingeom --flag", bin));
        assert!(!ps_command_matches("", bin));
        assert!(!ps_command_matches(
            "/state/wingeom",
            Path::new("/state/overlayd")
        ));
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
        assert!(guest_clip_name_ok("отчёт (1).pdf"));
        assert!(guest_clip_name_ok("a+b#c[d].txt"));
        // A leading dot passes (only the exact "." and ".." refuse),
        // matching core's clipboard-name semantics.
        assert!(guest_clip_name_ok(".hidden"));
        for bad in ["", ".", "..", " lead.txt", "trail.txt ", "trail."] {
            assert!(!guest_clip_name_ok(bad), "reject {bad:?}");
        }
        for bad_char in [
            '/', '\\', ':', '*', '?', '"', '<', '>', '|', '\t', '\u{1f}', '\u{7f}', '\u{80}',
            '\u{85}', '\u{9f}',
        ] {
            let name = format!("a{bad_char}b.txt");
            assert!(!guest_clip_name_ok(&name), "reject {name:?}");
        }
        // The basename itself against the 255 portal cap (no prefix
        // rides it any more, so the full 255 bytes are usable).
        assert!(!guest_clip_name_ok(&"a".repeat(256)));
        assert!(guest_clip_name_ok(&"a".repeat(255)));
        assert!(guest_clip_name_ok(&"a".repeat(250)));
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
