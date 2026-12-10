//! Shared HTTP client policy for release downloads.
//!
//! Every request is HTTPS-only and bounded by one overall timeout. A failed
//! index fetch is retried a few times because the catalog task runs in the
//! background and a transient network error should not empty the picker.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

/// Builds the HTTPS-only client used by the catalog and archive downloads.
pub(crate) fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .https_only(true)
        .build()
        .into()
}

/// Builds the HTTPS-only client for resumable release downloads.
///
/// Unlike [`agent`], HTTP error statuses are returned as responses instead of
/// `Err(StatusCode)`: a resume attempt needs to see `416 Range Not
/// Satisfiable` (and its `Content-Range: bytes */total` header) itself.
/// `timeout_per_read` bounds a stalled stream without letting the overall
/// timeout expire on a long but healthy download.
pub(crate) fn download_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .timeout_per_read(Some(Duration::from_secs(45)))
        .https_only(true)
        .http_status_as_error(false)
        .build()
        .into()
}

/// Builds the client for the in-process guest bridge on loopback.
///
/// Release downloads are HTTPS-only; the bridge is a local HTTP service and
/// must not inherit that policy.
pub(crate) fn loopback_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .https_only(false)
        .build()
        .into()
}

/// Error text used when a body grows past the size the caller expected.
/// Shared between [`copy_body`]'s per-chunk guard and the resumable
/// downloader's `Content-Length` preflight so the caller can tell an
/// oversize body (discard the partial) from a transient read failure
/// (resume it) by the exact message.
const DOWNLOAD_EXCEEDS_SIZE: &str = "download failed: body exceeds expected size";

/// Copies a response body into `file`, updating `downloaded` as bytes arrive
/// and honouring `cancel` between chunks. `on_chunk` runs after each chunk
/// (for example to publish a smoothed download speed). Bytes already written
/// stay in the partial file when the caller cancels, so a retry never has to
/// guess how much of a truncated archive is present.
///
/// `max_total` is the expected size of the whole file (`downloaded` starts
/// at the resumed offset); `0` means unknown. A chunk that would push
/// `downloaded` past `max_total` is refused before it is written.
///
/// # Errors
/// Returns [`AppError::Cancelled`] on cancel, or a read/write failure.
pub(crate) fn copy_body(
    reader: &mut impl Read,
    file: &mut File,
    downloaded: &AtomicU64,
    max_total: u64,
    cancel: &AtomicBool,
    mut on_chunk: impl FnMut(usize),
) -> AppResult<()> {
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::Cancelled);
        }
        let read = reader
            .read(&mut buffer)
            .map_err(|error| AppError::Task(format!("download read failed: {error}")))?;
        if read == 0 {
            return Ok(());
        }
        if max_total > 0 {
            let chunk = u64::try_from(read).unwrap_or(u64::MAX);
            if downloaded.load(Ordering::Relaxed).saturating_add(chunk) > max_total {
                return Err(AppError::Task(String::from(DOWNLOAD_EXCEEDS_SIZE)));
            }
        }
        file.write_all(&buffer[..read])
            .map_err(|error| AppError::Task(format!("download write failed: {error}")))?;
        downloaded.fetch_add(u64::try_from(read).unwrap_or(u64::MAX), Ordering::Relaxed);
        on_chunk(read);
    }
}

/// Fetches `url` as UTF-8 text, retrying transient failures.
///
/// # Errors
///
/// Returns the last network or body-read failure after the retries.
pub(crate) fn get_with_retry(url: &str, timeout: Duration) -> AppResult<String> {
    let agent = agent(timeout);
    let mut failure = String::new();
    for attempt in 0..3 {
        match agent.get(url).call() {
            Ok(mut response) => match response.body_mut().read_to_string() {
                Ok(text) => return Ok(text),
                Err(error) => failure = format!("read failed: {error}"),
            },
            Err(error) => failure = format!("download failed: {error}"),
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(500 * (attempt + 1)));
        }
    }
    Err(AppError::Task(failure))
}

/// Verifies `partial` and, only on success, publishes it at `dest`.
///
/// `verify` runs on the partial file before anything touches `dest`: a
/// failed verification leaves the partial file in place (matching the
/// catalog installer's cleanup, so a bad download never lands at the
/// destination) and returns the verification error unchanged. On success
/// any existing destination is removed first — `rename` cannot overwrite
/// on Windows — and the partial file is renamed into place.
///
/// # Errors
///
/// Returns the `verify` failure, or the rename failure.
pub(crate) fn publish_verified(
    partial: &Path,
    dest: &Path,
    verify: impl FnOnce(&Path) -> AppResult<()>,
) -> AppResult<()> {
    verify(partial)?;
    // Replacing an earlier download: rename cannot overwrite on Windows.
    let _ = std::fs::remove_file(dest);
    std::fs::rename(partial, dest)?;
    Ok(())
}

/// A parsed `Content-Range` header: either a byte range (`206`, and the
/// range a server claims to have sent) or the unsatisfied form a `416`
/// carries (`bytes */total`, where the total is the complete length when
/// the server knows it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContentRange {
    /// `bytes <start>-<end>/<total|*>` with `end` inclusive.
    Bytes {
        /// First byte index sent.
        start: u64,
        /// Last byte index sent (inclusive).
        end: u64,
        /// Complete length, or `None` for `*`.
        total: Option<u64>,
    },
    /// `bytes */<total|*>`.
    Unsatisfied {
        /// Complete length, or `None` for `*`.
        total: Option<u64>,
    },
}

/// Parses a `Content-Range` header value.
///
/// Rejects anything that is not exactly `bytes <start>-<end>/<total|*>` or
/// `bytes */<total|*>` with plain decimal numbers: empty or non-digit
/// parts, `end < start`, a known `total` no larger than `end` (the last
/// byte would lie outside the representation), and numbers that overflow
/// `u64` all return `None`.
pub(crate) fn parse_content_range(value: &str) -> Option<ContentRange> {
    let value = value.trim();
    let (unit, rest) = value.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (range, total_raw) = rest.trim().split_once('/')?;
    if total_raw.contains('/') {
        return None;
    }
    let total_raw = total_raw.trim();
    let total = if total_raw == "*" {
        None
    } else {
        Some(parse_decimal(total_raw)?)
    };
    let range = range.trim();
    if range == "*" {
        return Some(ContentRange::Unsatisfied { total });
    }
    let (start_raw, end_raw) = range.split_once('-')?;
    if end_raw.contains('-') {
        return None;
    }
    let start = parse_decimal(start_raw.trim())?;
    let end = parse_decimal(end_raw.trim())?;
    if end < start || total.is_some_and(|total| total <= end) {
        return None;
    }
    Some(ContentRange::Bytes { start, end, total })
}

/// Parses a non-empty string of ASCII digits as `u64` (overflow is `None`).
fn parse_decimal(raw: &str) -> Option<u64> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

