//! Guest-agent self-update over the bridge `/files` portal.
//!
//! The launcher serves the current agent binary at `/files/guest-agent`
//! and a small manifest beside it at `/files/guest-agent.version`:
//!
//! ```text
//! version=0.6.4
//! size=12345678
//! sha256=<64 hex digits>
//! ```
//!
//! The agent reads that manifest at start and on a slow interval. A
//! strictly newer version is downloaded into a temp file beside the
//! installed binary, verified (the manifest size is a hard bound, the
//! body must be exactly that long, and its SHA-256 must match when the
//! manifest carries one), made executable and atomically renamed over
//! the installed binary; the process then exits and launchd's
//! `KeepAlive` starts the new binary. An equal or older served version
//! is ignored (never a downgrade), and every failure removes the temp
//! file and keeps the old binary in place.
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

/// Name of the version manifest in the bridge share (served at
/// `/files/guest-agent.version`).
pub const VERSION_MANIFEST_NAME: &str = "guest-agent.version";
/// Name of the agent binary in the bridge share (served at
/// `/files/guest-agent`).
pub const AGENT_BINARY_NAME: &str = "guest-agent";
/// Hard cap on a served agent binary: far above the real binary, so a
/// hostile or misconfigured share can never make the guest write an
/// unbounded file.
pub const MAX_AGENT_BYTES: u64 = 64 * 1024 * 1024;

/// Cap on the version manifest body (a few short lines).
const MAX_MANIFEST_BYTES: u64 = 4 * 1024;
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

/// The served agent manifest parsed from `/files/guest-agent.version`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentManifest {
    /// The served agent's version (`0.6.4`).
    pub version: String,
    /// Exact byte length of the served binary.
    pub size: u64,
    /// SHA-256 of the served binary, when the manifest carries one.
    pub sha256: Option<[u8; 32]>,
}

impl AgentManifest {
    /// Parses the `key=value` manifest. Unknown keys are ignored (the
    /// format is additive), but a missing or unparsable `version` or
    /// `size`, a zero/oversized size, or a malformed `sha256` rejects
    /// the whole manifest: an update is never attempted from it.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut version = None;
        let mut size = None;
        let mut sha256 = None;
        for line in text.lines() {
            let line = line.trim_end_matches('\r');
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key.trim() {
                "version" => {
                    let value = value.trim();
                    parse_version(value)?;
                    version = Some(value.to_owned());
                }
                "size" => {
                    let value: u64 = value.trim().parse().ok()?;
                    if value == 0 || value > MAX_AGENT_BYTES {
                        return None;
                    }
                    size = Some(value);
                }
                "sha256" => sha256 = Some(parse_sha256(value.trim())?),
                _ => {}
            }
        }
        Some(Self {
            version: version?,
            size: size?,
            sha256,
        })
    }
}

/// What one [`Updater::check`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    /// No manifest is served (an older launcher or a non-agent share).
    NoManifest,
    /// The manifest could not be read or parsed.
    Unavailable {
        /// What failed, for the log line.
        detail: String,
    },
    /// The served version is not newer than the running one.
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
    /// The new binary is installed; the caller must exit so launchd
    /// starts it.
    Updated {
        /// The version this process runs.
        from: String,
        /// The version now installed.
        to: String,
    },
    /// The attempt failed; the old binary is untouched.
    Failed {
        /// The served version.
        served: String,
        /// What failed, for the log line.
        detail: String,
    },
}

