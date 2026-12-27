//! Guest-agent self-update and tool reconciliation over the bridge
//! `/tools` route.
//!
//! The launcher serves the current payload at `/tools/<name>` from a
//! host-only directory the guest cannot write (never the shared folder),
//! with a manifest at `/tools/guest-agent.version`:
//!
//! ```text
//! version=0.6.4
//! size=12345678
//! sha256=<64 hex digits>
//! file=wingeom size=1234 sha256=<64 hex digits>
//! file=overlayd size=1234 sha256=<64 hex digits>
//! file=reims-clip-agent.plist size=1234 sha256=<64 hex digits>
//! file=guest-tools.conf size=1234 sha256=<64 hex digits>
//! ```
//!
//! The agent reads that manifest at start and on a slow interval. A
//! strictly newer version (or a hash mismatch at the same version) is
//! downloaded into a temp file beside its destination, verified (the
//! manifest size is a hard bound, the body must be exactly that long, and
//! its SHA-256 must match), made executable and atomically renamed into
//! place; the process then exits and launchd's `KeepAlive` starts the new
//! binary. An equal or older served version with matching hashes is
//! ignored (never a downgrade), and every failure removes the temp file
//! and keeps the old file in place.
//!
//! The same verified pass reconciles the helpers, the static LaunchAgent
//! plist and the served conf: a changed bridge port reaches the agent as a
//! conf rewrite, and the restart that follows reconnects on the new port.
//! A `403` from the tools route (the VM's guest-tools switch is off) or
//! `enabled=false` in the local conf stops the pass without touching
//! anything.
//!
//! Loop protection: `<state>/update-guard` records the last attempted
//! version with an attempt count and a timestamp, and the same version
//! backs off exponentially after a failure (or after a swap that did not
//! stick). A staged paste (`paste-snap` present) or a running transfer
//! (`overlay-state.json`'s `transfer` non-null) defers the swap until a
//! quiet point; the caller then waits for quiet before restarting.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

use crate::agent::ShutdownHandle;
use crate::bridge::{BridgeClient, ExchangeError, TransferOutcome};

mod manifest;

pub use manifest::{AgentManifest, MAX_AGENT_BYTES, ManifestFile, is_tool_file_name};

/// Route prefix of the guest-tools payload.
pub const TOOLS_PREFIX: &str = "/tools/";
/// Name of the version manifest in the tools payload.
pub const VERSION_MANIFEST_NAME: &str = "guest-agent.version";
/// Name of the agent binary in the tools payload.
pub const AGENT_BINARY_NAME: &str = "guest-agent";
/// Name of the window-geometry helper.
pub const WINGEOM_BINARY_NAME: &str = "wingeom";
/// Name of the overlay helper.
pub const OVERLAYD_BINARY_NAME: &str = "overlayd";
/// Name of the static LaunchAgent plist.
pub const PLIST_NAME: &str = "reims-clip-agent.plist";
/// Name of the served conf (host, port, token, enabled, clipboard cap).
pub const CONF_NAME: &str = "guest-tools.conf";
/// Name of the served root-daemon conf (host, port, token, legacy ports,
/// min_uid). The root daemon reconciles its own root-only copy from this
/// verified payload so network, port, token and switch changes propagate
/// without manual bootstrap.
pub const DAEMON_CONF_NAME: &str = "guest-tools-daemon.conf";
/// Cap on the version manifest body.
const MAX_MANIFEST_BYTES: u64 = 16 * 1024;
/// First retry delay after a failed attempt at one version; doubles per
/// attempt so a broken served binary cannot retry on every restart.
const BACKOFF_BASE_SECS: u64 = 300;
/// Maximum doubling shift of the backoff (5 min << 8 ≈ 21 h).
const BACKOFF_MAX_SHIFT: u32 = 8;
/// How often the running agent re-checks the served version.
const CHECK_INTERVAL: Duration = Duration::from_secs(30 * 60);
/// First re-check after the agent starts (capped by the configured
/// interval): short, because the bridge may still be starting.
const FIRST_RECHECK: Duration = Duration::from_secs(60);
/// Quiet-wait poll cadence after a staged swap.
const QUIET_POLL: Duration = Duration::from_secs(2);
/// Maximum quiet-wait polls after a staged swap before the restart is
/// left to the next launchd start instead of interrupting work.
const QUIET_WAIT_TICKS: u32 = 150;

