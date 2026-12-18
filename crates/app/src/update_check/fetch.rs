//! Network I/O for autoupdate: fetch the latest release from the GitHub
//! API, stream the platform asset into `cache/update/` and verify it
//! against the release `SHA256SUMS` asset. Runs on blocking threads.

#[cfg(test)]
use std::fs::File;
#[cfg(test)]
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::pure::{
    MAX_RELEASE_BYTES, ema_speed_bps, parse_checksum, parse_latest_release, parse_releases,
};
use super::{LATEST_RELEASE_URL, RELEASES_URL, UpdateCandidate, UpdateChannel};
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
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|error| format!("download failed: {error}"))?;
    // Bound the read instead of buffering an unbounded body and checking its
    // length afterwards: one extra byte is enough to detect an oversized
    // response without ever holding more than that in memory.
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let text = response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_string()
        .map_err(|error| format!("read failed: {error}"))?;
    if text.len() > max_bytes {
        return Err(String::from("response is too large"));
    }
    Ok(text)
}

/// Fetches the newest release the channel serves and returns its candidate
/// for `os`/`arch`, if it is newer than `current_version`. Runs on a
/// blocking thread: `stable` asks the `latest` endpoint, `alpha`/`dev`
/// filter the recent releases list.
///
/// # Errors
///
/// Returns the network or metadata failure; callers keep the card hidden.
pub(crate) fn fetch_candidate(
    channel: UpdateChannel,
    os: &str,
    arch: &str,
    current_version: &str,
) -> Result<Option<UpdateCandidate>, String> {
    if channel == UpdateChannel::Stable {
        let raw = fetch_text(LATEST_RELEASE_URL, MAX_RELEASE_BYTES)?;
        // `/releases/latest` already excludes prereleases, but a release
        // published by hand without the `--prerelease` flag could still
        // carry a prerelease tag: the stable channel never offers one.
        return Ok(parse_latest_release(&raw, os, arch, current_version)?
            .filter(|candidate| UpdateChannel::Stable.accepts(&candidate.version)));
    }
    let raw = fetch_text(RELEASES_URL, MAX_RELEASE_BYTES)?;
    parse_releases(&raw, channel, os, arch, current_version)
}

/// Copies a response body into `file` via the shared
/// [`crate::http::copy_body`] loop, additionally publishing the smoothed
/// download speed after every chunk. Kept for the unit test in
/// `update_check::tests`; production downloads go through
/// [`crate::http::download_resumable_verified`], which takes the same EMA
/// as its `on_chunk` closure instead.
#[cfg(test)]
pub(super) fn copy_update_body(
    reader: &mut impl Read,
    file: &mut File,
    downloaded: &AtomicU64,
    speed: &AtomicU64,
    cancel: &AtomicBool,
) -> AppResult<()> {
    let mut smoothed = 0.0_f64;
    let mut last = Instant::now();
    crate::http::copy_body(reader, file, downloaded, 0, cancel, |read| {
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
    // The version is the release tag with its leading `v` stripped; the
    // candidate only exists when the tag parsed as a dotted numeric
    // version (see `pure::candidate_from_release`), so it is a safe file
    // name segment. Naming the partial per version keeps a stale partial
    // of another release from being resumed into this one.
    let partial = cache_dir.join(format!(
        "{}.{}.part",
        candidate.asset_name, candidate.version
    ));

    let agent = crate::http::download_agent(DOWNLOAD_TIMEOUT);
    speed.store(0, Ordering::Relaxed);
    let mut smoothed = 0.0_f64;
    let mut last = Instant::now();
    crate::http::download_resumable_verified(
        &agent,
        crate::http::ResumableSpec {
            url: &candidate.asset_url,
            partial: &partial,
            dest: &destination,
            expected_total: candidate.asset_size,
            expected_sha256: &expected,
            user_agent: Some(USER_AGENT),
        },
        &downloaded,
        Some(&total),
        &cancel,
        |read| {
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
        },
        |path| {
            reims_engine_mgr::verify_archive(path, &expected)
                .map_err(|error| AppError::Task(format!("update verification failed: {error}")))
        },
    )?;
    Ok(destination)
}
