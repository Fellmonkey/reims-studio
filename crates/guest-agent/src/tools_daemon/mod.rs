//! Root guest-tools daemon (`guest-agent --tools-daemon`).
//!
//! Installed once by the REIMSPROV recovery payload as a root LaunchDaemon
//! (`studio.reims.guest-tools`, `RunAtLoad` + `KeepAlive`) with a
//! root-only conf under `/Library/Application Support/Reims/guest-tools/`.
//! At every boot and login it:
//!
//! 1. resolves the console user from `/dev/console` (`stat -f %u`, then
//!    the account name and home from Open Directory) and ignores anything
//!    below the configured minimum uid (loginwindow, root, `_` services);
//! 2. waits for the launcher's bridge and fetches the tools manifest from
//!    the bearer-gated `/tools` route only - never from the share the
//!    guest can write;
//! 3. verifies every file's size and SHA-256 before it is even renamed
//!    into place, then installs/updates `~/.local/share/reims/{guest-agent,
//!    wingeom,overlayd}`, the user conf and the static LaunchAgent with the
//!    console user's ownership;
//! 4. bootstraps the user agent exactly once per installed generation with
//!    `launchctl asuser <uid> launchctl bootstrap gui/<uid> <plist>`.
//!
//! It is idempotent (matching hashes are skipped), backs off exponentially
//! on failure, honors `enabled=false` by idling (it never unloads or
//! deletes the user agent), and updates its own binary from the same
//! verified manifest before exiting so launchd restarts the new one.

mod conf;
mod host;
#[cfg(test)]
mod tests;
mod transport;

pub use conf::DaemonConf;
pub use host::{DaemonHost, SystemHost};
pub use transport::{BridgeTransport, Fetched, ToolsTransport};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::json;

use crate::apps::cache::RecentResultCache;
use crate::apps::platform::Platform;
use crate::apps::protocol::{
    ErrorCode, GuestError, JobOutcome, encode_result_envelope, parse_job_envelope,
};
use crate::apps::root::{
    RootPkgConfig, handle_root_job_body, load_cache, save_cache, share_root_override,
};
use crate::update::{
    AGENT_BINARY_NAME, CONF_NAME, DAEMON_CONF_NAME, ManifestFile, OVERLAYD_BINARY_NAME, PLIST_NAME,
    WINGEOM_BINARY_NAME, marker_matches, sha256_hex, write_marker,
};

/// Label of the root LaunchDaemon (the daemon itself).
pub const DAEMON_LABEL: &str = "studio.reims.guest-tools";
/// Label of the per-user LaunchAgent the daemon installs.
pub const USER_LABEL: &str = "studio.reims.clip-agent";
/// Lowest console uid treated as a real user (below: root and system
/// accounts the daemon must not install into).
pub const DEFAULT_MIN_UID: u32 = 500;
/// Root-owned directory holding the daemon binary and its conf.
pub const ROOT_TOOLS_DIR: &str = "/Library/Application Support/Reims/guest-tools";
/// Root-only conf name.
pub const ROOT_CONF_NAME: &str = "guest-tools.conf";
/// Root LaunchDaemon plist.
pub const ROOT_PLIST_PATH: &str = "/Library/LaunchDaemons/studio.reims.guest-tools.plist";
/// File under the root tools directory holding persisted package results.
pub const ROOT_RESULT_CACHE_NAME: &str = "pkg-results.json";

/// Filesystem locations the daemon works with: overridable so the whole
/// reconcile pass runs against a fixture on any host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonPaths {
    /// The root-only conf.
    pub conf: PathBuf,
    /// Root tools directory (holds the daemon's own binary).
    pub install_root: PathBuf,
    /// Lowest console uid treated as a user.
    pub min_uid: u32,
}

