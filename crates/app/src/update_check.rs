//! GitHub-release autoupdate for the launcher itself.
//!
//! The flow is deliberately split into pure decisions and I/O. Pure pieces —
//! version comparison, asset selection, checksum parsing, check gating, the
//! progress-ring fraction, the download-speed EMA and both install-script
//! builders — live here so they can be unit-tested without a network, a
//! window or a real `current_exe`. The I/O pieces fetch the latest release
//! from the GitHub API, stream the platform asset into
//! `cache/update/`, verify it against the release `SHA256SUMS` asset and
//! stage the replacement next to the running executable.
//!
//! Installing never overwrites the running binary directly: the downloaded
//! file is staged as `<exe>.new`, a small helper script waits for this
//! process to exit, moves the staged file over the executable and relaunches
//! it. The caller quits through the normal exit message after staging, so
//! the helper is what performs the final swap.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Endpoint returning the newest published release, checksums included.
pub(crate) const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/Fellmonkey/reims-studio/releases/latest";

/// How often a background check may run once the first one has happened.
pub(crate) const CHECK_INTERVAL: Duration = Duration::from_secs(15 * 60);

/// How long to wait after boot before the first check: long enough for the
/// window and boot-time host checks to settle. Time-based (not tick-count)
/// because the tick cadence slows down while the launcher is idle.
pub(crate) const BOOT_CHECK_DELAY: Duration = Duration::from_secs(10);

/// Refuse absurdly large release metadata before parsing it.
const MAX_RELEASE_BYTES: usize = 1024 * 1024;

/// Refuse absurdly large checksum files before parsing them.
const MAX_CHECKSUM_BYTES: usize = 64 * 1024;

/// Overall timeout for the release-asset download.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// Message reported when the user cancels a download mid-stream. It mirrors
/// the wording the engine catalog download already uses.
pub(crate) const CANCELLED_MESSAGE: &str = "cancelled by user";

/// Weight of the newest chunk sample in the download-speed EMA.
const SPEED_EMA_ALPHA: f64 = 0.2;

/// GitHub rejects API requests without a `User-Agent`; the launcher names
/// itself explicitly on every release request.
const USER_AGENT: &str = "reims-studio";

/// One downloadable update: a newer release plus the assets needed to fetch
/// and verify it. Built by [`candidate_from_release`] from API JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UpdateCandidate {
    /// Version from the release tag with any leading `v` stripped, e.g. `0.1.2`.
    pub version: String,
    /// File name of the platform asset, e.g. `reims-studio-windows-x64.exe`.
    pub asset_name: String,
    /// Download URL of the platform asset.
    pub asset_url: String,
    /// Size of the platform asset in bytes, or `0` when the release omits it.
    pub asset_size: u64,
    /// Download URL of the `SHA256SUMS` asset, or `None` when the release
    /// ships none. The download refuses to start without checksums.
    pub checksum_url: Option<String>,
}

/// State of the floating update card, mirrored into the app state. The card
/// renders for every variant except [`UpdateState::Idle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UpdateState {
    /// No update is on offer (up to date, dismissed, or not checked yet).
    Idle,
    /// A newer release was found and verified nothing yet.
    Available {
        /// The release that can be downloaded.
        candidate: UpdateCandidate,
    },
    /// The candidate asset is streaming to the cache directory.
    Downloading {
        /// The release being downloaded.
        candidate: UpdateCandidate,
    },
    /// The asset downloaded and passed checksum verification; installing is
    /// a separate, explicit step.
    Ready {
        /// The release that was downloaded.
        candidate: UpdateCandidate,
        /// Downloaded (and verified) file inside `cache/update/`.
        path: PathBuf,
    },
    /// The last download or install attempt failed; the card stays visible
    /// with the reason and a retry action.
    Failed(String),
}

impl UpdateState {
    /// Version currently on offer, when any variant carries one.
    pub(crate) fn version(&self) -> Option<&str> {
        match self {
            Self::Idle | Self::Failed(_) => None,
            Self::Available { candidate }
            | Self::Downloading { candidate }
            | Self::Ready { candidate, .. } => Some(candidate.version.as_str()),
        }
    }

    /// Whether an update download is streaming right now.
    pub(crate) fn is_downloading(&self) -> bool {
        matches!(self, Self::Downloading { .. })
    }

    /// Whether a fresh background check may replace this state. Only `Idle`
    /// is replaceable: an offered, downloading or ready update must not be
    /// clobbered by a periodic re-check, and dismissing returns to `Idle`.
    pub(crate) fn is_checkable(&self) -> bool {
        matches!(self, Self::Idle)
    }
}

/// Parses a dotted numeric version, accepting an optional leading `v`.
///
/// Returns `None` for empty tags and for any part that is not a plain
/// number, so release tags like `engines-master` are ignored instead of
/// being compared component by component.
#[allow(clippy::cast_possible_truncation, reason = "parts are version numbers")]
pub(crate) fn parse_version(tag: &str) -> Option<Vec<u64>> {
    let tag = tag.trim();
    let tag = tag
        .strip_prefix('v')
        .or_else(|| tag.strip_prefix('V'))
        .unwrap_or(tag);
    if tag.is_empty() {
        return None;
    }
    tag.split('.')
        .map(|part| {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            part.parse::<u64>().ok()
        })
        .collect()
}