/// Sidecar describing the `.part` file it sits beside: which URL and
/// checksum the partial bytes belong to, and the expected total size
/// (`0` when neither the caller nor the server named one). A later
/// invocation only resumes bytes whose sidecar still matches its own
/// request; anything else is foreign and is discarded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ResumeMeta {
    /// Download URL the partial belongs to.
    pub(crate) url: String,
    /// Expected SHA-256 (compared case-insensitively).
    pub(crate) sha256: String,
    /// Expected total size, or `0` when unknown.
    pub(crate) total: u64,
}

/// Path of the `.part` sidecar: `….part` + `meta` is `….part.meta`.
fn resume_meta_path(partial: &Path) -> PathBuf {
    crate::fsutil::sibling_path(partial, "meta")
}

/// Reads the sidecar for `partial`, refusing absurdly large files: a
/// missing, oversized or unparseable sidecar reads as `None` (the partial
/// is then treated as foreign).
fn read_resume_meta(partial: &Path) -> Option<ResumeMeta> {
    const MAX_META_BYTES: u64 = 16 * 1024;
    let mut file = File::open(resume_meta_path(partial)).ok()?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(MAX_META_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_META_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// Writes the sidecar atomically (see [`crate::fsutil::write_atomic`]).
///
/// # Errors
/// Returns the atomic-write failure.
fn write_resume_meta(partial: &Path, meta: &ResumeMeta) -> AppResult<()> {
    let bytes = serde_json::to_vec(meta)?;
    crate::fsutil::write_atomic(&resume_meta_path(partial), &bytes).map_err(AppError::io)
}

/// Writes the sidecar for `spec` unless a valid one is already on disk
/// (a resumed partial keeps its sidecar; only a fresh start writes one,
/// always before the partial is truncated or streamed into).
///
/// # Errors
/// Returns the atomic-write failure.
fn ensure_resume_meta(
    partial: &Path,
    spec: &ResumableSpec<'_>,
    effective_total: u64,
    meta_valid: &mut bool,
) -> AppResult<()> {
    if *meta_valid {
        return Ok(());
    }
    let meta = ResumeMeta {
        url: spec.url.to_owned(),
        sha256: spec.expected_sha256.to_ascii_lowercase(),
        total: effective_total,
    };
    write_resume_meta(partial, &meta)?;
    *meta_valid = true;
    Ok(())
}

/// Removes the sidecar, best-effort.
fn remove_resume_meta(partial: &Path) {
    let _ = std::fs::remove_file(resume_meta_path(partial));
}

/// Deletes the partial file and its sidecar, best-effort. Callers must
/// have dropped any open handle to the partial first.
fn discard_partial(partial: &Path) {
    let _ = std::fs::remove_file(partial);
    remove_resume_meta(partial);
}

/// Size of the partial file, or `0` when it is missing.
fn partial_size(partial: &Path) -> u64 {
    std::fs::metadata(partial).map_or(0, |metadata| metadata.len())
}

/// Whether `error` is the oversize refusal from [`copy_body`].
fn is_exceeds_size(error: &AppError) -> bool {
    matches!(error, AppError::Task(text) if text == DOWNLOAD_EXCEEDS_SIZE)
}

/// One resumable download: where to fetch, where the partial and final
/// files live, and what the caller already knows about the payload.
pub(crate) struct ResumableSpec<'a> {
    /// Source URL.
    pub(crate) url: &'a str,
    /// Partial-download path (`….part`).
    pub(crate) partial: &'a Path,
    /// Published destination (replaced only after verification).
    pub(crate) dest: &'a Path,
    /// Expected total size, `0` when unknown.
    pub(crate) expected_total: u64,
    /// Expected SHA-256 the `verify` closure checks against.
    pub(crate) expected_sha256: &'a str,
    /// `User-Agent` to send, when the endpoint requires one.
    pub(crate) user_agent: Option<&'a str>,
}

/// Downloads `spec.url` into `spec.partial`, resuming a validated partial
/// after an interruption, then verifies and publishes it at `spec.dest`;
/// the sidecar ([`ResumeMeta`]) is removed on publish.
///
/// State machine, per invocation:
///
/// - Preflight: a partial whose sidecar is missing or disagrees on URL,
///   SHA-256 or total with `spec` is foreign and discarded; a partial
///   larger than the effective total (caller total, else sidecar total)
///   is discarded; a complete partial with a valid sidecar skips HTTP
///   and goes straight to verification. `downloaded` is seeded with the
///   surviving partial size and `total` (when given) with the effective
///   total.
/// - Requests carry `Range: bytes=<have>-` when resuming and
///   `Accept-Encoding: identity`. A `206` is appended only when its
///   `Content-Range` (when present) starts at `<have>`, agrees with the
///   known total, and spans exactly `Content-Length`; a mismatch
///   discards the partial and retries once from scratch. A `200` truncates
///   and restarts (the server ignored the range). A `416` whose total is
///   the partial size goes to verification; any other `416` discards and
///   retries once from scratch, and a repeated `416` is an error. Other
///   4xx/5xx statuses are `download failed: http status: <code>` errors.
/// - Transient failures (no HTTP status, a cut stream) retry up to three
///   HTTP attempts with `500ms * attempt` backoff, re-stating the partial
///   before each attempt; the partial and sidecar survive them and a
///   cancel. A body that exceeds the known total discards the partial.
/// - After a complete stream the file is synced once, verified via
///   `verify`, and published through [`publish_verified`]. A verification
///   failure always discards partial + sidecar; when this invocation
///   resumed bytes (or took the complete-partial shortcut) and no fresh
///   restart has happened yet, one full fresh download follows, otherwise
///   the verification error is returned unchanged.
///
/// # Errors
/// Returns [`AppError::Cancelled`] on cancel (partial and sidecar kept),
/// a `download failed: http status: <code>` task error for HTTP failures,
/// the oversize refusal, or the `verify` failure after a non-resumed
/// download.
#[expect(
    clippy::cognitive_complexity,
    reason = "one resumable-download state machine; its counters (transient attempts, the single fresh restart) and the have/meta/total invariants are inseparable across the response branches"
)]
pub(crate) fn download_resumable_verified(
    agent: &ureq::Agent,
    spec: ResumableSpec<'_>,
    downloaded: &AtomicU64,
    total: Option<&AtomicU64>,
    cancel: &AtomicBool,
    mut on_chunk: impl FnMut(usize),
    verify: impl Fn(&Path) -> AppResult<()>,
) -> AppResult<()> {
    let partial = spec.partial;
    let dest = spec.dest;
    if cancel.load(Ordering::Relaxed) {
        return Err(AppError::Cancelled);
    }

    // Preflight: only a partial whose sidecar matches this exact request
    // (URL, checksum, compatible total) may be resumed.
    let mut have = partial_size(partial);
    let meta = read_resume_meta(partial);
    let meta_matches = meta.as_ref().is_some_and(|stored| {
        stored.url == spec.url
            && stored.sha256.eq_ignore_ascii_case(spec.expected_sha256)
            && !(spec.expected_total > 0 && stored.total > 0 && stored.total != spec.expected_total)
    });
    let mut effective_total = if spec.expected_total > 0 {
        spec.expected_total
    } else if meta_matches {
        meta.as_ref().map_or(0, |stored| stored.total)
    } else {
        0
    };
    let mut meta_valid = meta_matches;
    if have > 0 && !meta_matches {
        discard_partial(partial);
        have = 0;
        meta_valid = false;
    }
    if effective_total > 0 && have > effective_total {
        discard_partial(partial);
        have = 0;
        meta_valid = false;
    }
    let resumed = have > 0;
    downloaded.store(have, Ordering::Relaxed);
    if let Some(total) = total {
        total.store(effective_total, Ordering::Relaxed);
    }
    let mut transient_attempts = 0_usize;
    let mut fresh_restart_done = false;

    // Complete-partial shortcut: no HTTP at all, straight to verification.
    if resumed && effective_total > 0 && have == effective_total && meta_valid {
        match publish_verified(partial, dest, |path| verify(path)) {
            Ok(()) => {
                remove_resume_meta(partial);
                return Ok(());
            }
            Err(_) => {
                // The verification error is superseded by the fresh download.
                discard_partial(partial);
                meta_valid = false;
                fresh_restart_done = true;
                downloaded.store(0, Ordering::Relaxed);
            }
        }
    }

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::Cancelled);
        }
        have = partial_size(partial);
        if have > 0 && !meta_valid {
            discard_partial(partial);
            have = 0;
        }
        downloaded.store(have, Ordering::Relaxed);
        if effective_total > 0
            && let Some(total) = total
        {
            total.store(effective_total, Ordering::Relaxed);
        }

        let mut request = agent.get(spec.url).header("Accept-Encoding", "identity");
        if let Some(user_agent) = spec.user_agent {
            request = request.header("User-Agent", user_agent);
        }
        if have > 0 {
            request = request.header("Range", format!("bytes={have}-"));
        }
        let mut response = match request.call() {
            Ok(response) => response,
            Err(ureq::Error::StatusCode(code)) => {
                return Err(AppError::Task(format!(
                    "download failed: http status: {code}"
                )));
            }
            Err(error) => {
                transient_attempts += 1;
                if transient_attempts >= 3 {
                    return Err(AppError::Task(format!("download failed: {error}")));
                }
                std::thread::sleep(Duration::from_millis(
                    500 * u64::try_from(transient_attempts).unwrap_or(3),
                ));
                continue;
            }
        };
        let status = response.status().as_u16();
        let content_length = response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok());
        let content_range_raw = response
            .headers()
            .get("content-range")
            .and_then(|value| value.to_str().ok())
            .map(ToOwned::to_owned);

        let enter_verify;
        match status {
            200 => {
                if effective_total > 0
                    && content_length.is_some_and(|length| length > effective_total)
                {
                    discard_partial(partial);
                    return Err(AppError::Task(String::from(DOWNLOAD_EXCEEDS_SIZE)));
                }
                if effective_total == 0
                    && let Some(length) = content_length
                {
                    effective_total = length;
                }
                if effective_total > 0
                    && let Some(total) = total
                {
                    total.store(effective_total, Ordering::Relaxed);
                }
                ensure_resume_meta(partial, &spec, effective_total, &mut meta_valid)?;
                let result = {
                    let mut file = match OpenOptions::new()
                        .write(true)
                        .create(true)
                        .truncate(true)
                        .open(partial)
                    {
                        Ok(file) => file,
                        Err(error) => return Err(AppError::Task(error.to_string())),
                    };
                    downloaded.store(0, Ordering::Relaxed);
                    let mut reader = response.body_mut().as_reader();
                    let copied = copy_body(
                        &mut reader,
                        &mut file,
                        downloaded,
                        effective_total,
                        cancel,
                        &mut on_chunk,
                    );
                    match copied {
                        Ok(()) => file
                            .sync_all()
                            .map_err(|error| AppError::Task(error.to_string())),
                        Err(error) => Err(error),
                    }
                };
                match result {
                    Ok(()) => enter_verify = true,
                    Err(error) if matches!(error, AppError::Cancelled) => return Err(error),
                    Err(error) if is_exceeds_size(&error) => {
                        discard_partial(partial);
                        return Err(error);
                    }
                    Err(error) => {
                        transient_attempts += 1;
                        if transient_attempts >= 3 {
                            return Err(error);
                        }
                        std::thread::sleep(Duration::from_millis(
                            500 * u64::try_from(transient_attempts).unwrap_or(3),
                        ));
                        continue;
                    }
                }
            }
            206 => {
                let known_total = effective_total;
                let mut range_total = None;
                let mut mismatch = false;
                if content_range_raw.is_some() {
                    match content_range_raw.as_deref().and_then(parse_content_range) {
                        Some(ContentRange::Bytes {
                            start,
                            end,
                            total: claimed_total,
                        }) => {
                            range_total = claimed_total;
                            let span = end
                                .checked_sub(start)
                                .and_then(|delta| delta.checked_add(1));
                            if start != have
                                || (known_total > 0
                                    && claimed_total.is_some_and(|claimed| claimed != known_total))
                                || content_length.is_some_and(|length| Some(length) != span)
                            {
                                mismatch = true;
                            }
                        }
                        _ => mismatch = true,
                    }
                }
                if mismatch {
                    discard_partial(partial);
                    meta_valid = false;
                    downloaded.store(0, Ordering::Relaxed);
                    if !fresh_restart_done {
                        fresh_restart_done = true;
                        continue;
                    }
                    return Err(AppError::Task(String::from(
                        "download failed: invalid Content-Range",
                    )));
                }
                if effective_total > 0
                    && content_length
                        .is_some_and(|length| have.saturating_add(length) > effective_total)
                {
                    discard_partial(partial);
                    return Err(AppError::Task(String::from(DOWNLOAD_EXCEEDS_SIZE)));
                }
                if effective_total == 0 {
                    effective_total = range_total
                        .or_else(|| content_length.map(|length| have.saturating_add(length)))
                        .unwrap_or(0);
                }
                if effective_total > 0
                    && let Some(total) = total
                {
                    total.store(effective_total, Ordering::Relaxed);
                }
                ensure_resume_meta(partial, &spec, effective_total, &mut meta_valid)?;
                let result = {
                    let mut file = match OpenOptions::new().create(true).append(true).open(partial)
                    {
                        Ok(file) => file,
                        Err(error) => return Err(AppError::Task(error.to_string())),
                    };
                    let mut reader = response.body_mut().as_reader();
                    let copied = copy_body(
                        &mut reader,
                        &mut file,
                        downloaded,
                        effective_total,
                        cancel,
                        &mut on_chunk,
                    );
                    match copied {
                        Ok(()) => file
                            .sync_all()
                            .map_err(|error| AppError::Task(error.to_string())),
                        Err(error) => Err(error),
                    }
                };
                match result {
                    Ok(()) => enter_verify = true,
                    Err(error) if matches!(error, AppError::Cancelled) => return Err(error),
                    Err(error) if is_exceeds_size(&error) => {
                        discard_partial(partial);
                        return Err(error);
                    }
                    Err(error) => {
                        transient_attempts += 1;
                        if transient_attempts >= 3 {
                            return Err(error);
                        }
                        std::thread::sleep(Duration::from_millis(
                            500 * u64::try_from(transient_attempts).unwrap_or(3),
                        ));
                        continue;
                    }
                }
            }
            416 => {
                let range_total = match content_range_raw.as_deref().and_then(parse_content_range) {
                    Some(ContentRange::Unsatisfied { total }) => total,
                    _ => None,
                };
                if (effective_total > 0 && have == effective_total)
                    || range_total.is_some_and(|claimed| claimed == have)
                {
                    if effective_total == 0
                        && let Some(claimed) = range_total
                    {
                        effective_total = claimed;
                        if let Some(total) = total {
                            total.store(claimed, Ordering::Relaxed);
                        }
                    }
                    enter_verify = true;
                } else {
                    discard_partial(partial);
                    meta_valid = false;
                    downloaded.store(0, Ordering::Relaxed);
                    if !fresh_restart_done {
                        fresh_restart_done = true;
                        continue;
                    }
                    return Err(AppError::Task(String::from(
                        "download failed: http status: 416",
                    )));
                }
            }
            _ => {
                return Err(AppError::Task(format!(
                    "download failed: http status: {status}"
                )));
            }
        }

        if enter_verify {
            match publish_verified(partial, dest, |path| verify(path)) {
                Ok(()) => {
                    remove_resume_meta(partial);
                    return Ok(());
                }
                Err(error) => {
                    discard_partial(partial);
                    meta_valid = false;
                    if resumed && !fresh_restart_done {
                        fresh_restart_done = true;
                        downloaded.store(0, Ordering::Relaxed);
                        continue;
                    }
                    return Err(error);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ContentRange, ResumableSpec, ResumeMeta, copy_body, download_resumable_verified,
        parse_content_range, publish_verified, resume_meta_path, write_resume_meta,
    };
    use crate::error::{AppError, AppResult};
    use std::io::{Cursor, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// One request recorded by the fake download server.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct RecordedRequest {
        path: String,
        range: Option<String>,
        user_agent: Option<String>,
        head: String,
    }

    /// Fake loopback HTTP server: reads one request head per connection,
    /// records it, and lets the test's handler write the raw response
    /// (always `Connection: close`, so no pooled dead sockets).
    struct FakeServer {
        url: String,
        requests: Arc<Mutex<Vec<RecordedRequest>>>,
        done: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl FakeServer {
        fn snapshot(&self) -> Vec<RecordedRequest> {
            self.requests.lock().expect("requests lock").clone()
        }

        fn finish(mut self) -> Vec<RecordedRequest> {
            self.done.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                handle.join().expect("fake server thread");
            }
            self.snapshot()
        }
    }

    impl Drop for FakeServer {
        fn drop(&mut self) {
            self.done.store(true, Ordering::Relaxed);
        }
    }

    fn start_server<F>(mut handler: F) -> FakeServer
    where
        F: FnMut(&RecordedRequest, usize, &str, &mut TcpStream) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("fake server listener");
        let address = listener.local_addr().expect("fake server address");
        let base = format!("http://{address}");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(AtomicBool::new(false));
        let server_requests = Arc::clone(&requests);
        let server_done = Arc::clone(&done);
        let server_base = base.clone();
        let handle = std::thread::spawn(move || {
            while !server_done.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).expect("blocking stream");
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .expect("read timeout");
                        let mut buffered: Vec<u8> = Vec::new();
                        let mut chunk = [0_u8; 1024];
                        let head_end = loop {
                            if let Some(at) =
                                buffered.windows(4).position(|window| window == b"\r\n\r\n")
                            {
                                break Some(at + 4);
                            }
                            match stream.read(&mut chunk) {
                                Ok(0) => break None,
                                Ok(read) => buffered.extend_from_slice(&chunk[..read]),
                                Err(error)
                                    if matches!(
                                        error.kind(),
                                        std::io::ErrorKind::WouldBlock
                                            | std::io::ErrorKind::TimedOut
                                    ) =>
                                {
                                    if server_done.load(Ordering::Relaxed) {
                                        break None;
                                    }
                                }
                                Err(_) => break None,
                            }
                        };
                        let Some(head_end) = head_end else {
                            continue;
                        };
                        let head = String::from_utf8_lossy(&buffered[..head_end]).into_owned();
                        let path = head
                            .lines()
                            .next()
                            .unwrap_or_default()
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or_default()
                            .to_owned();
                        let recorded = RecordedRequest {
                            path,
                            range: header_value(&head, "range"),
                            user_agent: header_value(&head, "user-agent"),
                            head,
                        };
                        let index = {
                            let mut locked = server_requests.lock().expect("requests lock");
                            let index = locked.len();
                            locked.push(recorded.clone());
                            index
                        };
                        handler(&recorded, index, &server_base, &mut stream);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("fake server accept failed: {error}"),
                }
            }
        });
        FakeServer {
            url: format!("{base}/file"),
            requests,
            done,
            handle: Some(handle),
        }
    }

    fn header_value(head: &str, name: &str) -> Option<String> {
        head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    }

    fn range_start(recorded: &RecordedRequest) -> Option<u64> {
        recorded
            .range
            .as_deref()
            .and_then(|value| value.strip_prefix("bytes="))
            .and_then(|value| value.strip_suffix('-'))
            .and_then(|value| value.parse().ok())
    }

    fn response_head(status: &str, declared_len: usize, extra: &[(&str, &str)]) -> String {
        let mut head =
            format!("HTTP/1.1 {status}\r\nContent-Length: {declared_len}\r\nConnection: close\r\n");
        for (name, value) in extra {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        head
    }

    fn write_response(stream: &mut TcpStream, status: &str, extra: &[(&str, &str)], body: &[u8]) {
        let head = response_head(status, body.len(), extra);
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }

    /// Announces `declared_len` bytes but sends only `partial`, then the
    /// handler returning closes the socket: the client sees a cut body.
    fn write_truncated(
        stream: &mut TcpStream,
        status: &str,
        extra: &[(&str, &str)],
        declared_len: usize,
        partial: &[u8],
    ) {
        let head = response_head(status, declared_len, extra);
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(partial);
        let _ = stream.flush();
    }

    /// Range-aware responder: `206` for a satisfiable `Range`, `416`
    /// (with `bytes */total`) past the end, `200` without one.
    fn respond_range_aware(stream: &mut TcpStream, recorded: &RecordedRequest, body: &[u8]) {
        match range_start(recorded) {
            Some(start) if usize::try_from(start).unwrap_or(usize::MAX) >= body.len() => {
                let claimed = format!("bytes */{}", body.len());
                write_response(
                    stream,
                    "416 Range Not Satisfiable",
                    &[("Content-Range", claimed.as_str())],
                    &[],
                );
            }
            Some(start) => {
                let start = usize::try_from(start).unwrap_or(usize::MAX);
                let claimed = format!("bytes {start}-{}/{}", body.len() - 1, body.len());
                write_response(
                    stream,
                    "206 Partial Content",
                    &[("Content-Range", claimed.as_str())],
                    &body[start..],
                );
            }
            None => write_response(stream, "200 OK", &[], body),
        }
    }

    fn loopback_download_agent() -> ureq::Agent {
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .timeout_per_read(Some(Duration::from_secs(5)))
            .https_only(false)
            .http_status_as_error(false)
            .build()
            .into()
    }

    fn run_download(
        spec: ResumableSpec<'_>,
        downloaded: &AtomicU64,
        total: Option<&AtomicU64>,
        cancel: &AtomicBool,
        mut on_chunk: impl FnMut(usize),
        sha: &str,
    ) -> AppResult<()> {
        let agent = loopback_download_agent();
        download_resumable_verified(
            &agent,
            spec,
            downloaded,
            total,
            cancel,
            &mut on_chunk,
            |path| {
                reims_engine_mgr::verify_archive(path, sha)
                    .map_err(|error| AppError::Task(error.to_string()))
            },
        )
    }

    fn test_spec<'a>(
        url: &'a str,
        partial: &'a Path,
        dest: &'a Path,
        sha: &'a str,
        total: u64,
        user_agent: Option<&'a str>,
    ) -> ResumableSpec<'a> {
        ResumableSpec {
            url,
            partial,
            dest,
            expected_total: total,
            expected_sha256: sha,
            user_agent,
        }
    }

    fn test_paths(directory: &Path) -> (PathBuf, PathBuf) {
        (
            directory.join("asset.bin.part"),
            directory.join("asset.bin"),
        )
    }

    fn test_body(len: usize) -> Vec<u8> {
        (0..len)
            .map(|index| u8::try_from((index * 31 + 7) % 251).unwrap_or(0))
            .collect()
    }

    fn len_u64(bytes: &[u8]) -> u64 {
        u64::try_from(bytes.len()).unwrap_or(0)
    }

    fn seed_meta(partial: &Path, url: &str, sha: &str, total: u64) {
        write_resume_meta(
            partial,
            &ResumeMeta {
                url: url.to_owned(),
                sha256: sha.to_owned(),
                total,
            },
        )
        .expect("seed meta");
    }

    #[test]
    fn publish_verified_moves_a_verified_partial_into_place() {
        let directory = tempfile::tempdir().expect("temp dir");
        let partial = directory.path().join("a.tar.zst.part");
        let dest = directory.path().join("a.tar.zst");
        std::fs::write(&partial, b"archive").expect("write partial");
        std::fs::write(&dest, b"stale").expect("write stale dest");

        publish_verified(&partial, &dest, |path| {
            assert_eq!(std::fs::read(path).expect("read partial"), b"archive");
            Ok(())
        })
        .expect("publish verified partial");

        assert_eq!(std::fs::read(&dest).expect("read dest"), b"archive");
        assert!(!partial.exists(), "partial was renamed away");
    }

    #[test]
    fn publish_verified_failure_leaves_dest_and_partial_untouched() {
        let directory = tempfile::tempdir().expect("temp dir");
        let partial = directory.path().join("a.tar.zst.part");
        let dest = directory.path().join("a.tar.zst");
        std::fs::write(&partial, b"corrupt").expect("write partial");
        std::fs::write(&dest, b"previous good").expect("write dest");

        let error = publish_verified(&partial, &dest, |_| {
            Err(AppError::Task(String::from("hash mismatch")))
        })
        .expect_err("failed verification must not publish");

        assert_eq!(error.to_string(), "hash mismatch");
        assert_eq!(
            std::fs::read(&dest).expect("read dest"),
            b"previous good",
            "dest must keep the earlier download"
        );
        assert_eq!(
            std::fs::read(&partial).expect("read partial"),
            b"corrupt",
            "partial stays for inspection/retry, like catalog installs"
        );
    }

    #[test]
    fn cancelled_display_matches_the_legacy_message() {
        assert_eq!(AppError::Cancelled.to_string(), "cancelled by user");
    }

    #[test]
    fn parse_content_range_table() {
        let valid = [
            (
                "bytes 0-99/500",
                Some(ContentRange::Bytes {
                    start: 0,
                    end: 99,
                    total: Some(500),
                }),
            ),
            (
                "bytes 500-999/1000",
                Some(ContentRange::Bytes {
                    start: 500,
                    end: 999,
                    total: Some(1000),
                }),
            ),
            (
                "bytes 0-0/1",
                Some(ContentRange::Bytes {
                    start: 0,
                    end: 0,
                    total: Some(1),
                }),
            ),
            (
                "bytes 10-19/*",
                Some(ContentRange::Bytes {
                    start: 10,
                    end: 19,
                    total: None,
                }),
            ),
            (
                "bytes 0-18446744073709551615/*",
                Some(ContentRange::Bytes {
                    start: 0,
                    end: u64::MAX,
                    total: None,
                }),
            ),
            (
                "bytes */500",
                Some(ContentRange::Unsatisfied { total: Some(500) }),
            ),
            ("bytes */*", Some(ContentRange::Unsatisfied { total: None })),
            (
                "  bytes 1-2/3  ",
                Some(ContentRange::Bytes {
                    start: 1,
                    end: 2,
                    total: Some(3),
                }),
            ),
            (
                "BYTES 1-2/3",
                Some(ContentRange::Bytes {
                    start: 1,
                    end: 2,
                    total: Some(3),
                }),
            ),
        ];
        for (raw, expected) in valid {
            assert_eq!(parse_content_range(raw), expected, "{raw:?}");
        }
        for garbage in [
            "",
            "bytes",
            "bytes 0-99",
            "bytes 0-99/",
            "bytes */",
            "bytes -99/500",
            "bytes 99-0/500",
            "bytes 0-99/99",
            "bytes 0-99/0",
            "items 0-99/500",
            "bytes 0-99/500/1",
            "bytes a-b/500",
            "bytes 0-b/500",
            "bytes 0-99/500x",
            "bytes 0--99/500",
            "bytes 0-99/-1",
            "bytes 0-99/18446744073709551616",
            "bytes 18446744073709551616-99/500",
            "bytes 0-18446744073709551616/500",
            "bytes */18446744073709551616",
            "bytes 0-99/99999999999999999999999",
        ] {
            assert_eq!(parse_content_range(garbage), None, "{garbage:?}");
        }
    }

    #[test]
    fn copy_body_max_total_refuses_a_chunk_beyond_the_total() {
        let directory = tempfile::tempdir().expect("temp dir");
        let partial = directory.path().join("asset.bin.part");
        let mut file = std::fs::File::create(&partial).expect("create part");
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);
        let mut reader = Cursor::new(b"0123456789".to_vec());
        let error = copy_body(&mut reader, &mut file, &downloaded, 5, &cancel, |_| {})
            .expect_err("a chunk past max_total must be refused");
        assert_eq!(
            error.to_string(),
            "download failed: body exceeds expected size"
        );
        drop(file);
        assert_eq!(downloaded.load(Ordering::Relaxed), 0);
        assert_eq!(std::fs::read(&partial).expect("read part"), b"");
    }

    #[test]
    fn fresh_200_download_publishes_and_cleans_partial_and_meta() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let server = start_server({
            let body = body.clone();
            move |recorded, _index, _base, stream| {
                respond_range_aware(stream, recorded, &body);
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        std::fs::write(&dest, b"stale").expect("seed stale dest");
        let downloaded = AtomicU64::new(999);
        let total_atomic = AtomicU64::new(999);
        let cancel = AtomicBool::new(false);

        run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            Some(&total_atomic),
            &cancel,
            |_| {},
            &sha,
        )
        .expect("fresh download");

        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].range, None);
        assert_eq!(std::fs::read(&dest).expect("read dest"), body);
        assert!(!partial.exists(), "partial was renamed away");
        assert!(!resume_meta_path(&partial).exists(), "meta was removed");
        assert_eq!(downloaded.load(Ordering::Relaxed), total);
        assert_eq!(total_atomic.load(Ordering::Relaxed), total);
    }

    #[test]
    fn resume_206_appends_to_the_seeded_prefix() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let downloaded = Arc::new(AtomicU64::new(999));
        let seen_at_request = Arc::new(Mutex::new(Vec::new()));
        let server = start_server({
            let body = body.clone();
            let downloaded = Arc::clone(&downloaded);
            let seen_at_request = Arc::clone(&seen_at_request);
            move |recorded, _index, _base, stream| {
                seen_at_request
                    .lock()
                    .expect("seen lock")
                    .push(downloaded.load(Ordering::Relaxed));
                respond_range_aware(stream, recorded, &body);
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        std::fs::write(&partial, &body[..400]).expect("seed prefix");
        seed_meta(&partial, &server.url, &sha, total);
        let total_atomic = AtomicU64::new(999);
        let cancel = AtomicBool::new(false);

        run_download(
            test_spec(
                &server.url,
                &partial,
                &dest,
                &sha,
                total,
                Some("reims-studio"),
            ),
            &downloaded,
            Some(&total_atomic),
            &cancel,
            |_| {},
            &sha,
        )
        .expect("resumed download");

        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].range.as_deref(), Some("bytes=400-"));
        assert_eq!(requests[0].user_agent.as_deref(), Some("reims-studio"));
        assert!(
            requests[0]
                .head
                .to_ascii_lowercase()
                .contains("accept-encoding: identity"),
            "identity encoding must be requested: {}",
            requests[0].head
        );
        assert_eq!(
            *seen_at_request.lock().expect("seen lock"),
            vec![400],
            "downloaded must be seeded with the partial size before the request"
        );
        assert_eq!(std::fs::read(&dest).expect("read dest"), body);
        assert!(!partial.exists());
        assert!(!resume_meta_path(&partial).exists());
        assert_eq!(downloaded.load(Ordering::Relaxed), total);
        assert_eq!(total_atomic.load(Ordering::Relaxed), total);
    }

    #[test]
    fn ignore_range_200_restarts_the_download_from_scratch() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let server = start_server({
            let body = body.clone();
            move |_recorded, _index, _base, stream| {
                write_response(stream, "200 OK", &[], &body);
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        std::fs::write(&partial, &body[..400]).expect("seed prefix");
        seed_meta(&partial, &server.url, &sha, total);
        let downloaded = AtomicU64::new(999);
        let cancel = AtomicBool::new(false);

        run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect("range-ignoring download");

        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].range.as_deref(), Some("bytes=400-"));
        assert_eq!(
            std::fs::read(&dest).expect("read dest"),
            body,
            "a 200 must replace the seeded prefix, not append to it"
        );
        assert_eq!(
            downloaded.load(Ordering::Relaxed),
            total,
            "the counter resets on a 200, it does not keep the resumed offset"
        );
    }

    #[test]
    fn range_416_beyond_the_total_discards_and_fetches_fresh() {
        let body = test_body(1000);
        let sha = reims_testkit::sha256(&body);
        let server = start_server({
            let body = body.clone();
            move |recorded, _index, _base, stream| {
                respond_range_aware(stream, recorded, &body);
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        let mut seeded = body.clone();
        seeded.extend_from_slice(b"extra-extra");
        let have = len_u64(&seeded);
        std::fs::write(&partial, &seeded).expect("seed oversized partial");
        // Unknown total on both sides: only the 416 can reveal have > total.
        seed_meta(&partial, &server.url, &sha, 0);
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        run_download(
            test_spec(&server.url, &partial, &dest, &sha, 0, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect("416 discard then fresh download");

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].range, Some(format!("bytes={have}-")));
        assert_eq!(requests[1].range, None, "the retry is a fresh download");
        assert_eq!(std::fs::read(&dest).expect("read dest"), body);
    }

    #[test]
    fn range_416_at_the_total_verifies_without_a_body() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let server = start_server({
            let body = body.clone();
            move |recorded, _index, _base, stream| {
                respond_range_aware(stream, recorded, &body);
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        std::fs::write(&partial, &body).expect("seed complete partial");
        seed_meta(&partial, &server.url, &sha, 0);
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        run_download(
            test_spec(&server.url, &partial, &dest, &sha, 0, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect("416 at the total verifies the seeded bytes");

        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].range, Some(format!("bytes={total}-")));
        assert_eq!(std::fs::read(&dest).expect("read dest"), body);
        assert!(!partial.exists());
        assert!(!resume_meta_path(&partial).exists());
    }

    #[test]
    fn repeated_416_after_a_fresh_restart_is_an_error() {
        let body = test_body(1000);
        let sha = reims_testkit::sha256(&body);
        let server = start_server({
            move |_recorded, _index, _base, stream| {
                write_response(
                    stream,
                    "416 Range Not Satisfiable",
                    &[("Content-Range", "bytes */1000")],
                    &[],
                );
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        std::fs::write(&partial, &body[..400]).expect("seed prefix");
        seed_meta(&partial, &server.url, &sha, 0);
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        let error = run_download(
            test_spec(&server.url, &partial, &dest, &sha, 0, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect_err("a second 416 must fail");

        let requests = server.finish();
        assert_eq!(error.to_string(), "download failed: http status: 416");
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].range, None);
        assert!(
            !partial.exists(),
            "the mismatch discard removed the partial"
        );
        assert!(!resume_meta_path(&partial).exists());
    }

    #[test]
    fn cut_body_first_attempt_then_resume_completes() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let half = body.len() / 2;
        let server = start_server({
            let body = body.clone();
            move |recorded, index, _base, stream| {
                if index == 0 {
                    write_truncated(stream, "200 OK", &[], body.len(), &body[..half]);
                } else {
                    respond_range_aware(stream, recorded, &body);
                }
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect("the retry resumes the cut body");

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].range, Some(format!("bytes={half}-")));
        assert_eq!(std::fs::read(&dest).expect("read dest"), body);
    }

    #[test]
    fn body_cut_at_absolute_half_every_time_fails_after_three_then_resumes() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let half = body.len() / 2;
        let truncate = Arc::new(AtomicBool::new(true));
        let server = start_server({
            let body = body.clone();
            let truncate = Arc::clone(&truncate);
            move |recorded, _index, _base, stream| {
                if truncate.load(Ordering::Relaxed) {
                    match range_start(recorded) {
                        Some(start) => {
                            let start = usize::try_from(start).unwrap_or(usize::MAX);
                            let claimed =
                                format!("bytes {start}-{}/{}", body.len() - 1, body.len());
                            let sent_end = half.min(body.len());
                            let partial = if start < sent_end {
                                &body[start..sent_end]
                            } else {
                                &[]
                            };
                            write_truncated(
                                stream,
                                "206 Partial Content",
                                &[("Content-Range", claimed.as_str())],
                                body.len() - start.min(body.len()),
                                partial,
                            );
                        }
                        None => {
                            write_truncated(stream, "200 OK", &[], body.len(), &body[..half]);
                        }
                    }
                } else {
                    respond_range_aware(stream, recorded, &body);
                }
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        let error = run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect_err("three cut attempts must fail");
        assert!(
            !matches!(error, AppError::Cancelled),
            "a cut body is transient, not a cancel: {error:?}"
        );
        assert_eq!(server.snapshot().len(), 3, "three HTTP attempts");
        assert_eq!(
            std::fs::metadata(&partial).expect("partial").len(),
            u64::try_from(half).unwrap_or(0),
            "the half that arrived stays in the partial"
        );
        assert!(
            resume_meta_path(&partial).exists(),
            "the sidecar survives transient failures"
        );
        assert!(!dest.exists());

        truncate.store(false, Ordering::Relaxed);
        run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect("the second invocation resumes to 100%");

        let requests = server.finish();
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[3].range, Some(format!("bytes={half}-")));
        assert_eq!(std::fs::read(&dest).expect("read dest"), body);
    }

    #[test]
    fn sha_mismatch_on_a_resumed_garbage_prefix_fetches_fresh_once() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let server = start_server({
            let body = body.clone();
            move |recorded, _index, _base, stream| {
                respond_range_aware(stream, recorded, &body);
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        std::fs::write(&partial, vec![b'X'; 400]).expect("seed garbage prefix");
        seed_meta(&partial, &server.url, &sha, total);
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect("the fresh retry after a resumed mismatch succeeds");

        let requests = server.finish();
        assert_eq!(requests.len(), 2, "one resume attempt + one fresh attempt");
        assert_eq!(requests[0].range.as_deref(), Some("bytes=400-"));
        assert_eq!(requests[1].range, None);
        assert_eq!(std::fs::read(&dest).expect("read dest"), body);
        assert!(!resume_meta_path(&partial).exists());
    }

    #[test]
    fn sha_mismatch_on_a_fresh_download_errors_and_cleans_up() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let server = start_server({
            move |_recorded, _index, _base, stream| {
                write_response(stream, "200 OK", &[], &vec![b'!'; 1000]);
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        std::fs::write(&dest, b"previous good").expect("seed dest");
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        let error = run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect_err("a fresh mismatch must not be retried");

        let requests = server.finish();
        assert!(
            error.to_string().contains("SHA256 mismatch"),
            "the verify text must reach the caller: {error}"
        );
        assert!(error.to_string().contains(&sha), "{error}");
        assert_eq!(requests.len(), 1);
        assert!(!partial.exists(), "a mismatch discards the partial");
        assert!(!resume_meta_path(&partial).exists(), "and its sidecar");
        assert_eq!(
            std::fs::read(&dest).expect("read dest"),
            b"previous good",
            "the destination is untouched"
        );
    }

    #[test]
    fn meta_mismatch_partial_is_foreign_and_never_sends_range() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        for case in ["sha", "url", "total"] {
            let server = start_server({
                let body = body.clone();
                move |recorded, _index, _base, stream| {
                    respond_range_aware(stream, recorded, &body);
                }
            });
            let directory = tempfile::tempdir().expect("temp dir");
            let (partial, dest) = test_paths(directory.path());
            std::fs::write(&partial, &body[..400]).expect("seed prefix");
            let meta = match case {
                "sha" => ResumeMeta {
                    url: server.url.clone(),
                    sha256: "0".repeat(64),
                    total,
                },
                "url" => ResumeMeta {
                    url: String::from("http://127.0.0.1:1/other"),
                    sha256: sha.clone(),
                    total,
                },
                _ => ResumeMeta {
                    url: server.url.clone(),
                    sha256: sha.clone(),
                    total: total + 1,
                },
            };
            write_resume_meta(&partial, &meta).expect("seed mismatched meta");
            let downloaded = AtomicU64::new(0);
            let cancel = AtomicBool::new(false);

            run_download(
                test_spec(&server.url, &partial, &dest, &sha, total, None),
                &downloaded,
                None,
                &cancel,
                |_| {},
                &sha,
            )
            .expect("a foreign partial falls back to a fresh download");

            let requests = server.finish();
            assert_eq!(requests.len(), 1, "{case}");
            assert_eq!(
                requests[0].range, None,
                "{case}: no Range may be sent for a foreign partial"
            );
            assert_eq!(std::fs::read(&dest).expect("read dest"), body, "{case}");
        }
    }

    #[test]
    fn legacy_partial_without_meta_fetches_fresh() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let server = start_server({
            let body = body.clone();
            move |recorded, _index, _base, stream| {
                respond_range_aware(stream, recorded, &body);
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        std::fs::write(&partial, &body[..400]).expect("seed legacy prefix");
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect("a partial without a sidecar cannot be trusted");

        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].range, None);
        assert_eq!(std::fs::read(&dest).expect("read dest"), body);
    }

    #[test]
    fn complete_partial_shortcut_skips_http_entirely() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let server = start_server({
            let body = body.clone();
            move |recorded, _index, _base, stream| {
                respond_range_aware(stream, recorded, &body);
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        std::fs::write(&partial, &body).expect("seed complete partial");
        seed_meta(&partial, &server.url, &sha, total);
        let downloaded = AtomicU64::new(999);
        let total_atomic = AtomicU64::new(999);
        let cancel = AtomicBool::new(false);

        run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            Some(&total_atomic),
            &cancel,
            |_| {},
            &sha,
        )
        .expect("the shortcut publishes the complete partial");

        let requests = server.finish();
        assert!(requests.is_empty(), "not one request may be sent");
        assert_eq!(std::fs::read(&dest).expect("read dest"), body);
        assert!(!partial.exists());
        assert!(!resume_meta_path(&partial).exists());
        assert_eq!(downloaded.load(Ordering::Relaxed), total);
        assert_eq!(total_atomic.load(Ordering::Relaxed), total);
    }

    #[test]
    fn complete_corrupt_partial_shortcut_discards_and_fetches_fresh() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let server = start_server({
            let body = body.clone();
            move |recorded, _index, _base, stream| {
                respond_range_aware(stream, recorded, &body);
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        std::fs::write(&partial, vec![b'X'; 1000]).expect("seed corrupt complete partial");
        seed_meta(&partial, &server.url, &sha, total);
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect("the fresh download after the shortcut mismatch succeeds");

        let requests = server.finish();
        assert_eq!(requests.len(), 1, "only the fresh download uses HTTP");
        assert_eq!(requests[0].range, None);
        assert_eq!(std::fs::read(&dest).expect("read dest"), body);
    }

    #[test]
    fn cancel_mid_stream_keeps_partial_and_meta_then_resumes() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let half = body.len() / 2;
        let server = start_server({
            let body = body.clone();
            move |recorded, index, _base, stream| {
                if index == 0 {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(&body[..half]);
                    let _ = stream.flush();
                    std::thread::sleep(Duration::from_millis(300));
                    let _ = stream.write_all(&body[half..]);
                    let _ = stream.flush();
                } else {
                    respond_range_aware(stream, recorded, &body);
                }
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        let downloaded = AtomicU64::new(0);
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_in_chunk = Arc::clone(&cancel);
        let mut first_chunk = true;

        let error = run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            None,
            &cancel,
            move |_read| {
                if first_chunk {
                    first_chunk = false;
                    cancel_in_chunk.store(true, Ordering::Relaxed);
                }
            },
            &sha,
        )
        .expect_err("the cancel must stop the stream");
        assert!(
            matches!(error, AppError::Cancelled),
            "cancel must surface the typed variant, got {error:?}"
        );
        assert_eq!(
            std::fs::metadata(&partial).expect("partial").len(),
            u64::try_from(half).unwrap_or(0)
        );
        assert!(
            resume_meta_path(&partial).exists(),
            "a cancel keeps the sidecar for the next attempt"
        );
        assert!(!dest.exists());

        cancel.store(false, Ordering::Relaxed);
        run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect("the retry resumes after the cancel");

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].range, None);
        assert_eq!(requests[1].range, Some(format!("bytes={half}-")));
        assert_eq!(std::fs::read(&dest).expect("read dest"), body);
    }

    #[test]
    fn content_range_with_a_foreign_start_discards_and_fetches_fresh() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let server = start_server({
            let body = body.clone();
            move |recorded, index, _base, stream| {
                if index == 0 {
                    let claimed = format!("bytes 0-{}/{}", body.len() - 1, body.len());
                    write_response(
                        stream,
                        "206 Partial Content",
                        &[("Content-Range", claimed.as_str())],
                        &body[400..],
                    );
                } else {
                    respond_range_aware(stream, recorded, &body);
                }
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        std::fs::write(&partial, &body[..400]).expect("seed prefix");
        seed_meta(&partial, &server.url, &sha, total);
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect("a foreign Content-Range restarts fresh");

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].range.as_deref(), Some("bytes=400-"));
        assert_eq!(requests[1].range, None);
        assert_eq!(std::fs::read(&dest).expect("read dest"), body);
    }

    #[test]
    fn bogus_content_range_discards_and_fetches_fresh() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let server = start_server({
            let body = body.clone();
            move |recorded, index, _base, stream| {
                if index == 0 {
                    write_response(
                        stream,
                        "206 Partial Content",
                        &[("Content-Range", "bytes banana")],
                        &body[400..],
                    );
                } else {
                    respond_range_aware(stream, recorded, &body);
                }
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        std::fs::write(&partial, &body[..400]).expect("seed prefix");
        seed_meta(&partial, &server.url, &sha, total);
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect("an unparseable Content-Range restarts fresh");

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].range, None);
        assert_eq!(std::fs::read(&dest).expect("read dest"), body);
    }

    #[test]
    fn redirect_preserves_the_range_header_to_the_second_hop() {
        let body = test_body(1000);
        let total = len_u64(&body);
        let sha = reims_testkit::sha256(&body);
        let server = start_server({
            let body = body.clone();
            move |recorded, _index, base, stream| {
                if recorded.path == "/file" {
                    let location = format!("{base}/file2");
                    write_response(stream, "302 Found", &[("Location", location.as_str())], &[]);
                } else {
                    respond_range_aware(stream, recorded, &body);
                }
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        std::fs::write(&partial, &body[..400]).expect("seed prefix");
        seed_meta(&partial, &server.url, &sha, total);
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        run_download(
            test_spec(&server.url, &partial, &dest, &sha, total, None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect("the redirect target serves the remainder");

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].path, "/file");
        assert_eq!(requests[0].range.as_deref(), Some("bytes=400-"));
        assert_eq!(requests[1].path, "/file2");
        assert_eq!(
            requests[1].range.as_deref(),
            Some("bytes=400-"),
            "the Range header must survive the redirect"
        );
        assert_eq!(std::fs::read(&dest).expect("read dest"), body);
    }

    #[test]
    fn http_error_status_uses_the_status_code_text() {
        let body = test_body(1000);
        let sha = reims_testkit::sha256(&body);
        let server = start_server({
            move |_recorded, _index, _base, stream| {
                write_response(stream, "404 Not Found", &[], &[]);
            }
        });
        let directory = tempfile::tempdir().expect("temp dir");
        let (partial, dest) = test_paths(directory.path());
        let downloaded = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        let error = run_download(
            test_spec(&server.url, &partial, &dest, &sha, len_u64(&body), None),
            &downloaded,
            None,
            &cancel,
            |_| {},
            &sha,
        )
        .expect_err("a 404 must fail");

        let requests = server.finish();
        assert_eq!(error.to_string(), "download failed: http status: 404");
        assert_eq!(requests.len(), 1);
        assert!(!partial.exists());
        assert!(!resume_meta_path(&partial).exists());
        assert!(!dest.exists());
    }
}
