//! Network I/O for autoupdate: fetch the latest release from the GitHub
//! API, stream the platform asset into `cache/update/` and verify it
//! against the release `SHA256SUMS` asset. Runs on blocking threads.

#[cfg(test)]
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::pure::{
    MAX_RELEASE_BYTES, ema_speed_bps, parse_checksum, parse_latest_release_with,
    parse_releases_with,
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
    read_text_bounded(response.body_mut().as_reader(), max_bytes)
}

/// Reads at most `max_bytes` of text from `reader`, refusing (instead of
/// truncating) an oversized body. The read stops one byte past the limit, so
/// an oversized response is detected without ever buffering it whole; a read
/// error is reported as such rather than being mistaken for an empty body.
fn read_text_bounded(reader: impl Read, max_bytes: usize) -> Result<String, String> {
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut text = String::new();
    reader
        .take(limit)
        .read_to_string(&mut text)
        .map_err(|error| format!("read failed: {error}"))?;
    if text.len() > max_bytes {
        return Err(String::from("response is too large"));
    }
    Ok(text)
}

/// Candidate the stable channel may offer from a `/releases/latest` body.
///
/// `/releases/latest` already excludes prereleases, but a release published
/// by hand without the `--prerelease` flag could still carry a prerelease
/// tag: stable never offers one.
fn stable_candidate(
    raw: &str,
    os: &str,
    arch: &str,
    current_version: &str,
    appimage: bool,
) -> Result<Option<UpdateCandidate>, String> {
    Ok(
        parse_latest_release_with(raw, os, arch, current_version, appimage)?
            .filter(|candidate| UpdateChannel::Stable.accepts(&candidate.version)),
    )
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
    appimage: bool,
) -> Result<Option<UpdateCandidate>, String> {
    if channel == UpdateChannel::Stable {
        let raw = fetch_text(LATEST_RELEASE_URL, MAX_RELEASE_BYTES)?;
        return stable_candidate(&raw, os, arch, current_version, appimage);
    }
    let raw = fetch_text(RELEASES_URL, MAX_RELEASE_BYTES)?;
    parse_releases_with(&raw, channel, os, arch, current_version, appimage)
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

/// File-name spelling of a release version: every character outside
/// `[0-9A-Za-z.-]` becomes `_`, and an empty result becomes `unknown`. The
/// release tag is remote data and names the partial download, so
/// `1.0.0+../../..` must never contribute a path separator.
fn version_file_segment(version: &str) -> String {
    let segment: String = version
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-') {
                character
            } else {
                '_'
            }
        })
        .collect();
    if segment.is_empty() {
        String::from("unknown")
    } else {
        segment
    }
}