/// Compares two dotted versions numerically, treating missing parts as `0`
/// (`0.1` equals `0.1.0`). Returns `None` when either side is unparseable.
pub(crate) fn compare_versions(left: &str, right: &str) -> Option<std::cmp::Ordering> {
    let left = parse_version(left)?;
    let right = parse_version(right)?;
    let len = left.len().max(right.len());
    for index in 0..len {
        let ordering = left
            .get(index)
            .copied()
            .unwrap_or(0)
            .cmp(&right.get(index).copied().unwrap_or(0));
        if ordering != std::cmp::Ordering::Equal {
            return Some(ordering);
        }
    }
    Some(std::cmp::Ordering::Equal)
}

/// Whether `candidate` is a strictly newer version than `current`.
/// Unparseable tags are never newer.
pub(crate) fn is_newer(candidate: &str, current: &str) -> bool {
    compare_versions(candidate, current) == Some(std::cmp::Ordering::Greater)
}

/// Asset file name published for a `std::env::consts::OS` value.
pub(crate) fn asset_name_for_os(os: &str) -> Option<&'static str> {
    match os {
        "windows" => Some("reims-studio-windows-x64.exe"),
        "linux" => Some("reims-studio-linux-x64.tar.gz"),
        _ => None,
    }
}

/// Checksum asset file name published for a `std::env::consts::OS` value.
/// Releases ship one merged `SHA256SUMS` for every platform (it has been
/// published alongside the per-leg files since v0.1.0, and the per-leg files
/// are no longer uploaded), so both OSes look up the same asset and select
/// their own line from it with [`parse_checksum`].
pub(crate) fn checksum_name_for_os(os: &str) -> Option<&'static str> {
    match os {
        "windows" | "linux" => Some("SHA256SUMS"),
        _ => None,
    }
}

/// Builds an update candidate from the GitHub `releases/latest` JSON.
///
/// Returns `None` when the tag is unparseable or not newer than `current`,
/// when the OS is unknown, or when the release has no asset for this OS.
/// A release without a checksum asset still yields a candidate (with
/// `checksum_url: None`): the download then fails fast with a clear error
/// instead of streaming an unverifiable binary.
pub(crate) fn candidate_from_release(
    release: &serde_json::Value,
    os: &str,
    current_version: &str,
) -> Option<UpdateCandidate> {
    let tag = release.get("tag_name")?.as_str()?.trim();
    if !is_newer(tag, current_version) {
        return None;
    }
    let version = tag
        .strip_prefix('v')
        .or_else(|| tag.strip_prefix('V'))
        .unwrap_or(tag)
        .to_owned();
    let asset_name = asset_name_for_os(os)?;
    let assets = release.get("assets")?.as_array()?;
    let find = |name: &str| {
        assets
            .iter()
            .find(|asset| asset.get("name").and_then(serde_json::Value::as_str) == Some(name))
    };
    let asset = find(asset_name)?;
    let asset_url = asset
        .get("browser_download_url")?
        .as_str()
        .filter(|url| !url.is_empty())?
        .to_owned();
    let asset_size = asset
        .get("size")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let checksum_url = checksum_name_for_os(os)
        .and_then(find)
        .and_then(|asset| asset.get("browser_download_url"))
        .and_then(serde_json::Value::as_str)
        .filter(|url| !url.is_empty())
        .map(str::to_owned);
    Some(UpdateCandidate {
        version,
        asset_name: asset_name.to_owned(),
        asset_url,
        asset_size,
        checksum_url,
    })
}

/// Parses the latest-release JSON body into an update candidate.
///
/// # Errors
///
/// Returns a size or JSON error; a merely unparseable/older release is
/// `Ok(None)` and stays quiet.
pub(crate) fn parse_latest_release(
    raw: &str,
    os: &str,
    current_version: &str,
) -> Result<Option<UpdateCandidate>, String> {
    if raw.len() > MAX_RELEASE_BYTES {
        return Err(String::from("release metadata is too large"));
    }
    let value: serde_json::Value = serde_json::from_str(raw)
        .map_err(|error| format!("release metadata is invalid: {error}"))?;
    Ok(candidate_from_release(&value, os, current_version))
}

/// Whether the `dismissed` version suppresses showing this candidate.
pub(crate) fn is_dismissed(candidate: &UpdateCandidate, dismissed: Option<&str>) -> bool {
    dismissed.is_some_and(|version| version == candidate.version)
}