/// What one [`Updater::check`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    /// No manifest is served (an older launcher or a non-agent payload).
    NoManifest,
    /// Guest tools are off for this VM (`403` from the tools route, or
    /// `enabled=false` in the local conf): nothing is fetched or changed,
    /// and the installed agent keeps running untouched.
    Disabled {
        /// What said so: `served` or `conf`.
        reason: &'static str,
    },
    /// The manifest could not be read or parsed.
    Unavailable {
        /// What failed, for the log line.
        detail: String,
    },
    /// The served version is not newer than the running one and every
    /// covered file already matches.
    UpToDate {
        /// The served version.
        served: String,
    },
    /// A newer version is served, but a paste or transfer is in flight.
    Deferred {
        /// The served version.
        served: String,
        /// What is busy: `paste` or `transfer`.
        reason: &'static str,
    },
    /// This version failed recently; the exponential backoff has not
    /// elapsed yet.
    BackedOff {
        /// The served version.
        served: String,
        /// Seconds left before the next attempt.
        retry_after_secs: u64,
    },
    /// New files are installed; the caller must exit so launchd starts
    /// them (the agent restarts with the reconciled conf).
    Updated {
        /// The version this process runs.
        from: String,
        /// The version now installed.
        to: String,
    },
    /// The attempt failed; the old files are untouched.
    Failed {
        /// The served version.
        served: String,
        /// What failed, for the log line.
        detail: String,
    },
}

impl UpdateOutcome {
    /// One-line log form (no payload bytes, no paths beyond the versions).
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::NoManifest => String::from("no-manifest"),
            Self::Disabled { reason } => format!("disabled reason={reason}"),
            Self::Unavailable { detail } => format!("unavailable {detail}"),
            Self::UpToDate { served } => format!("up-to-date served={served}"),
            Self::Deferred { served, reason } => {
                format!("deferred served={served} reason={reason}")
            }
            Self::BackedOff {
                served,
                retry_after_secs,
            } => format!("backed-off served={served} retry_after={retry_after_secs}s"),
            Self::Updated { from, to } => format!("updated from={from} to={to}"),
            Self::Failed { served, detail } => format!("failed served={served} detail={detail}"),
        }
    }
}

/// How a manifest fetch ended before a manifest exists.
enum ManifestFetch {
    Absent,
    Disabled,
    Failed(String),
}

/// The self-updater: bridge client, state dir (guard/result files, the
/// conf and the busy markers), the installed binary path, the version this
/// process runs, and the user's home for the LaunchAgent.
#[derive(Debug, Clone)]
pub struct Updater {
    client: BridgeClient,
    state_dir: PathBuf,
    install_path: PathBuf,
    current_version: String,
    check_interval: Duration,
    /// The console user's home (`~/Library/LaunchAgents` destination);
    /// `None` in unit tests that never reconcile the plist.
    home_dir: Option<PathBuf>,
}

impl Updater {
    /// Creates an updater. `install_path` is the running binary
    /// (`std::env::current_exe()` in production, a fixture file in
    /// tests) and `current_version` the version it reports.
    #[must_use]
    pub fn new(
        client: BridgeClient,
        state_dir: impl Into<PathBuf>,
        install_path: impl Into<PathBuf>,
        current_version: impl Into<String>,
    ) -> Self {
        Self {
            client,
            state_dir: state_dir.into(),
            install_path: install_path.into(),
            current_version: current_version.into(),
            check_interval: CHECK_INTERVAL,
            home_dir: None,
        }
    }

    /// Overrides the slow re-check interval (tests shorten it).
    #[must_use]
    pub fn with_check_interval(mut self, interval: Duration) -> Self {
        self.check_interval = interval;
        self
    }

    /// Sets the home directory whose LaunchAgent plist is reconciled
    /// (production passes the console user's home).
    #[must_use]
    pub fn with_home_dir(mut self, home_dir: impl Into<PathBuf>) -> Self {
        self.home_dir = Some(home_dir.into());
        self
    }

    /// One update check: fetch the manifest, then stop when the switch is
    /// off, ignore a matching payload, defer while busy or backed off, or
    /// download, verify and swap in newer files. The outcome is also
    /// recorded in `<state>/update-last-result`.
    pub async fn check(&self) -> UpdateOutcome {
        let _ = std::fs::create_dir_all(&self.state_dir);
        let outcome = self.check_inner().await;
        self.record_result(&outcome);
        outcome
    }

    async fn check_inner(&self) -> UpdateOutcome {
        if !self.conf_enabled() {
            return UpdateOutcome::Disabled { reason: "conf" };
        }
        let manifest = match self.fetch_manifest().await {
            Ok(manifest) => manifest,
            Err(ManifestFetch::Absent) => return UpdateOutcome::NoManifest,
            Err(ManifestFetch::Disabled) => return UpdateOutcome::Disabled { reason: "served" },
            Err(ManifestFetch::Failed(detail)) => return UpdateOutcome::Unavailable { detail },
        };
        // Never downgrade: an older served version with matching files is
        // simply not for this install.
        let newer = version_is_newer(&manifest.version, &self.current_version);
        if !newer && manifest.version != self.current_version {
            return UpdateOutcome::UpToDate {
                served: manifest.version,
            };
        }
        let pending = self.pending_destinations(&manifest, newer).await;
        if pending.is_empty() {
            return UpdateOutcome::UpToDate {
                served: manifest.version,
            };
        }
        if let Some(reason) = self.busy_reason() {
            return UpdateOutcome::Deferred {
                served: manifest.version,
                reason,
            };
        }
        if let Some(retry_after_secs) = self.backoff_remaining(&manifest.version) {
            return UpdateOutcome::BackedOff {
                served: manifest.version,
                retry_after_secs,
            };
        }
        match self.install(&manifest, &pending).await {
            Ok(()) => {
                // Record the attempt even on success: if the restarted
                // binary still reports the old version, the guard backs
                // off instead of swapping in a loop.
                self.write_guard(&manifest.version, 1);
                UpdateOutcome::Updated {
                    from: self.current_version.clone(),
                    to: manifest.version,
                }
            }
            Err(InstallFailure::Busy(reason)) => UpdateOutcome::Deferred {
                served: manifest.version,
                reason,
            },
            Err(InstallFailure::Failed(detail)) => {
                self.bump_guard(&manifest.version);
                UpdateOutcome::Failed {
                    served: manifest.version,
                    detail,
                }
            }
        }
    }