impl UpdateOutcome {
    /// One-line log form (no payload bytes, no paths beyond the
    /// versions).
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::NoManifest => String::from("no-manifest"),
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

/// The self-updater: bridge client, state dir (guard/result files and
/// the busy markers), the installed binary path, and the version this
/// process runs.
#[derive(Debug, Clone)]
pub struct Updater {
    client: BridgeClient,
    state_dir: PathBuf,
    install_path: PathBuf,
    current_version: String,
    check_interval: Duration,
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
        }
    }

    /// Overrides the slow re-check interval (tests shorten it).
    #[must_use]
    pub fn with_check_interval(mut self, interval: Duration) -> Self {
        self.check_interval = interval;
        self
    }

    /// One update check: fetch the manifest, then ignore an equal or
    /// older version, defer while busy or backed off, or download,
    /// verify and swap in a newer binary. The outcome is also recorded
    /// in `<state>/update-last-result`.
    pub async fn check(&self) -> UpdateOutcome {
        let _ = std::fs::create_dir_all(&self.state_dir);
        let outcome = self.check_inner().await;
        self.record_result(&outcome);
        outcome
    }

    async fn check_inner(&self) -> UpdateOutcome {
        let manifest = match self.fetch_manifest().await {
            Ok(Some(manifest)) => manifest,
            Ok(None) => return UpdateOutcome::NoManifest,
            Err(detail) => return UpdateOutcome::Unavailable { detail },
        };
        if !version_is_newer(&manifest.version, &self.current_version) {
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
        match self.install(&manifest).await {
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

    /// Fetches and parses the version manifest; `None` when the bridge
    /// serves no manifest (404).
    async fn fetch_manifest(&self) -> Result<Option<AgentManifest>, String> {
        let tmp = self.state_dir.join(format!(
            "{VERSION_MANIFEST_NAME}.tmp-{}",
            std::process::id()
        ));
        let path = format!("/files/{VERSION_MANIFEST_NAME}");
        let outcome = match self
            .client
            .download_to_file(&path, &tmp, |bytes| bytes > MAX_MANIFEST_BYTES)
            .await
        {
            Ok(outcome) => outcome,
            Err(ExchangeError::Status { status: 404, .. }) => return Ok(None),
            Err(error) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(format!("manifest: {error}"));
            }
        };
        if matches!(outcome, TransferOutcome::Cancelled { .. }) {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(String::from("manifest too large"));
        }
        let text = tokio::fs::read_to_string(&tmp)
            .await
            .map_err(|error| format!("manifest read: {error}"));
        let _ = tokio::fs::remove_file(&tmp).await;
        AgentManifest::parse(&text?)
            .map(Some)
            .ok_or_else(|| String::from("malformed version manifest"))
    }

    /// Downloads, verifies and swaps in `manifest`'s binary. The old
    /// binary is only ever replaced by one `rename` of a fully verified
    /// temp file beside it; every error path removes the temp file.
    async fn install(&self, manifest: &AgentManifest) -> Result<(), InstallFailure> {
        let tmp = self.binary_tmp();
        let path = format!("/files/{AGENT_BINARY_NAME}");
        let max = manifest.size;
        let outcome = match self
            .client
            .download_to_file(&path, &tmp, |bytes| bytes > max)
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                // A failed or timed-out download may have left a partial
                // temp file: remove it so only the verified rename can
                // ever publish bytes.
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(InstallFailure::Failed(format!("download: {error}")));
            }
        };
        let bytes = match outcome {
            TransferOutcome::Completed { bytes } => bytes,
            TransferOutcome::Cancelled { bytes } => {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(InstallFailure::Failed(format!(
                    "download exceeded {max} bytes (at {bytes})"
                )));
            }
        };
        if bytes != manifest.size {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(InstallFailure::Failed(format!(
                "size mismatch: expected {} bytes, got {bytes}",
                manifest.size
            )));
        }
        if let Some(expected) = manifest.sha256 {
            let actual = match hash_file(&tmp).await {
                Ok(actual) => actual,
                Err(error) => {
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return Err(InstallFailure::Failed(format!("hash read: {error}")));
                }
            };
            if actual != expected {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(InstallFailure::Failed(String::from("sha256 mismatch")));
            }
        }
        // A paste may have started while the download ran: re-check
        // right before the swap and defer instead of interrupting it.
        if let Some(reason) = self.busy_reason() {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(InstallFailure::Busy(reason));
        }
        if let Err(error) = make_executable(&tmp).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(InstallFailure::Failed(format!("chmod: {error}")));
        }
        // Flush the bytes before the rename publishes them under the
        // installed name.
        if let Ok(file) = tokio::fs::OpenOptions::new().write(true).open(&tmp).await {
            let _ = file.sync_all().await;
        }
        match tokio::fs::rename(&tmp, &self.install_path).await {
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

    /// The temp path beside the installed binary (`<exe>.update-<pid>`),
    /// so the final rename stays on one filesystem and is atomic.
    fn binary_tmp(&self) -> PathBuf {
        let mut os = self.install_path.as_os_str().to_owned();
        os.push(format!(".update-{}", std::process::id()));
        PathBuf::from(os)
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

async fn make_executable(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).await
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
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
}