impl DaemonPaths {
    /// The production layout under `/Library`.
    #[must_use]
    pub fn production() -> Self {
        Self {
            conf: PathBuf::from(ROOT_TOOLS_DIR).join(ROOT_CONF_NAME),
            install_root: PathBuf::from(ROOT_TOOLS_DIR),
            min_uid: DEFAULT_MIN_UID,
        }
    }
}

/// Timing knobs of the daemon loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonTiming {
    /// Idle/poll delay after a successful pass.
    pub poll: Duration,
    /// First backoff delay after a failure; doubles per consecutive one.
    pub retry_base: Duration,
    /// Backoff cap.
    pub retry_max: Duration,
    /// Bridge-wait attempts inside one pass.
    pub wait_attempts: u32,
    /// Delay between bridge-wait attempts.
    pub wait_delay: Duration,
}

impl Default for DaemonTiming {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(30),
            retry_base: Duration::from_secs(5),
            retry_max: Duration::from_secs(300),
            wait_attempts: 30,
            wait_delay: Duration::from_secs(2),
        }
    }
}

/// Configuration of one daemon instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonConfig {
    /// Paths the daemon reads and writes.
    pub paths: DaemonPaths,
    /// Loop timing.
    pub timing: DaemonTiming,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            paths: DaemonPaths::production(),
            timing: DaemonTiming::default(),
        }
    }
}

/// What one reconcile pass did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonOutcome {
    /// Nothing to do this pass, with the reason for the log.
    Idle {
        /// `off`, `no-console-user` or `no-manifest`.
        reason: &'static str,
    },
    /// The user agent is installed and was (re)bootstrapped.
    Bootstrapped {
        /// Console uid the agent runs as.
        uid: u32,
    },
    /// The user agent is installed and already loaded.
    UpToDate {
        /// Console uid the agent runs as.
        uid: u32,
    },
    /// The daemon replaced its own binary; launchd restarts it.
    SelfUpdated,
    /// The daemon reconciled its root-only conf (host, port, token,
    /// legacy ports or a stale `enabled=false`); launchd restarts it with a
    /// fresh `BridgeTransport`.
    ConfUpdated,
    /// The pass failed; the backoff applies.
    Failed {
        /// What failed, for the log.
        detail: String,
    },
}

impl DaemonOutcome {
    /// Delay before the next pass: the poll interval on success and the
    /// exponential backoff (bounded by the timing cap) on failure.
    #[must_use]
    pub fn delay(&self, timing: &DaemonTiming, failures: u32) -> Duration {
        if matches!(self, Self::Failed { .. }) {
            let shift = failures.saturating_sub(1).min(16);
            timing
                .retry_base
                .saturating_mul(1_u32 << shift)
                .min(timing.retry_max)
        } else {
            timing.poll
        }
    }
}

/// The console user the tools are installed for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleUser {
    /// Numeric uid (`stat -f %u /dev/console`).
    pub uid: u32,
    /// Primary gid.
    pub gid: u32,
    /// Account name.
    pub name: String,
    /// Home directory (`/Users/<name>`).
    pub home: PathBuf,
}

/// The daemon: a command host, a tools transport and the reconcile state.
pub struct ToolsDaemon<H: DaemonHost, T: ToolsTransport> {
    host: H,
    transport: T,
    config: DaemonConfig,
    /// Consecutive failed passes (drives the backoff).
    failures: u32,
    /// The `(uid, generation)` last bootstrapped, so an unchanged install is
    /// not bootstrapped again on every pass.
    bootstrapped: Option<(u32, String)>,
    /// Platform seam used by the root package helper.
    pkg_platform: Arc<dyn Platform>,
    /// Recent package results kept for idempotent redelivery.
    root_cache: RecentResultCache,
}

impl<H: DaemonHost, T: ToolsTransport> ToolsDaemon<H, T> {
    /// Creates a daemon over an injected host and transport.
    pub fn new(host: H, transport: T, config: DaemonConfig) -> Self {
        let cache_path = config.paths.install_root.join(ROOT_RESULT_CACHE_NAME);
        Self {
            host,
            transport,
            config,
            failures: 0,
            bootstrapped: None,
            pkg_platform: crate::apps::platform::system_platform(),
            root_cache: load_cache(&cache_path),
        }
    }