    /// The long-running form used by `--agent`: re-check every
    /// `CHECK_INTERVAL`, and when a swap lands, wait for a quiet point
    /// and request graceful shutdown so launchd restarts the new
    /// binary. The first re-check comes sooner (the bridge may still be
    /// starting when the agent launches), then the slow cadence settles.
    pub async fn watch(self, shutdown: ShutdownHandle) {
        let mut delay = FIRST_RECHECK.min(self.check_interval);
        loop {
            tokio::select! {
                () = shutdown.wait() => return,
                () = tokio::time::sleep(delay) => {}
            }
            delay = self.check_interval;
            if shutdown.is_requested() {
                return;
            }
            if matches!(self.check().await, UpdateOutcome::Updated { .. }) {
                self.wait_quiet(&shutdown).await;
                if !shutdown.is_requested() && self.busy_reason().is_none() {
                    shutdown.request();
                }
                return;
            }
        }
    }

    /// Waits (bounded) until no paste/transfer is in flight.
    async fn wait_quiet(&self, shutdown: &ShutdownHandle) {
        for _ in 0..QUIET_WAIT_TICKS {
            if self.busy_reason().is_none() {
                return;
            }
            tokio::select! {
                () = shutdown.wait() => return,
                () = tokio::time::sleep(QUIET_POLL) => {}
            }
        }
    }

    /// Whether the local conf still enables the tools. A missing or
    /// unreadable conf reads as enabled (the historical install).
    fn conf_enabled(&self) -> bool {
        let Ok(text) = std::fs::read_to_string(self.state_dir.join(CONF_NAME)) else {
            return true;
        };
        parse_conf(&text).enabled.unwrap_or(true)
    }