/// Whether a periodic check is due. Callers combine the persisted
/// autoupdate kill-switch with this gate; the first check waits for
/// [`BOOT_CHECK_DELAY`] so boot-time work settles, later checks wait for
/// [`CHECK_INTERVAL`] since the previous attempt.
pub(crate) fn should_check(
    enabled: bool,
    last_check_age: Option<Duration>,
    since_boot: Duration,
    pending: bool,
    state: &UpdateState,
) -> bool {
    if !enabled || pending || !state.is_checkable() {
        return false;
    }
    match last_check_age {
        None => since_boot >= BOOT_CHECK_DELAY,
        Some(age) => age >= CHECK_INTERVAL,
    }
}

/// Progress fraction for the ring widget, clamped to `0.0..=1.0`.
/// An unknown (zero) total reads as no progress yet.
#[allow(
    clippy::cast_precision_loss,
    reason = "a ring resolves a few hundred positions"
)]
pub(crate) fn ring_fraction(done: u64, total: u64) -> f32 {
    if total == 0 || done == 0 {
        return 0.0;
    }
    let fraction = done as f64 / total as f64;
    if fraction.is_finite() {
        fraction.clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

/// Percent label for a ring fraction; the fraction is clamped first.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a clamped 0..=1 fraction becomes 0..=100"
)]
pub(crate) fn ring_percent(fraction: f32) -> u32 {
    (fraction.clamp(0.0, 1.0) * 100.0) as u32
}

/// Updates the smoothed download speed (bytes/second) with one chunk sample.
///
/// The first positive sample seeds the EMA; later samples move it by
/// [`SPEED_EMA_ALPHA`] towards the chunk's instantaneous rate.
#[allow(
    clippy::cast_precision_loss,
    reason = "chunk sizes and rates only feed a display label"
)]
pub(crate) fn ema_speed_bps(previous: f64, chunk_bytes: u64, elapsed: Duration) -> f64 {
    let seconds = elapsed.as_secs_f64();
    if chunk_bytes == 0 || seconds <= 0.0 || !seconds.is_finite() {
        return previous.max(0.0);
    }
    let instant = chunk_bytes as f64 / seconds;
    if previous <= 0.0 || !previous.is_finite() {
        return instant;
    }
    previous * (1.0 - SPEED_EMA_ALPHA) + instant * SPEED_EMA_ALPHA
}

/// Whether a token looks like a SHA256 digest (64 hexadecimal digits).
fn is_sha256_hex(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Finds the digest for `filename` in a `SHA256SUMS` file.
///
/// Lines look like `<sha256>  <filename>` (binary entries carry a `*`
/// before the name). Returns the digest lowercased, or `None` when the
/// file has no well-formed line for the asset.
pub(crate) fn parse_checksum(text: &str, filename: &str) -> Option<String> {
    for line in text.lines() {
        let mut tokens = line.split_whitespace();
        let (Some(digest), Some(name)) = (tokens.next(), tokens.next()) else {
            continue;
        };
        let name = name.strip_prefix('*').unwrap_or(name);
        if name == filename && is_sha256_hex(digest) {
            return Some(digest.to_ascii_lowercase());
        }
    }
    None
}

/// Cache folder holding update downloads, scripts and the Linux extract.
pub(crate) fn cache_update_dir(root: &Path) -> PathBuf {
    root.join("cache").join("update")
}

/// Path the downloaded binary is staged at, next to `current_exe`.
pub(crate) fn staged_path(current_exe: &Path) -> PathBuf {
    let mut staged = current_exe.as_os_str().to_owned();
    staged.push(".new");
    PathBuf::from(staged)
}

/// Single-quotes a path for PowerShell (`'@'` doubling escapes a quote).
#[cfg(any(windows, test))]
fn ps_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "''"))
}

/// Single-quotes a path for `sh` (the `'\''` idiom escapes a quote).
#[cfg(any(target_os = "linux", test))]
fn sh_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

/// PowerShell helper run after the launcher exits: wait for `pid`, move the
/// staged executable over the current one, relaunch it, delete itself.
#[cfg(any(windows, test))]
pub(crate) fn windows_install_script(pid: u32, staged: &Path, current_exe: &Path) -> String {
    let parent = current_exe.parent().unwrap_or_else(|| Path::new("."));
    format!(
        "$ErrorActionPreference = 'Continue'\n\
         Wait-Process -Id {pid} -ErrorAction SilentlyContinue\n\
         for ($i = 0; $i -lt 20; $i++) {{\n\
         \x20   try {{ Move-Item -Force -LiteralPath {staged} -Destination {exe} -ErrorAction Stop; break }} catch {{ Start-Sleep -Milliseconds 250 }}\n\
         }}\n\
         Start-Process -FilePath {exe} -WorkingDirectory {parent}\n\
         Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue\n",
        staged = ps_quote(staged),
        exe = ps_quote(current_exe),
        parent = ps_quote(parent),
    )
}