/// Joins one plain file name under `cache_dir`, refusing anything that is
/// not exactly one normal path component (a separator, `..`, a drive
/// prefix): the joined path then cannot leave the cache directory.
fn checked_cache_path(cache_dir: &Path, name: &str) -> AppResult<PathBuf> {
    let single = matches!(
        Path::new(name).components().collect::<Vec<_>>().as_slice(),
        [std::path::Component::Normal(_)]
    );
    if !single {
        return Err(AppError::Task(format!(
            "refusing a cache file name that is not one plain component: {name}"
        )));
    }
    Ok(cache_dir.join(name))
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
    let destination = checked_cache_path(cache_dir, &candidate.asset_name)?;
    // The version is the release tag with its leading `v` stripped, but the
    // tag is remote data: it is sanitized to a file-name segment (and the
    // join re-checked) so a crafted tag cannot write outside the cache.
    // Naming the partial per version keeps a stale partial of another
    // release from being resumed into this one.
    let partial = checked_cache_path(
        cache_dir,
        &format!(
            "{}.{}.part",
            candidate.asset_name,
            version_file_segment(&candidate.version)
        ),
    )?;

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

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};
    use std::path::Path;

    use super::{checked_cache_path, read_text_bounded, stable_candidate, version_file_segment};
    use crate::update_check::pure::parse_latest_release;

    fn release(tag: &str) -> String {
        serde_json::json!({
            "tag_name": tag,
            "assets": [
                {
                    "name": "reims-studio-windows-x64.exe",
                    "browser_download_url": "https://example.invalid/app.exe",
                    "size": 1
                },
                {
                    "name": "SHA256SUMS",
                    "browser_download_url": "https://example.invalid/SHA256SUMS",
                    "size": 2
                }
            ]
        })
        .to_string()
    }

    /// `/releases/latest` normally hides prereleases, but a hand-published
    /// release can still carry a prerelease tag; stable must filter it even
    /// though the plain parser would accept it.
    #[test]
    fn the_stable_channel_never_offers_a_prerelease_tag() {
        let prerelease = release("v0.7.0-alpha.1");
        assert!(
            parse_latest_release(&prerelease, "windows", "x86_64", "0.6.0")
                .expect("valid body")
                .is_some(),
            "the parser alone accepts a prerelease tag"
        );
        assert_eq!(
            stable_candidate(&prerelease, "windows", "x86_64", "0.6.0", false),
            Ok(None),
            "stable filters it out"
        );

        let stable = release("v0.7.0");
        assert_eq!(
            stable_candidate(&stable, "windows", "x86_64", "0.6.0", false)
                .expect("valid body")
                .map(|candidate| candidate.version),
            Some(String::from("0.7.0"))
        );
    }

    /// A body one byte over the limit is refused, and the read stops at the
    /// limit: the reader's later error is never reached.
    #[test]
    fn an_oversized_body_is_refused_after_one_byte_over_the_limit() {
        assert_eq!(
            read_text_bounded(Cursor::new(b"1234"), 4).expect("exact limit fits"),
            "1234"
        );
        let error = read_text_bounded(Cursor::new(b"12345"), 4).expect_err("one over is refused");
        assert!(error.contains("too large"), "{error}");

        struct ExplodingAfter {
            remaining: usize,
        }
        impl Read for ExplodingAfter {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.remaining == 0 {
                    return Err(std::io::Error::other("read past the limit"));
                }
                let take = self.remaining.min(buf.len());
                buf[..take].fill(b'x');
                self.remaining -= take;
                Ok(take)
            }
        }
        let error = read_text_bounded(ExplodingAfter { remaining: 5 }, 4)
            .expect_err("oversized before the reader's error");
        assert!(error.contains("too large"), "{error}");
    }

    /// A failed read surfaces as a read error, not as an empty (valid) body.
    #[test]
    fn a_failed_read_is_reported_not_mistaken_for_an_empty_body() {
        struct Failing;
        impl Read for Failing {
            fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("connection dropped"))
            }
        }
        let error = read_text_bounded(Failing, 16).expect_err("read failure");
        assert!(error.contains("read failed"), "{error}");
        assert!(error.contains("connection dropped"), "{error}");
    }

    /// The release tag is remote data: a build-metadata suffix full of
    /// `../` must stay inside the cache directory as one file-name
    /// segment, and a name that is not one plain component is refused.
    #[test]
    fn a_release_version_cannot_escape_the_cache_directory() {
        let cache = Path::new("cache").join("update");
        let hostile = "1.0.0+../../../../settings.toml";
        let segment = version_file_segment(hostile);
        assert!(!segment.contains(['/', '\\']), "{segment}");
        let partial = checked_cache_path(&cache, &format!("asset.exe.{segment}.part"))
            .expect("the sanitized name is one component");
        assert_eq!(partial.parent(), Some(cache.as_path()));
        assert!(partial.starts_with(&cache));

        for name in ["../escape", "a/b", "..", ".", ""] {
            assert!(
                checked_cache_path(&cache, name).is_err(),
                "{name:?} must not be joined under the cache"
            );
        }
        // Only Windows reads a backslash as a separator or a drive prefix.
        #[cfg(windows)]
        for name in ["a\\b", "C:escape"] {
            assert!(
                checked_cache_path(&cache, name).is_err(),
                "{name:?} must not be joined under the cache"
            );
        }
        #[cfg(not(windows))]
        assert_eq!(
            checked_cache_path(&cache, "a\\b").expect("a backslash is a plain byte off Windows"),
            cache.join("a\\b")
        );
        assert_eq!(version_file_segment(""), "unknown");
        assert_eq!(version_file_segment("0.7.0-alpha.1"), "0.7.0-alpha.1");
    }
}