    /// Fetches and parses the version manifest; `Absent` when the bridge
    /// serves no manifest (404), `Disabled` when guest tools are off (403).
    async fn fetch_manifest(&self) -> Result<AgentManifest, ManifestFetch> {
        let tmp = self.state_dir.join(format!(
            "{VERSION_MANIFEST_NAME}.tmp-{}",
            std::process::id()
        ));
        let path = format!("{TOOLS_PREFIX}{VERSION_MANIFEST_NAME}");
        let outcome = match self
            .client
            .download_to_file(&path, &tmp, |bytes| bytes > MAX_MANIFEST_BYTES)
            .await
        {
            Ok(outcome) => outcome,
            Err(ExchangeError::Status { status: 404, .. }) => return Err(ManifestFetch::Absent),
            Err(ExchangeError::Status { status: 403, .. }) => return Err(ManifestFetch::Disabled),
            Err(error) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(ManifestFetch::Failed(format!("manifest: {error}")));
            }
        };
        if matches!(outcome, TransferOutcome::Cancelled { .. }) {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(ManifestFetch::Failed(String::from("manifest too large")));
        }
        let text = tokio::fs::read_to_string(&tmp).await;
        let _ = tokio::fs::remove_file(&tmp).await;
        let text =
            text.map_err(|error| ManifestFetch::Failed(format!("manifest read: {error}")))?;
        AgentManifest::parse(&text)
            .ok_or_else(|| ManifestFetch::Failed(String::from("malformed version manifest")))
    }

    /// The destination of one manifest-covered file, or `None` when this
    /// install does not reconcile it (unknown name, or no home for the
    /// plist).
    fn destination(&self, name: &str) -> Option<PathBuf> {
        match name {
            AGENT_BINARY_NAME => Some(self.install_path.clone()),
            WINGEOM_BINARY_NAME | OVERLAYD_BINARY_NAME => {
                self.install_path.parent().map(|dir| dir.join(name))
            }
            PLIST_NAME => self
                .home_dir
                .as_ref()
                .map(|home| home.join("Library").join("LaunchAgents").join(PLIST_NAME)),
            CONF_NAME => Some(self.state_dir.join(CONF_NAME)),
            _ => None,
        }
    }

    /// Every destination the manifest covers that is missing or differs on
    /// disk. The agent binary itself is only considered for a strictly
    /// newer version (a same-version manifest reconciles the helpers, plist
    /// and conf, never re-downloads the agent on a bogus hash).
    async fn pending_destinations(&self, manifest: &AgentManifest, newer: bool) -> Vec<PathBuf> {
        let mut pending = Vec::new();
        // The agent binary is repaired whenever the served hash differs,
        // including at the same version: a rebuilt agent keeps its crate
        // version, so the hash is the only signal that the installed one is
        // stale. A hashless manifest only reaches the install pass (which
        // refuses to swap an unverifiable agent) when the version is newer.
        match manifest.sha256 {
            Some(expected) => {
                let matches = hash_file(&self.install_path)
                    .await
                    .is_ok_and(|actual| actual == expected);
                if !matches {
                    pending.push(self.install_path.clone());
                }
            }
            None if newer => pending.push(self.install_path.clone()),
            None => {}
        }
        for file in &manifest.files {
            let Some(destination) = self.destination(&file.name) else {
                continue;
            };
            // The LaunchAgent is rewritten on install, so its marker is the
            // installed-state proof; everything else is hashed directly.
            if file.name == PLIST_NAME && marker_matches(&destination, &file.sha256) {
                continue;
            }
            let matches = hash_file(&destination)
                .await
                .is_ok_and(|actual| actual == file.sha256);
            if !matches {
                pending.push(destination);
            }
        }
        pending
    }

    /// Downloads, verifies and swaps in every pending file. Each file is
    /// only ever published by one `rename` of a fully verified temp file
    /// beside its destination; every error path removes the temp file.
    async fn install(
        &self,
        manifest: &AgentManifest,
        pending: &[PathBuf],
    ) -> Result<(), InstallFailure> {
        for destination in pending {
            let (name, size, sha256) = if destination == &self.install_path {
                (
                    AGENT_BINARY_NAME,
                    manifest.size,
                    manifest.sha256.ok_or_else(|| {
                        InstallFailure::Failed(String::from("agent hash missing from the manifest"))
                    })?,
                )
            } else {
                let file = manifest
                    .files
                    .iter()
                    .find(|file| self.destination(&file.name).as_ref() == Some(destination))
                    .ok_or_else(|| {
                        InstallFailure::Failed(format!(
                            "no manifest entry for {}",
                            destination.display()
                        ))
                    })?;
                (file.name.as_str(), file.size, file.sha256)
            };
            self.install_one(name, destination, size, sha256).await?;
            if name == PLIST_NAME {
                write_marker(destination, &sha256);
            }
        }
        // A paste may have started while the downloads ran: the files are
        // already verified and in place, so only the caller's restart is
        // deferred (the guard keeps the next pass from redoing this).
        if let Some(reason) = self.busy_reason() {
            return Err(InstallFailure::Busy(reason));
        }
        Ok(())
    }

    /// One verified file: download `/tools/<name>` into a temp sibling,
    /// enforce the manifest size and hash, set the mode, flush, rename.
    async fn install_one(
        &self,
        name: &str,
        destination: &Path,
        size: u64,
        sha256: [u8; 32],
    ) -> Result<(), InstallFailure> {
        let tmp = temp_beside(destination);
        let path = format!("{TOOLS_PREFIX}{name}");
        let outcome = match self
            .client
            .download_to_file(&path, &tmp, |bytes| bytes > size)
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                // A failed or timed-out download may have left a partial
                // temp file: remove it so only the verified rename can
                // ever publish bytes.
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(InstallFailure::Failed(format!("download {name}: {error}")));
            }
        };
        let bytes = match outcome {
            TransferOutcome::Completed { bytes } => bytes,
            TransferOutcome::Cancelled { bytes } => {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(InstallFailure::Failed(format!(
                    "download {name} exceeded {size} bytes (at {bytes})"
                )));
            }
        };
        if bytes != size {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(InstallFailure::Failed(format!(
                "size mismatch for {name}: expected {size} bytes, got {bytes}"
            )));
        }
        let actual = match hash_file(&tmp).await {
            Ok(actual) => actual,
            Err(error) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(InstallFailure::Failed(format!("hash read: {error}")));
            }
        };
        if actual != sha256 {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(InstallFailure::Failed(format!(
                "sha256 mismatch for {name}"
            )));
        }
        if let Some(parent) = destination.parent()
            && let Err(error) = tokio::fs::create_dir_all(parent).await
        {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(InstallFailure::Failed(format!("mkdir: {error}")));
        }
        // The served LaunchAgent keeps the host-side placeholder (the guest
        // home is unknown there); rewrite it to the verified install path
        // before launchd ever reads the file.
        if name == PLIST_NAME
            && let Some(home) = &self.home_dir
        {
            let text = match tokio::fs::read_to_string(&tmp).await {
                Ok(text) => text,
                Err(error) => {
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return Err(InstallFailure::Failed(format!("plist read: {error}")));
                }
            };
            let Some(rewritten) = rewrite_plist_binary(&text, home) else {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(InstallFailure::Failed(String::from(
                    "the served plist has no usable /usr/local/bin/guest-agent placeholder",
                )));
            };
            if let Err(error) = tokio::fs::write(&tmp, rewritten).await {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(InstallFailure::Failed(format!("plist write: {error}")));
            }
        }
        if let Err(error) = set_mode(&tmp, mode_for(name)).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(InstallFailure::Failed(format!("chmod: {error}")));
        }
        // Flush the bytes before the rename publishes them under the
        // installed name.
        if let Ok(file) = tokio::fs::OpenOptions::new().write(true).open(&tmp).await {
            let _ = file.sync_all().await;
        }
        match tokio::fs::rename(&tmp, destination).await {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                Err(InstallFailure::Failed(format!("rename: {error}")))
            }
        }
    }

    /// Why a swap must wait: a staged paste is in flight
    /// (`paste-snap` dir) or a transfer is running (the overlay
    /// snapshot's non-null `transfer`).
    fn busy_reason(&self) -> Option<&'static str> {
        if self.state_dir.join("paste-snap").exists() {
            return Some("paste");
        }
        let state = std::fs::read_to_string(self.state_dir.join("overlay-state.json")).ok()?;
        let value: serde_json::Value = serde_json::from_str(&state).ok()?;
        match value.get("transfer") {
            Some(serde_json::Value::Null) | None => None,
            Some(_) => Some("transfer"),
        }
    }

    fn guard_path(&self) -> PathBuf {
        self.state_dir.join("update-guard")
    }

    fn read_guard(&self) -> Option<UpdateGuard> {
        UpdateGuard::parse(&std::fs::read_to_string(self.guard_path()).ok()?)
    }

    fn write_guard(&self, version: &str, attempts: u32) {
        let guard = UpdateGuard {
            version: version.to_owned(),
            attempts,
            last_epoch: epoch_secs(),
        };
        let tmp = self
            .guard_path()
            .with_extension(format!("tmp-{}", std::process::id()));
        if std::fs::write(&tmp, guard.render()).is_ok()
            && std::fs::rename(&tmp, self.guard_path()).is_err()
        {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    fn bump_guard(&self, version: &str) {
        let attempts = self
            .read_guard()
            .filter(|guard| guard.version == version)
            .map_or(1, |guard| guard.attempts.saturating_add(1));
        self.write_guard(version, attempts);
    }

    /// Seconds left on the backoff for `version`, if it is still the
    /// last attempted version and its delay has not elapsed.
    fn backoff_remaining(&self, version: &str) -> Option<u64> {
        let guard = self.read_guard()?;
        if guard.version != version {
            return None;
        }
        let until = guard
            .last_epoch
            .saturating_add(backoff_secs(guard.attempts));
        let now = epoch_secs();
        (now < until).then(|| until - now)
    }

    /// Records the last outcome for the panel/log; best effort.
    fn record_result(&self, outcome: &UpdateOutcome) {
        let path = self.state_dir.join("update-last-result");
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        if std::fs::write(&tmp, outcome.summary()).is_ok() && std::fs::rename(&tmp, &path).is_err()
        {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// Rewrites the static LaunchAgent's `/usr/local/bin/guest-agent`
/// placeholder to the user's real install path, XML-escaping it. `None`
/// when the placeholder is missing (nothing was rewritten) - a plist
/// pointing at a nonexistent binary must never be installed.
#[must_use]
pub fn rewrite_plist_binary(plist: &str, home: &Path) -> Option<String> {
    const PLACEHOLDER: &str = "/usr/local/bin/guest-agent";
    if plist.matches(PLACEHOLDER).count() != 1 {
        return None;
    }
    // POSIX spelling on every host: the plist is only ever read on macOS,
    // and a Windows test path must render the same shape.
    let binary = format!(
        "{}/.local/share/reims/{AGENT_BINARY_NAME}",
        home.to_string_lossy().replace('\\', "/")
    );
    let escaped = binary
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let rewritten = plist.replace(PLACEHOLDER, &escaped);
    (!rewritten.contains(PLACEHOLDER)).then_some(rewritten)
}

/// Path of the marker recording the served hash the LaunchAgent was
/// installed from: the installed plist is rewritten (the guest home is
/// unknown on the host), so its bytes can never equal the served hash - the
/// marker is what makes a repeat pass idempotent without weakening the
/// verified download.
#[must_use]
pub fn served_marker(destination: &Path) -> PathBuf {
    destination.with_extension("served-sha256")
}

/// Whether `destination` exists and its marker records exactly `served`.
#[must_use]
pub fn marker_matches(destination: &Path, served: &[u8; 32]) -> bool {
    destination.exists()
        && std::fs::read_to_string(served_marker(destination))
            .is_ok_and(|text| text.trim() == sha256_hex(served))
}

/// Records the served hash of one transformed install; best effort.
pub fn write_marker(destination: &Path, served: &[u8; 32]) {
    let _ = std::fs::write(
        served_marker(destination),
        format!("{}\n", sha256_hex(served)),
    );
}

/// The mode a reconciled tool file is installed with: executables 0755,
/// the LaunchAgent 0644 (launchd requires it) and the conf 0600 (it holds
/// the bearer token).
fn mode_for(name: &str) -> u32 {
    match name {
        AGENT_BINARY_NAME | WINGEOM_BINARY_NAME | OVERLAYD_BINARY_NAME => 0o755,
        PLIST_NAME => 0o644,
        _ => 0o600,
    }
}

async fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).await
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// The temp path beside `destination` (`<name>.update-<pid>`), so the final
/// rename stays on one filesystem and is atomic.
fn temp_beside(destination: &Path) -> PathBuf {
    let mut os = destination.as_os_str().to_owned();
    os.push(format!(".update-{}", std::process::id()));
    PathBuf::from(os)
}

/// The conf as the agent reads it: flat `key=value` lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuestToolsConf {
    /// Bridge host (`10.0.2.2` in NAT, `10.222.0.2` in bridge/off).
    pub host: Option<String>,
    /// Bridge port.
    pub port: Option<u16>,
    /// Bridge bearer token.
    pub token: Option<String>,
    /// The VM's guest-tools switch.
    pub enabled: Option<bool>,
    /// Clipboard text cap.
    pub clipboard_max_bytes: Option<u64>,
    /// Lowest console uid the root daemon treats as a user (root conf
    /// only; the user copy ignores it).
    pub min_uid: Option<u32>,
    /// Whether the root package helper polls `/apps/root/poll` (root
    /// conf only).
    pub pkg_helper: Option<bool>,
    /// Optional explicit share-root override (root conf only).
    pub share_root: Option<String>,
}

impl GuestToolsConf {
    /// Parses the flat conf; unknown keys are ignored and a malformed
    /// value reads as absent (the caller falls back to its default).
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut conf = Self::default();
        for line in text.lines() {
            let line = line.trim_end_matches('\r');
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "host" if !value.is_empty() => conf.host = Some(value.to_owned()),
                "port" => {
                    if let Ok(port) = value.parse() {
                        conf.port = Some(port);
                    }
                }
                "token" if !value.is_empty() => conf.token = Some(value.to_owned()),
                "enabled" => {
                    conf.enabled = match value {
                        "true" | "1" | "yes" => Some(true),
                        "false" | "0" | "no" => Some(false),
                        _ => None,
                    };
                }
                "clipboard_max_bytes" => conf.clipboard_max_bytes = value.parse().ok(),
                "min_uid" => conf.min_uid = value.parse().ok(),
                "pkg_helper" => {
                    conf.pkg_helper = match value {
                        "true" | "1" | "yes" => Some(true),
                        "false" | "0" | "no" => Some(false),
                        _ => None,
                    };
                }
                "share_root" if !value.is_empty() => conf.share_root = Some(value.to_owned()),
                _ => {}
            }
        }
        conf
    }
}