    /// Overrides the platform seam of the root package helper (tests).
    #[must_use]
    pub fn with_pkg_platform(mut self, platform: Arc<dyn Platform>) -> Self {
        self.pkg_platform = platform;
        self
    }

    /// The configured paths and timing, for the binary's startup log.
    #[must_use]
    pub fn config(&self) -> &DaemonConfig {
        &self.config
    }

    /// One reconcile pass. Every failure is captured in the outcome; the
    /// next pass backs off.
    pub fn run_once(&mut self) -> DaemonOutcome {
        match self.reconcile() {
            Ok(outcome) => {
                self.failures = 0;
                outcome
            }
            Err(detail) => {
                self.failures = self.failures.saturating_add(1);
                DaemonOutcome::Failed { detail }
            }
        }
    }

    /// The daemon loop: pass, sleep, repeat; a self-update or a conf
    /// reconciliation ends it so launchd's `KeepAlive` starts a fresh binary
    /// with a fresh `BridgeTransport`.
    pub fn run(&mut self) {
        loop {
            let outcome = self.run_once();
            if matches!(
                outcome,
                DaemonOutcome::SelfUpdated | DaemonOutcome::ConfUpdated
            ) {
                return;
            }
            let delay = outcome.delay(&self.config.timing, self.failures);
            if self.pkg_helper_enabled() {
                let deadline = Instant::now() + delay;
                self.poll_root_until(deadline);
            } else {
                self.host.sleep(delay);
            }
        }
    }

    fn pkg_helper_enabled(&self) -> bool {
        DaemonConf::load(&self.config.paths.conf)
            .ok()
            .flatten()
            .is_some_and(|conf| conf.pkg_helper.unwrap_or(false))
    }

