//! Network I/O for autoupdate: fetch the latest release from the GitHub
//! API, stream the platform asset into `cache/update/` and verify it
//! against the release `SHA256SUMS` asset. Runs on blocking threads.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::pure::{ema_speed_bps, parse_checksum, parse_latest_release};
use super::{LATEST_RELEASE_URL, UpdateCandidate};
use crate::error::{AppError, AppResult};

/// Refuse absurdly large checksum files before parsing them.
const MAX_CHECKSUM_BYTES: usize = 64 * 1024;

/// Overall timeout for the release-asset download.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// GitHub rejects API requests without a `User-Agent`; the launcher names
/// itself explicitly on every release request.
const USER_AGENT: &str = "reims-studio";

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

/// Copies a response body into `file` via the shared
/// [`crate::http::copy_body`] loop, additionally publishing the smoothed
/// download speed after every chunk.
pub(super) fn copy_update_body(
    reader: &mut impl Read,
    file: &mut File,
    downloaded: &AtomicU64,
    speed: &AtomicU64,
    cancel: &AtomicBool,
) -> AppResult<()> {
    let mut smoothed = 0.0_f64;
    let mut last = Instant::now();
    crate::http::copy_body(reader, file, downloaded, cancel, |read| {
        smoothed = ema_speed_bps(
            smoothed,
            u64::try_from(read).unwrap_or(u64::MAX),
            last.elapsed(),
        );
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "ema_speed_bps never returns a negative rate (non-negative instant sample or max(0.0) seed); the cast truncates the fractional part of a display-only bps label"
        )]
        let rate_bps = smoothed as u64;
        speed.store(rate_bps, Ordering::Relaxed);
        last = Instant::now();
    })
}

/// Downloads, verifies and keeps the candidate asset under `cache_dir`.
///
/// The checksum asset is fetched first so a release without a usable
/// `SHA256SUMS` entry fails before any large download starts. Progress,
/// total and speed are published through the shared atomics.
pub(crate) fn download_update(
    candidate: &UpdateCandidate,
    cache_dir: &Path,
    downloaded: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
    speed: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
) -> AppResult<PathBuf> {
    let checksum_url = candidate.checksum_url.as_deref().ok_or_else(|| {
        AppError::Task(format!(
            "release {} has no SHA256SUMS asset for this system",
            candidate.version
        ))
    })?;
    let sums = fetch_text(checksum_url, MAX_CHECKSUM_BYTES).map_err(AppError::Task)?;
    let expected = parse_checksum(&sums, &candidate.asset_name).ok_or_else(|| {
        AppError::Task(format!(
            "no SHA256 checksum for {} in the release checksums",
            candidate.asset_name
        ))
    })?;

    std::fs::create_dir_all(cache_dir).map_err(|error| AppError::Task(error.to_string()))?;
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
        .map_err(|error| AppError::Task(format!("download failed: {error}")))?;
    if total.load(Ordering::Relaxed) == 0
        && let Some(length) = response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
    {
        total.store(length, Ordering::Relaxed);
    }
    let mut file = File::create(&partial).map_err(|error| AppError::Task(error.to_string()))?;
    downloaded.store(0, Ordering::Relaxed);
    speed.store(0, Ordering::Relaxed);
    {
        let mut reader = response.body_mut().as_reader();
        copy_update_body(&mut reader, &mut file, &downloaded, &speed, &cancel)?;
    }
    drop(file);

    // Verify the partial file before it lands at the destination: a bad
    // download stays in `.part` instead of replacing the earlier one.
    crate::http::publish_verified(&partial, &destination, |path| {
        reims_engine_mgr::verify_archive(path, &expected)
            .map_err(|error| AppError::Task(format!("update verification failed: {error}")))
    })?;
    Ok(destination)
}