/// The public conf parser behind [`GuestToolsConf::parse`].
#[must_use]
pub fn parse_conf(text: &str) -> GuestToolsConf {
    GuestToolsConf::parse(text)
}

/// Internal failure split: a busy point is not the version's fault, so
/// it never enters the backoff guard.
enum InstallFailure {
    Busy(&'static str),
    Failed(String),
}

/// The loop guard persisted in `<state>/update-guard`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UpdateGuard {
    version: String,
    attempts: u32,
    last_epoch: u64,
}

impl UpdateGuard {
    fn parse(text: &str) -> Option<Self> {
        let mut version = None;
        let mut attempts = None;
        let mut last_epoch = None;
        for line in text.lines() {
            let Some((key, value)) = line.trim_end_matches('\r').split_once('=') else {
                continue;
            };
            match key.trim() {
                "version" => {
                    let value = value.trim();
                    parse_version(value)?;
                    version = Some(value.to_owned());
                }
                "attempts" => attempts = Some(value.trim().parse().ok()?),
                "last" => last_epoch = Some(value.trim().parse().ok()?),
                _ => {}
            }
        }
        Some(Self {
            version: version?,
            attempts: attempts?,
            last_epoch: last_epoch?,
        })
    }

    fn render(&self) -> String {
        format!(
            "version={}\nattempts={}\nlast={}\n",
            self.version, self.attempts, self.last_epoch
        )
    }
}