/// Shell helper run after the launcher exits: wait for `pid`, move the
/// staged binary over the current one, delete itself and relaunch detached.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn linux_install_script(pid: u32, staged: &Path, current_exe: &Path) -> String {
    format!(
        "#!/bin/sh\n\
         while kill -0 {pid} 2>/dev/null; do sleep 0.2; done\n\
         mv -f -- {staged} {exe}\n\
         rm -f -- \"$0\"\n\
         nohup {exe} >/dev/null 2>&1 &\n",
        staged = sh_quote(staged),
        exe = sh_quote(current_exe),
    )
}

/// Finds the launcher binary inside an extracted Linux update archive.
///
/// Prefers a file named exactly `reims-studio`, then any file whose name
/// starts with `reims-studio` that is not the archive or a checksum file.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn find_update_binary(dir: &Path) -> Option<PathBuf> {
    let mut exact: Option<PathBuf> = None;
    let mut prefixed: Option<PathBuf> = None;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = std::fs::read_dir(&current).ok()?;
        let mut paths: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if name == "reims-studio" && exact.is_none() {
                exact = Some(path.clone());
            } else if name.starts_with("reims-studio")
                && !name.ends_with(".tar.gz")
                && !name.starts_with("SHA256SUMS")
                && prefixed.is_none()
            {
                prefixed = Some(path.clone());
            }
        }
    }
    exact.or(prefixed)
}

/// GETs `url` as text with the release `User-Agent`, mirroring the shared
/// HTTPS-only agent the engine catalog uses.
///
/// # Errors
///
/// Returns the network failure, a read failure, or a size-limit error.
fn fetch_text(url: &str, max_bytes: usize) -> Result<String, String> {
    let agent = crate::http::agent(crate::constants::INDEX_TIMEOUT);
    let mut response = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| format!("download failed: {error}"))?;
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|error| format!("read failed: {error}"))?;
    if text.len() > max_bytes {
        return Err(String::from("response is too large"));
    }
    Ok(text)
}

/// Fetches the latest release and returns its candidate for `os`, if the
/// release is newer than `current_version`. Runs on a blocking thread.
///
/// # Errors
///
/// Returns the network or metadata failure; callers keep the card hidden.
pub(crate) fn fetch_latest_candidate(
    os: &str,
    current_version: &str,
) -> Result<Option<UpdateCandidate>, String> {
    let agent = crate::http::agent(crate::constants::INDEX_TIMEOUT);
    let mut response = agent
        .get(LATEST_RELEASE_URL)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|error| format!("download failed: {error}"))?;
    let raw = response
        .body_mut()
        .read_to_string()
        .map_err(|error| format!("read failed: {error}"))?;
    parse_latest_release(&raw, os, current_version)
}

/// Copies a response body into `file`, updating progress, the smoothed
/// speed and honouring cancel — the update mirror of the catalog copy loop.
#[allow(
    clippy::cast_lossless,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "chunk sizes and rates only feed a display label"
)]
fn copy_update_body(
    reader: &mut impl Read,
    file: &mut File,
    downloaded: &AtomicU64,
    speed: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut buffer = [0_u8; 64 * 1024];
    let mut smoothed = 0.0_f64;
    let mut last = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED_MESSAGE.to_owned());
        }
        let read = reader
            .read(&mut buffer)
            .map_err(|error| format!("download read failed: {error}"))?;
        if read == 0 {
            return Ok(());
        }
        file.write_all(&buffer[..read])
            .map_err(|error| format!("cannot write update file: {error}"))?;
        downloaded.fetch_add(read as u64, Ordering::Relaxed);
        smoothed = ema_speed_bps(smoothed, read as u64, last.elapsed());
        speed.store(smoothed as u64, Ordering::Relaxed);
        last = Instant::now();
    }
}

/// Downloads, verifies and keeps the candidate asset under `cache_dir`.
///
/// The checksum asset is fetched first so a release without a usable
/// `SHA256SUMS` entry fails before any large download starts. Progress,
/// total and speed are published through the shared atomics.
#[allow(
    clippy::cast_lossless,
    reason = "the header value is already a byte count"
)]
pub(crate) fn download_update(
    candidate: &UpdateCandidate,
    cache_dir: &Path,
    downloaded: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
    speed: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
) -> Result<PathBuf, String> {
    let checksum_url = candidate.checksum_url.as_deref().ok_or_else(|| {
        format!(
            "release {} has no SHA256SUMS asset for this system",
            candidate.version
        )
    })?;
    let sums = fetch_text(checksum_url, MAX_CHECKSUM_BYTES)?;
    let expected = parse_checksum(&sums, &candidate.asset_name).ok_or_else(|| {
        format!(
            "no SHA256 checksum for {} in the release checksums",
            candidate.asset_name
        )
    })?;

    std::fs::create_dir_all(cache_dir).map_err(|error| error.to_string())?;
    let destination = cache_dir.join(&candidate.asset_name);
    let mut partial_name = destination.as_os_str().to_owned();
    partial_name.push(".part");
    let partial = PathBuf::from(partial_name);

    if candidate.asset_size > 0 {
        total.store(candidate.asset_size, Ordering::Relaxed);
    }
    let agent = crate::http::agent(DOWNLOAD_TIMEOUT);
    let mut response = agent
        .get(&candidate.asset_url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|error| format!("download failed: {error}"))?;
    if total.load(Ordering::Relaxed) == 0
        && let Some(length) = response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
    {
        total.store(length, Ordering::Relaxed);
    }
    let mut file = File::create(&partial).map_err(|error| error.to_string())?;
    downloaded.store(0, Ordering::Relaxed);
    speed.store(0, Ordering::Relaxed);
    {
        let mut reader = response.body_mut().as_reader();
        copy_update_body(&mut reader, &mut file, &downloaded, &speed, &cancel)?;
    }
    drop(file);

    // Replacing an earlier download: rename cannot overwrite on Windows.
    let _ = std::fs::remove_file(&destination);
    std::fs::rename(&partial, &destination).map_err(|error| error.to_string())?;
    reims_engine_mgr::verify_archive(&destination, &expected)
        .map_err(|error| format!("update verification failed: {error}"))?;
    Ok(destination)
}