    fn poll_root_until(&mut self, deadline: Instant) {
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining < Duration::from_secs(1) {
                self.host.sleep(remaining);
                return;
            }
            let wait = remaining.as_secs().clamp(1, 25);
            match self.transport.poll_root_job(wait) {
                Ok(Some(body)) => {
                    let conf = DaemonConf::load(&self.config.paths.conf)
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    self.handle_root_pkg_job(&body, &conf);
                }
                Ok(None) => {}
                Err(_) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if !remaining.is_zero() {
                        self.host.sleep(remaining);
                    }
                    return;
                }
            }
        }
    }

    fn handle_root_pkg_job(&mut self, body: &[u8], conf: &DaemonConf) {
        let min_uid = conf.min_uid.unwrap_or(self.config.paths.min_uid);
        let share_root = match conf.share_root.as_deref().and_then(share_root_override) {
            Some(root) => Some(root),
            None => match self.console_user(min_uid) {
                Ok(Some(user)) => Some(user.home.join("ReimsShare")),
                _ => None,
            },
        };
        let cache_path = self.config.paths.install_root.join(ROOT_RESULT_CACHE_NAME);
        let now_ms = now_unix_ms();
        let Some(share_root) = share_root else {
            if let Ok(inbound) = parse_job_envelope(body) {
                let encoded = if let Some(cached) = self.root_cache.get(&inbound.id, now_ms) {
                    cached
                } else {
                    let outcome = JobOutcome::Failure(
                        GuestError::new(ErrorCode::Failed, "the user share root is unavailable")
                            .with_detail(json!({"stage": "share_root"})),
                    );
                    let encoded = encode_result_envelope(&inbound.id, "install_pkg", &outcome);
                    self.root_cache.insert(inbound.id, encoded.clone(), now_ms);
                    save_cache(&self.root_cache, &cache_path);
                    encoded
                };
                let _ = self.transport.post_root_result(encoded.as_bytes());
            }
            return;
        };
        let mut config = RootPkgConfig::macos(share_root, Arc::clone(&self.pkg_platform));
        config.cache_path = Some(cache_path);
        if let Some(result_body) = handle_root_job_body(body, &config, &mut self.root_cache, now_ms)
            && self
                .transport
                .post_root_result(result_body.as_bytes())
                .is_err()
        {
            self.host.sleep(Duration::from_secs(2));
        }
    }

    fn reconcile(&mut self) -> Result<DaemonOutcome, String> {
        let mut conf = DaemonConf::load(&self.config.paths.conf)?.unwrap_or_default();
        // A local `enabled=false` (baked into an older REIMSPROV image) is
        // honored while the bridge is off or unreachable, but never blocks
        // activation once the launcher actively serves tools: the root conf
        // is reconciled from the verified host payload first.
        if conf.enabled == Some(false) {
            match self.transport.manifest() {
                Ok(Fetched::Manifest(manifest)) => {
                    if self.reconcile_root_conf(&manifest)? {
                        return Ok(DaemonOutcome::ConfUpdated);
                    }
                    return Ok(DaemonOutcome::Idle { reason: "off" });
                }
                _ => return Ok(DaemonOutcome::Idle { reason: "off" }),
            }
        }
        let manifest = match self.wait_for_manifest()? {
            Some(manifest) => manifest,
            None => {
                return Ok(DaemonOutcome::Idle {
                    reason: "no-manifest",
                });
            }
        };
        if self.reconcile_root_conf(&manifest)? {
            return Ok(DaemonOutcome::ConfUpdated);
        }
        conf = DaemonConf::load(&self.config.paths.conf)?.unwrap_or(conf);
        if !conf.enabled.unwrap_or(true) {
            return Ok(DaemonOutcome::Idle { reason: "off" });
        }
        let min_uid = conf.min_uid.unwrap_or(self.config.paths.min_uid);
        let Some(user) = self.console_user(min_uid)? else {
            return Ok(DaemonOutcome::Idle {
                reason: "no-console-user",
            });
        };
        if conf.token.is_none() || conf.host.is_none() || conf.port.is_none() {
            return Err(String::from("guest-tools.conf needs host, port and token"));
        }
        let changed = self.install_for(&user, &manifest)?;
        let bootstrapped = self.bootstrap(&user, changed)?;
        let self_updated = self.self_update(&manifest)?;
        if self_updated {
            return Ok(DaemonOutcome::SelfUpdated);
        }
        Ok(if bootstrapped || changed {
            DaemonOutcome::Bootstrapped { uid: user.uid }
        } else {
            DaemonOutcome::UpToDate { uid: user.uid }
        })
    }

    /// Reconciles the root-only daemon conf from the manifest-covered
    /// `guest-tools-daemon.conf` served by the host. Every byte is verified
    /// against the manifest's size and SHA-256 before the private (0600,
    /// root:wheel) temp file is renamed over the root conf. Returns `true`
    /// when the conf changed; the caller then exits so launchd restarts it
    /// with the new host, port, token or legacy ports.
    fn reconcile_root_conf(
        &mut self,
        manifest: &crate::update::AgentManifest,
    ) -> Result<bool, String> {
        let Some(file) = manifest
            .files
            .iter()
            .find(|file| file.name == DAEMON_CONF_NAME)
        else {
            return Ok(false);
        };
        let current = DaemonConf::load(&self.config.paths.conf)?;
        let tmp = temp_beside(&self.config.paths.conf);
        // Create the temp file private before the download writes to it: the
        // conf carries the bearer token and must never be world-readable.
        std::fs::write(&tmp, b"").map_err(|error| format!("daemon conf tmp: {error}"))?;
        self.host
            .set_mode(&tmp, 0o600)
            .map_err(|error| format!("daemon conf chmod: {error}"))?;
        self.host
            .chown(&tmp, 0, 0)
            .map_err(|error| format!("daemon conf chown: {error}"))?;
        if let Err(error) = self
            .transport
            .download(DAEMON_CONF_NAME, &tmp, file.size, file.sha256)
        {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("daemon conf download: {error}"));
        }
        if !file_hashes(&tmp, file.sha256) {
            let _ = std::fs::remove_file(&tmp);
            return Err(String::from("daemon conf sha256 mismatch"));
        }
        let served_text =
            std::fs::read_to_string(&tmp).map_err(|error| format!("daemon conf read: {error}"))?;
        let served = DaemonConf::parse(&served_text);
        if served.host.is_none() || served.port.is_none() || served.token.is_none() {
            let _ = std::fs::remove_file(&tmp);
            return Err(String::from(
                "served daemon conf needs host, port and token",
            ));
        }
        let changed = current.as_ref().is_none_or(|current| {
            current.host != served.host
                || current.port != served.port
                || current.token != served.token
                || current.min_uid != served.min_uid
                || current.enabled != served.enabled
                || current.pkg_helper != served.pkg_helper
        });
        if !changed {
            let _ = std::fs::remove_file(&tmp);
            return Ok(false);
        }
        if let Some(parent) = self.config.paths.conf.parent()
            && !parent.exists()
        {
            self.host
                .create_dir(parent, 0, 0)
                .map_err(|error| format!("daemon conf dir: {error}"))?;
        }
        self.host
            .set_mode(&tmp, 0o600)
            .map_err(|error| format!("daemon conf chmod: {error}"))?;
        self.host
            .chown(&tmp, 0, 0)
            .map_err(|error| format!("daemon conf chown: {error}"))?;
        std::fs::rename(&tmp, &self.config.paths.conf).map_err(|error| {
            let _ = std::fs::remove_file(&tmp);
            format!("daemon conf rename: {error}")
        })?;
        Ok(true)
    }

    /// The console user, or `None` while loginwindow/root still owns
    /// `/dev/console` (before login the uid is 0 or a system account).
    fn console_user(&mut self, min_uid: u32) -> Result<Option<ConsoleUser>, String> {
        let raw = self
            .host
            .run("/usr/bin/stat", &["-f", "%u", "/dev/console"])?;
        let uid: u32 = raw
            .trim()
            .parse()
            .map_err(|_| format!("unexpected /dev/console uid {raw:?}"))?;
        if uid < min_uid {
            return Ok(None);
        }
        // dscl -search prints "<record>\t<attribute>\t<value>" lines (the
        // record may be spelled "Users/name" or just "name"); the first
        // token is the account.
        let found = self.host.run(
            "/usr/bin/dscl",
            &[".", "-search", "/Users", "UniqueID", &uid.to_string()],
        )?;
        let name = found
            .lines()
            .find_map(|line| line.split_whitespace().next())
            .map(|name| name.trim_start_matches("Users/").to_owned())
            .filter(|name| !name.is_empty())
            .ok_or_else(|| format!("no account for console uid {uid}"))?;
        let home_raw = self.host.run(
            "/usr/bin/dscl",
            &[".", "-read", &format!("/Users/{name}"), "NFSHomeDirectory"],
        )?;
        let home = home_raw
            .trim()
            .strip_prefix("NFSHomeDirectory:")
            .map(str::trim)
            .filter(|home| Path::new(home).is_absolute())
            .ok_or_else(|| format!("no home for account {name}: {home_raw:?}"))?;
        let gid_raw = self.host.run("/usr/bin/id", &["-g", &name])?;
        let gid: u32 = gid_raw
            .trim()
            .parse()
            .map_err(|_| format!("unexpected gid {gid_raw:?} for account {name}"))?;
        Ok(Some(ConsoleUser {
            uid,
            gid,
            name,
            home: PathBuf::from(home),
        }))
    }

    /// Waits (bounded) for the bridge to answer the manifest route.
    /// `None` when guest tools are switched off on the served side.
    fn wait_for_manifest(&mut self) -> Result<Option<crate::update::AgentManifest>, String> {
        let mut last = String::from("bridge not reached");
        for _ in 0..self.config.timing.wait_attempts {
            match self.transport.manifest() {
                Ok(Fetched::Manifest(manifest)) => return Ok(Some(manifest)),
                Ok(Fetched::Off) => return Ok(None),
                Ok(Fetched::Absent) => last = String::from("no tools manifest served"),
                Err(detail) => last = detail,
            }
            self.host.sleep(self.config.timing.wait_delay);
        }
        Err(last)
    }

    /// Installs every manifest-covered file for `user`, verified first.
    /// Returns whether anything changed on disk.
    fn install_for(
        &mut self,
        user: &ConsoleUser,
        manifest: &crate::update::AgentManifest,
    ) -> Result<bool, String> {
        let agent_dir = user.home.join(".local/share/reims");
        let launch_agents = user.home.join("Library/LaunchAgents");
        self.host
            .create_dir(&agent_dir, user.uid, user.gid)
            .map_err(|error| format!("{}: {error}", agent_dir.display()))?;
        self.host
            .create_dir(&launch_agents, user.uid, user.gid)
            .map_err(|error| format!("{}: {error}", launch_agents.display()))?;
        let mut changed = false;
        // The agent itself first: the manifest's primary size/hash.
        if let Some(expected) = manifest.sha256 {
            let destination = agent_dir.join(AGENT_BINARY_NAME);
            if self.install_one(
                AGENT_BINARY_NAME,
                &destination,
                manifest.size,
                expected,
                user,
                0o755,
            )? {
                changed = true;
            }
        }
        for file in &manifest.files {
            let Some(destination) = user_destination(user, file) else {
                continue;
            };
            if file.name == PLIST_NAME && marker_matches(&destination, &file.sha256) {
                continue;
            }
            let mode = match file.name.as_str() {
                PLIST_NAME => 0o644,
                CONF_NAME => 0o600,
                _ => 0o755,
            };
            if self.install_one(&file.name, &destination, file.size, file.sha256, user, mode)? {
                if file.name == PLIST_NAME {
                    write_marker(&destination, &file.sha256);
                }
                changed = true;
            }
        }
        Ok(changed)
    }

    /// One verified file: skip when the destination already hashes right,
    /// else download to a temp sibling, re-verify the hash locally, set
    /// mode and ownership, and rename atomically.
    fn install_one(
        &mut self,
        name: &str,
        destination: &Path,
        size: u64,
        sha256: [u8; 32],
        user: &ConsoleUser,
        mode: u32,
    ) -> Result<bool, String> {
        if file_hashes(destination, sha256) {
            return Ok(false);
        }
        if let Some(parent) = destination.parent() {
            self.host
                .create_dir(parent, user.uid, user.gid)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        let tmp = temp_beside(destination);
        if let Err(error) = self.transport.download(name, &tmp, size, sha256) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("download {name}: {error}"));
        }
        // Defense in depth: the transport verified, and the bytes on disk
        // are hashed again before anything may run them.
        if !file_hashes(&tmp, sha256) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("sha256 mismatch for {name}"));
        }
        // The served LaunchAgent keeps the host-side placeholder; rewrite
        // it to this user's verified install path before launchd reads it.
        if name == PLIST_NAME {
            let text =
                std::fs::read_to_string(&tmp).map_err(|error| format!("plist read: {error}"))?;
            let Some(rewritten) = crate::update::rewrite_plist_binary(&text, &user.home) else {
                let _ = std::fs::remove_file(&tmp);
                return Err(String::from(
                    "the served plist has no usable /usr/local/bin/guest-agent placeholder",
                ));
            };
            std::fs::write(&tmp, rewritten).map_err(|error| format!("plist write: {error}"))?;
        }
        self.host
            .set_mode(&tmp, mode)
            .map_err(|error| format!("chmod {name}: {error}"))?;
        self.host
            .chown(&tmp, user.uid, user.gid)
            .map_err(|error| format!("chown {name}: {error}"))?;
        std::fs::rename(&tmp, destination).map_err(|error| {
            let _ = std::fs::remove_file(&tmp);
            format!("rename {name}: {error}")
        })?;
        Ok(true)
    }

    /// Bootstraps the user LaunchAgent once per installed generation. An
    /// unchanged, already-bootstrapped install runs no `launchctl` at all.
    fn bootstrap(&mut self, user: &ConsoleUser, changed: bool) -> Result<bool, String> {
        let plist = user.home.join("Library/LaunchAgents").join(PLIST_NAME);
        let generation = format!(
            "{}:{}",
            plist.display(),
            std::fs::read(&plist).map_or_else(|_| String::new(), |bytes| sha256_hex(&bytes))
        );
        let key = (user.uid, generation);
        if !changed && self.bootstrapped.as_ref() == Some(&key) {
            return Ok(false);
        }
        let target = format!("gui/{}", user.uid);
        let service = format!("{target}/{USER_LABEL}");
        // Bootout first: bootstrap of an already-loaded job fails; a job
        // that was never loaded is fine to bootout-fail.
        let _ = self.host.run(
            "/bin/launchctl",
            &[
                "asuser",
                &user.uid.to_string(),
                "launchctl",
                "bootout",
                &service,
            ],
        );
        self.host.run(
            "/bin/launchctl",
            &[
                "asuser",
                &user.uid.to_string(),
                "launchctl",
                "bootstrap",
                &target,
                &plist.display().to_string(),
            ],
        )?;
        self.bootstrapped = Some(key);
        Ok(true)
    }

    /// Replaces the daemon's own binary from the same verified manifest.
    fn self_update(&mut self, manifest: &crate::update::AgentManifest) -> Result<bool, String> {
        let Some(expected) = manifest.sha256 else {
            return Ok(false);
        };
        let myself = self.config.paths.install_root.join(AGENT_BINARY_NAME);
        if file_hashes(&myself, expected) {
            return Ok(false);
        }
        let tmp = temp_beside(&myself);
        if let Err(error) =
            self.transport
                .download(AGENT_BINARY_NAME, &tmp, manifest.size, expected)
        {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("self-update download: {error}"));
        }
        if !file_hashes(&tmp, expected) {
            let _ = std::fs::remove_file(&tmp);
            return Err(String::from("self-update sha256 mismatch"));
        }
        self.host
            .set_mode(&tmp, 0o755)
            .map_err(|error| format!("self-update chmod: {error}"))?;
        std::fs::rename(&tmp, &myself).map_err(|error| format!("self-update rename: {error}"))?;
        Ok(true)
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Where one manifest file lands for a console user, or `None` for a name
/// this daemon does not install.
fn user_destination(user: &ConsoleUser, file: &ManifestFile) -> Option<PathBuf> {
    match file.name.as_str() {
        WINGEOM_BINARY_NAME | OVERLAYD_BINARY_NAME | CONF_NAME => {
            Some(user.home.join(".local/share/reims").join(&file.name))
        }
        PLIST_NAME => Some(user.home.join("Library/LaunchAgents").join(PLIST_NAME)),
        _ => None,
    }
}

/// Whether `path` exists and hashes to `expected`.
fn file_hashes(path: &Path, expected: [u8; 32]) -> bool {
    std::fs::read(path).is_ok_and(|bytes| {
        use sha2::Digest as _;
        let digest = sha2::Sha256::digest(&bytes);
        let mut actual = [0_u8; 32];
        actual.copy_from_slice(&digest);
        actual == expected
    })
}

/// The temp path beside `destination` (`<name>.tools-<pid>`), so the final
/// rename stays on one filesystem and is atomic.
fn temp_beside(destination: &Path) -> PathBuf {
    let mut os = destination.as_os_str().to_owned();
    os.push(format!(".tools-{}", std::process::id()));
    PathBuf::from(os)
}