/// The bounded, doubling retry delay for `attempts` attempts at one
/// version: 5 min, 10 min, 20 min, … capped at the maximum shift.
fn backoff_secs(attempts: u32) -> u64 {
    let shift = attempts.saturating_sub(1).min(BACKOFF_MAX_SHIFT);
    BACKOFF_BASE_SECS.saturating_mul(1_u64 << shift)
}

fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// Parses a dotted numeric version (`0.6.4`, `1.0`) into components.
fn parse_version(text: &str) -> Option<Vec<u64>> {
    let mut parts = Vec::new();
    for part in text.trim().split('.') {
        if parts.len() >= 4 || part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        parts.push(part.parse().ok()?);
    }
    (!parts.is_empty()).then_some(parts)
}

/// True when `served` is strictly newer than `current`, comparing dotted
/// numeric components with missing ones as zero (`0.6` == `0.6.0`).
/// Unparsable sides read as not newer, so a malformed manifest can never
/// trigger an update or a downgrade.
#[must_use]
pub fn version_is_newer(served: &str, current: &str) -> bool {
    let (Some(served), Some(current)) = (parse_version(served), parse_version(current)) else {
        return false;
    };
    let len = served.len().max(current.len());
    for index in 0..len {
        let left = served.get(index).copied().unwrap_or(0);
        let right = current.get(index).copied().unwrap_or(0);
        match left.cmp(&right) {
            std::cmp::Ordering::Greater => return true,
            std::cmp::Ordering::Less => return false,
            std::cmp::Ordering::Equal => {}
        }
    }
    false
}