/// Stages the downloaded update and spawns the detached install helper.
///
/// Returns the helper script path. The caller quits right after this
/// returns; the helper waits for that exit before swapping the binary.
///
/// # Errors
///
/// Returns a staging, extraction, script or spawn failure.
pub(crate) fn prepare_install(downloaded: &Path, cache_dir: &Path) -> Result<PathBuf, String> {
    match std::env::consts::OS {
        "windows" => prepare_install_windows(downloaded, cache_dir),
        "linux" => prepare_install_linux(downloaded, cache_dir),
        os => Err(format!("autoupdate install is not supported on {os}")),
    }
}

/// Windows staging: copy the exe to `<exe>.new` and spawn PowerShell hidden.
#[cfg(windows)]
fn prepare_install_windows(downloaded: &Path, cache_dir: &Path) -> Result<PathBuf, String> {
    let current_exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let staged = staged_path(&current_exe);
    if let Some(parent) = staged.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::copy(downloaded, &staged).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(cache_dir).map_err(|error| error.to_string())?;
    let script = cache_dir.join("reims-studio-update.ps1");
    std::fs::write(
        &script,
        windows_install_script(std::process::id(), &staged, &current_exe),
    )
    .map_err(|error| error.to_string())?;
    let mut command = Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    crate::host_setup::no_console_window(&mut command);
    command
        .spawn()
        .map_err(|error| format!("cannot start the update helper: {error}"))?;
    Ok(script)
}

/// Non-Windows fallback for the Windows helper (unreachable via `OS` match).
#[cfg(not(windows))]
fn prepare_install_windows(_downloaded: &Path, _cache_dir: &Path) -> Result<PathBuf, String> {
    Err(String::from("the Windows updater only runs on Windows"))
}

/// Linux staging: unpack the tarball with the system `tar`, copy the single
/// `reims-studio` binary to `<exe>.new` and spawn the shell helper detached.
#[cfg(target_os = "linux")]
fn prepare_install_linux(downloaded: &Path, cache_dir: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;

    let current_exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let staged = staged_path(&current_exe);
    std::fs::create_dir_all(cache_dir).map_err(|error| error.to_string())?;
    let extract_dir = cache_dir.join("extract");
    let _ = std::fs::remove_dir_all(&extract_dir);
    std::fs::create_dir_all(&extract_dir).map_err(|error| error.to_string())?;
    let output = Command::new("tar")
        .args(["-xzf"])
        .arg(downloaded)
        .arg("-C")
        .arg(&extract_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("cannot run tar to unpack the update: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cannot unpack the Linux update: {}",
            crate::output::stderr(&output)
        ));
    }
    let binary = find_update_binary(&extract_dir)
        .ok_or_else(|| String::from("the Linux update archive has no reims-studio binary"))?;
    if let Some(parent) = staged.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::copy(&binary, &staged).map_err(|error| error.to_string())?;
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))
        .map_err(|error| error.to_string())?;
    let script = cache_dir.join("reims-studio-update.sh");
    std::fs::write(
        &script,
        linux_install_script(std::process::id(), &staged, &current_exe),
    )
    .map_err(|error| error.to_string())?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .map_err(|error| error.to_string())?;
    Command::new("sh")
        .arg(&script)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot start the update helper: {error}"))?;
    Ok(script)
}