fn parse_sha256(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0_u8; 32];
    for (index, chunk) in text.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        out[index] = (hex_value(chunk[0])? << 4) | hex_value(chunk[1])?;
    }
    Some(out)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// The lowercase hex SHA-256 of `bytes` (the manifest hash spelling).
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(64);
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// Hashes one file in chunks (the binary may be tens of MiB; it is
/// never held whole beside the already-downloaded copy).
async fn hash_file(path: &Path) -> std::io::Result<[u8; 32]> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let digest = hasher.finalize();
    let mut out = [0_u8; 32];
    out.copy_from_slice(&digest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_numerically_and_never_downgrade() {
        assert!(version_is_newer("0.6.4", "0.6.3"));
        assert!(version_is_newer("0.10.0", "0.9.9"));
        assert!(version_is_newer("1.0", "0.9.9"));
        assert!(version_is_newer("0.6.3.1", "0.6.3"));
        assert!(!version_is_newer("0.6.3", "0.6.3"));
        assert!(!version_is_newer("0.6", "0.6.0"));
        assert!(!version_is_newer("0.6.2", "0.6.3"));
        assert!(!version_is_newer("garbage", "0.6.3"));
        assert!(!version_is_newer("0.6.4", "garbage"));
        assert!(!version_is_newer("", ""));
    }

    #[test]
    fn manifest_requires_version_and_bounded_size() {
        let text = "version=0.6.4\nsize=1024\nsha256=\
                    e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n";
        let manifest = AgentManifest::parse(text).expect("valid manifest");
        assert_eq!(manifest.version, "0.6.4");
        assert_eq!(manifest.size, 1024);
        assert_eq!(
            manifest.sha256,
            Some(
                parse_sha256("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
                    .expect("hash")
            )
        );
        // Unknown keys are additive and CRLF is tolerated.
        assert!(
            AgentManifest::parse("version=0.6.4\r\nsize=1\r\nextra=x\r\n")
                .expect("additive")
                .sha256
                .is_none()
        );
        for bad in [
            "",
            "version=0.6.4\n",
            "size=1024\n",
            "version=bad\nsize=1024\n",
            "version=0.6.4\nsize=0\n",
            "version=0.6.4\nsize=abc\n",
            "version=0.6.4\nsize=1024\nsha256=zz\n",
        ] {
            assert!(AgentManifest::parse(bad).is_none(), "{bad:?}");
        }
        let oversized = format!("version=0.6.4\nsize={}\n", MAX_AGENT_BYTES + 1);
        assert!(AgentManifest::parse(&oversized).is_none());
        let at_cap = format!("version=0.6.4\nsize={MAX_AGENT_BYTES}\n");
        assert!(AgentManifest::parse(&at_cap).is_some());
    }

    /// The manifest covers the helpers, plist and conf beside the agent,
    /// and only flat safe names are accepted on a `file=` line.
    #[test]
    fn manifest_parses_the_covered_files_and_rejects_unsafe_names() {
        let hash = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let text = format!(
            "version=0.6.4\nsize=10\nsha256={hash}\n\
             file=wingeom size=5 sha256={hash}\n\
             file=guest-tools.conf size=7 sha256={hash}\n"
        );
        let manifest = AgentManifest::parse(&text).expect("manifest");
        assert_eq!(manifest.files.len(), 2);
        assert_eq!(manifest.files[0].name, "wingeom");
        assert_eq!(manifest.files[0].size, 5);
        assert_eq!(manifest.files[1].name, "guest-tools.conf");
        for name in ["../share/guest-agent", "a/b", ".hidden", "", "a b"] {
            assert!(!is_tool_file_name(name), "{name:?}");
            let bad = format!("version=0.6.4\nsize=10\nfile={name} size=1 sha256={hash}\n");
            assert!(AgentManifest::parse(&bad).is_none(), "{name:?}");
        }
        // A file line without a hash is refused: nothing unverifiable is
        // ever installed.
        let no_hash = "version=0.6.4\nsize=10\nfile=wingeom size=5\n";
        assert!(AgentManifest::parse(no_hash).is_none());
    }

    /// The static LaunchAgent is installed only after its one placeholder
    /// is rewritten to the real path, XML-escaped.
    #[test]
    fn plist_rewrite_needs_exactly_one_placeholder() {
        let home = Path::new("/Users/me");
        let template = "<string>/usr/local/bin/guest-agent</string>";
        assert_eq!(
            rewrite_plist_binary(template, home).expect("rewrite"),
            "<string>/Users/me/.local/share/reims/guest-agent</string>"
        );
        assert_eq!(rewrite_plist_binary("<plist/>", home), None);
        assert_eq!(
            rewrite_plist_binary(&format!("{template}{template}"), home),
            None
        );
        let odd = rewrite_plist_binary(template, Path::new("/Users/a&b")).expect("odd");
        assert!(odd.contains("a&amp;b"), "{odd}");
    }

    #[test]
    fn sha256_hex_matches_the_known_empty_digest() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(sha256_hex(b"abc").len(), 64);
    }

    #[test]
    fn backoff_doubles_then_caps() {
        assert_eq!(backoff_secs(0), BACKOFF_BASE_SECS);
        assert_eq!(backoff_secs(1), BACKOFF_BASE_SECS);
        assert_eq!(backoff_secs(2), BACKOFF_BASE_SECS * 2);
        assert_eq!(backoff_secs(3), BACKOFF_BASE_SECS * 4);
        let capped = BACKOFF_BASE_SECS * (1 << BACKOFF_MAX_SHIFT);
        assert_eq!(backoff_secs(9), capped);
        assert_eq!(backoff_secs(u32::MAX), capped);
    }

    #[test]
    fn guard_round_trips_and_rejects_garbage() {
        let guard = UpdateGuard {
            version: String::from("0.6.4"),
            attempts: 3,
            last_epoch: 1234,
        };
        assert_eq!(UpdateGuard::parse(&guard.render()), Some(guard));
        for bad in [
            "",
            "version=0.6.4\n",
            "version=x\nattempts=1\nlast=1\n",
            "version=0.6.4\nattempts=x\nlast=1\n",
            "version=0.6.4\nattempts=1\nlast=x\n",
        ] {
            assert_eq!(UpdateGuard::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn busy_reason_reads_paste_and_transfer_markers() {
        let dir = tempfile::tempdir().expect("temp dir");
        let state = dir.path().join("state");
        std::fs::create_dir_all(&state).expect("state");
        let updater = Updater::new(
            BridgeClient::new("127.0.0.1:9", "secret"),
            &state,
            dir.path().join("guest-agent"),
            "0.6.3",
        );
        assert_eq!(updater.busy_reason(), None, "no markers, no state file");

        std::fs::write(state.join("overlay-state.json"), r#"{"transfer":null}"#)
            .expect("idle state");
        assert_eq!(updater.busy_reason(), None);
        std::fs::write(
            state.join("overlay-state.json"),
            r#"{"transfer":{"kind":"files"}}"#,
        )
        .expect("busy state");
        assert_eq!(updater.busy_reason(), Some("transfer"));

        std::fs::create_dir_all(state.join("paste-snap")).expect("paste snap");
        assert_eq!(
            updater.busy_reason(),
            Some("paste"),
            "a paste outranks a transfer"
        );
        std::fs::remove_dir_all(state.join("paste-snap")).expect("remove");
        std::fs::write(state.join("overlay-state.json"), "not json").expect("garbage");
        assert_eq!(updater.busy_reason(), None, "unreadable state is not busy");
    }

    #[test]
    fn conf_parses_the_served_keys_and_ignores_garbage() {
        let conf = GuestToolsConf::parse(
            "host=10.0.2.2\r\nport=8080\ntoken=abc\nenabled=false\n\
             clipboard_max_bytes=1048576\nfuture=1\nport=nope\n",
        );
        assert_eq!(conf.host.as_deref(), Some("10.0.2.2"));
        assert_eq!(conf.port, Some(8080), "the last valid port wins");
        assert_eq!(conf.token.as_deref(), Some("abc"));
        assert_eq!(conf.enabled, Some(false));
        assert_eq!(conf.clipboard_max_bytes, Some(1_048_576));
        assert_eq!(GuestToolsConf::parse(""), GuestToolsConf::default());
    }

    /// The mode table is the security boundary: only the plist is
    /// world-readable and only the conf is owner-only.
    #[test]
    fn tool_modes_are_least_privilege() {
        assert_eq!(mode_for(AGENT_BINARY_NAME), 0o755);
        assert_eq!(mode_for(WINGEOM_BINARY_NAME), 0o755);
        assert_eq!(mode_for(OVERLAYD_BINARY_NAME), 0o755);
        assert_eq!(mode_for(PLIST_NAME), 0o644);
        assert_eq!(mode_for(CONF_NAME), 0o600);
    }

    /// Manifest file names never escape the destination directory: the
    /// destination join is only ever a flat file under a known root.
    #[test]
    fn manifest_names_stay_flat() {
        for name in ["wingeom", "overlayd", PLIST_NAME, CONF_NAME] {
            assert!(is_tool_file_name(name), "{name}");
            assert!(!name.contains(['/', '\\']), "{name}");
        }
    }
}