/// Non-Linux fallback for the Linux helper (unreachable via `OS` match).
#[cfg(not(target_os = "linux"))]
fn prepare_install_linux(_downloaded: &Path, _cache_dir: &Path) -> Result<PathBuf, String> {
    Err(String::from("the Linux updater only runs on Linux"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(version: &str) -> UpdateCandidate {
        UpdateCandidate {
            version: version.to_owned(),
            asset_name: String::from("reims-studio-windows-x64.exe"),
            asset_url: String::from("https://example.invalid/reims-studio-windows-x64.exe"),
            asset_size: 42,
            checksum_url: Some(String::from("https://example.invalid/SHA256SUMS")),
        }
    }

    fn release(tag: &str) -> serde_json::Value {
        serde_json::json!({
            "tag_name": tag,
            "assets": [
                {
                    "name": "reims-studio-windows-x64.exe",
                    "browser_download_url": "https://example.invalid/reims-studio-windows-x64.exe",
                    "size": 42
                },
                {
                    "name": "reims-studio-linux-x64.tar.gz",
                    "browser_download_url": "https://example.invalid/reims-studio-linux-x64.tar.gz",
                    "size": 43
                },
                {
                    "name": "SHA256SUMS",
                    "browser_download_url": "https://example.invalid/SHA256SUMS",
                    "size": 200
                },
                {
                    "name": "index.json",
                    "browser_download_url": "https://example.invalid/index.json",
                    "size": 10
                }
            ]
        })
    }

    #[test]
    fn version_compare_ignores_unparseable_and_missing_parts() {
        assert_eq!(
            compare_versions("v0.1.2", "0.1.2"),
            Some(std::cmp::Ordering::Equal)
        );
        assert_eq!(
            compare_versions("0.1", "0.1.0"),
            Some(std::cmp::Ordering::Equal)
        );
        assert_eq!(
            compare_versions("v1.0", "0.9.9"),
            Some(std::cmp::Ordering::Greater)
        );
        assert_eq!(
            compare_versions("0.9.9", "v1.0"),
            Some(std::cmp::Ordering::Less)
        );
        assert_eq!(
            compare_versions("0.10.0", "0.9.9"),
            Some(std::cmp::Ordering::Greater)
        );
        assert_eq!(
            compare_versions("  v2  ", "1.9"),
            Some(std::cmp::Ordering::Greater)
        );
        for garbage in [
            "",
            "v",
            "engines-master",
            "0.1.x",
            "0..1",
            "0.1-",
            ".1",
            "1.",
        ] {
            assert_eq!(parse_version(garbage), None, "{garbage:?}");
            assert_eq!(compare_versions(garbage, "0.1.0"), None, "{garbage:?}");
            assert!(!is_newer(garbage, "0.1.0"), "{garbage:?}");
        }
        assert!(is_newer("v0.2.0", "0.1.1"));
        assert!(!is_newer("v0.1.1", "0.1.1"));
        assert!(!is_newer("0.1.0", "0.1.1"));
    }

    #[test]
    fn asset_selection_picks_the_published_names_per_os() {
        assert_eq!(
            asset_name_for_os("windows"),
            Some("reims-studio-windows-x64.exe")
        );
        assert_eq!(
            asset_name_for_os("linux"),
            Some("reims-studio-linux-x64.tar.gz")
        );
        assert_eq!(asset_name_for_os("macos"), None);
        // One merged SHA256SUMS for every platform; each OS selects its own
        // line from it by asset name (see parse_checksum tests).
        assert_eq!(checksum_name_for_os("windows"), Some("SHA256SUMS"));
        assert_eq!(checksum_name_for_os("linux"), Some("SHA256SUMS"));
        assert_eq!(checksum_name_for_os("macos"), None);

        let windows = candidate_from_release(&release("v0.2.0"), "windows", "0.1.1")
            .expect("windows candidate");
        assert_eq!(windows.version, "0.2.0");
        assert_eq!(windows.asset_name, "reims-studio-windows-x64.exe");
        assert_eq!(windows.asset_size, 42);
        assert_eq!(
            windows.checksum_url.as_deref(),
            Some("https://example.invalid/SHA256SUMS")
        );

        let linux =
            candidate_from_release(&release("v0.2.0"), "linux", "0.1.1").expect("linux candidate");
        assert_eq!(linux.asset_name, "reims-studio-linux-x64.tar.gz");
        assert_eq!(linux.asset_size, 43);
        assert_eq!(
            linux.checksum_url.as_deref(),
            Some("https://example.invalid/SHA256SUMS")
        );

        assert!(candidate_from_release(&release("v0.2.0"), "macos", "0.1.1").is_none());
        assert!(candidate_from_release(&release("v0.1.1"), "windows", "0.1.1").is_none());
        assert!(candidate_from_release(&release("v0.1.0"), "windows", "0.1.1").is_none());
        assert!(candidate_from_release(&release("nightly"), "windows", "0.1.1").is_none());
    }

    #[test]
    fn candidate_without_platform_asset_or_checksums_is_handled() {
        let mut no_asset = release("v0.2.0");
        no_asset["assets"]
            .as_array_mut()
            .expect("assets")
            .retain(|asset| asset["name"] != "reims-studio-windows-x64.exe");
        assert!(candidate_from_release(&no_asset, "windows", "0.1.1").is_none());

        // Missing checksums still produce a candidate; the download fails
        // fast instead of streaming an unverifiable binary.
        let mut no_sums = release("v0.2.0");
        no_sums["assets"]
            .as_array_mut()
            .expect("assets")
            .retain(|asset| asset["name"] != "SHA256SUMS");
        let candidate = candidate_from_release(&no_sums, "windows", "0.1.1")
            .expect("candidate without checksums");
        assert_eq!(candidate.checksum_url, None);

        let no_url = serde_json::json!({
            "tag_name": "v0.2.0",
            "assets": [{"name": "reims-studio-windows-x64.exe", "size": 1}]
        });
        assert!(candidate_from_release(&no_url, "windows", "0.1.1").is_none());
    }

    #[test]
    fn parse_latest_release_rejects_oversized_and_invalid_bodies() {
        let found = parse_latest_release(&release("v0.2.0").to_string(), "windows", "0.1.1")
            .expect("valid body")
            .expect("candidate");
        assert_eq!(found.version, "0.2.0");
        assert!(parse_latest_release("not json", "windows", "0.1.1").is_err());
        let oversized = "x".repeat(MAX_RELEASE_BYTES + 1);
        let error =
            parse_latest_release(&oversized, "windows", "0.1.1").expect_err("oversized body");
        assert!(error.contains("too large"), "{error}");
    }

    #[test]
    fn checksum_parse_finds_the_named_line_only() {
        let text = "A".repeat(64)
            + "  reims-studio-windows-x64.exe\n"
            + &"b".repeat(64)
            + " *reims-studio-linux-x64.tar.gz\n"
            + "not-a-digest  reims-studio.exe\n"
            + &"c".repeat(63)
            + "  short.exe\n";
        assert_eq!(
            parse_checksum(&text, "reims-studio-windows-x64.exe").as_deref(),
            Some("a".repeat(64).as_str())
        );
        assert_eq!(
            parse_checksum(&text, "reims-studio-linux-x64.tar.gz").as_deref(),
            Some("b".repeat(64).as_str())
        );
        assert_eq!(parse_checksum(&text, "reims-studio.exe"), None);
        assert_eq!(parse_checksum(&text, "short.exe"), None);
        assert_eq!(parse_checksum(&text, "missing.exe"), None);
        assert_eq!(parse_checksum("", "reims-studio-windows-x64.exe"), None);
    }

    #[test]
    fn check_gating_respects_boot_delay_interval_and_state() {
        let idle = UpdateState::Idle;
        let downloading = UpdateState::Downloading {
            candidate: candidate("0.2.0"),
        };
        let booted = Duration::from_secs(3600);
        // Disabled, pending or mid-download: never due.
        assert!(!should_check(false, None, booted, false, &idle));
        assert!(!should_check(true, None, booted, true, &idle));
        assert!(!should_check(
            true,
            Some(CHECK_INTERVAL),
            booted,
            false,
            &downloading
        ));
        // First check waits for the boot delay.
        assert!(!should_check(
            true,
            None,
            BOOT_CHECK_DELAY - Duration::from_secs(1),
            false,
            &idle
        ));
        assert!(should_check(true, None, BOOT_CHECK_DELAY, false, &idle));
        // Later checks wait a full interval since the previous attempt.
        assert!(!should_check(
            true,
            Some(CHECK_INTERVAL - Duration::from_secs(1)),
            booted,
            false,
            &idle
        ));
        assert!(should_check(
            true,
            Some(CHECK_INTERVAL),
            booted,
            false,
            &idle
        ));
        // A dismissed version stays hidden until a newer one is checked.
        assert!(is_dismissed(&candidate("0.2.0"), Some("0.2.0")));
        assert!(!is_dismissed(&candidate("0.3.0"), Some("0.2.0")));
        assert!(!is_dismissed(&candidate("0.2.0"), None));
    }

    #[test]
    fn ring_fraction_clamps_and_guards_a_zero_total() {
        assert_eq!(ring_fraction(0, 0), 0.0);
        assert_eq!(ring_fraction(5, 0), 0.0);
        assert_eq!(ring_fraction(0, 4), 0.0);
        assert_eq!(ring_fraction(4, 4), 1.0);
        assert_eq!(ring_fraction(9, 4), 1.0);
        assert!((ring_fraction(1, 3) - 1.0 / 3.0).abs() < 0.001);
        assert_eq!(ring_percent(0.0), 0);
        assert_eq!(ring_percent(0.456), 45);
        assert_eq!(ring_percent(1.0), 100);
        assert_eq!(ring_percent(2.5), 100);
        assert_eq!(ring_percent(-1.0), 0);
    }

    #[test]
    fn ema_speed_seeds_then_smooths_towards_each_chunk() {
        // 1024 bytes in 1 s seeds at 1024 B/s.
        assert!((ema_speed_bps(0.0, 1024, Duration::from_secs(1)) - 1024.0).abs() < 0.001);
        // Zero elapsed or an empty chunk keep the previous estimate.
        assert_eq!(ema_speed_bps(500.0, 1024, Duration::ZERO), 500.0);
        assert_eq!(ema_speed_bps(500.0, 0, Duration::from_secs(1)), 500.0);
        assert_eq!(ema_speed_bps(-5.0, 0, Duration::from_secs(1)), 0.0);
        // 2048 B/s sample against a 1024 B/s estimate moves 20% of the gap.
        let smoothed = ema_speed_bps(1024.0, 2048, Duration::from_secs(1));
        assert!(
            (smoothed - (1024.0 * 0.8 + 2048.0 * 0.2)).abs() < 0.001,
            "{smoothed}"
        );
    }

    #[test]
    fn staged_path_appends_new_next_to_the_exe() {
        let staged = staged_path(Path::new("reims-studio.exe"));
        assert!(
            staged.to_string_lossy().ends_with("reims-studio.exe.new"),
            "{staged:?}"
        );
        let nested = staged_path(Path::new("folder/reims-studio"));
        assert!(
            nested.to_string_lossy().ends_with("reims-studio.new"),
            "{nested:?}"
        );
        assert_eq!(
            cache_update_dir(Path::new("root")).join("reims-studio-windows-x64.exe"),
            Path::new("root/cache/update/reims-studio-windows-x64.exe")
        );
    }

    #[test]
    fn windows_script_waits_moves_relaunches_and_self_deletes() {
        let staged = PathBuf::from("C:/Reims/reims-studio.exe.new");
        let exe = PathBuf::from("C:/Reims/reims-studio.exe");
        let script = windows_install_script(4321, &staged, &exe);
        assert!(script.contains("Wait-Process -Id 4321"), "{script}");
        assert!(script.contains("Move-Item -Force -LiteralPath"), "{script}");
        assert!(script.contains("Start-Process -FilePath"), "{script}");
        assert!(script.contains("$PSCommandPath"), "{script}");
        // Apostrophes in paths are doubled for PowerShell single quotes.
        let quoted = ps_quote(Path::new("C:/it's here/app.exe"));
        assert_eq!(quoted, "'C:/it''s here/app.exe'");
    }

    #[test]
    fn linux_script_waits_moves_and_relaunches_detached() {
        let staged = PathBuf::from("/opt/reims/reims-studio.new");
        let exe = PathBuf::from("/opt/reims/reims-studio");
        let script = linux_install_script(987, &staged, &exe);
        assert!(script.contains("kill -0 987"), "{script}");
        assert!(script.contains("mv -f --"), "{script}");
        assert!(script.contains("rm -f -- \"$0\""), "{script}");
        assert!(script.contains("nohup"), "{script}");
        assert_eq!(sh_quote(Path::new("/opt/it's/app")), "'/opt/it'\\''s/app'");
    }

    #[test]
    fn find_update_binary_prefers_the_exact_name_nested_in_the_archive() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let nested = root.join("reims-studio-linux-x64");
        std::fs::create_dir_all(&nested).expect("nested dir");
        std::fs::write(nested.join("README"), b"docs").expect("readme");
        std::fs::write(nested.join("reims-studio"), b"binary").expect("binary");
        std::fs::write(root.join("reims-studio-linux-x64.tar.gz"), b"archive").expect("archive");
        let found = find_update_binary(root).expect("binary in archive");
        assert_eq!(found, nested.join("reims-studio"));
    }

    #[test]
    fn copy_body_counts_bytes_and_honours_cancel() {
        struct CancellingReader<'a> {
            data: &'a [u8],
            cancel: Arc<AtomicBool>,
        }
        impl Read for CancellingReader<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                if self.data.is_empty() {
                    return Ok(0);
                }
                let read = self.data.len().min(buffer.len());
                buffer[..read].copy_from_slice(&self.data[..read]);
                self.data = &self.data[read..];
                self.cancel.store(true, Ordering::Relaxed);
                Ok(read)
            }
        }

        let directory = tempfile::tempdir().expect("temp dir");
        let partial = directory.path().join("update.exe.part");
        let cancel = Arc::new(AtomicBool::new(false));
        let downloaded = Arc::new(AtomicU64::new(0));
        let speed = Arc::new(AtomicU64::new(0));
        let mut file = File::create(&partial).expect("create part");
        let mut reader = CancellingReader {
            data: b"update-bytes",
            cancel: Arc::clone(&cancel),
        };
        let error = copy_update_body(&mut reader, &mut file, &downloaded, &speed, &cancel)
            .expect_err("cancel must stop the copy");
        assert_eq!(error, CANCELLED_MESSAGE);
        drop(file);
        assert_eq!(
            downloaded.load(Ordering::Relaxed),
            b"update-bytes".len() as u64
        );
        assert_eq!(std::fs::read(&partial).expect("read part"), b"update-bytes");
    }

    #[test]
    fn download_without_checksums_fails_before_streaming() {
        let mut unusable = candidate("0.2.0");
        unusable.checksum_url = None;
        let directory = tempfile::tempdir().expect("temp dir");
        let error = download_update(
            &unusable,
            &cache_update_dir(directory.path()),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
        )
        .expect_err("missing checksums must fail");
        assert!(error.contains("SHA256SUMS"), "{error}");
    }
}
