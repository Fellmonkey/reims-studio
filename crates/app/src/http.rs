//! Shared HTTP client policy for release downloads.
//!
//! Every request is HTTPS-only. The catalog client is bounded by one overall
//! timeout, while resumable downloads are bounded per read so a healthy but
//! slow stream is never cut. A failed index fetch is retried a few times
//! because the catalog task runs in the background and a transient network
//! error should not empty the picker.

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

/// Per-read deadline for a resumable download: a stream that delivers
/// nothing for this long is stalled, while a slow stream that keeps
/// delivering bytes may run as long as it needs.
const DOWNLOAD_PER_READ_TIMEOUT: Duration = Duration::from_secs(45);

/// Connection-setup deadline for a resumable download (a shorter caller
/// budget caps it further).
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Overall wall-clock ceiling for one resumable-download request, as a
/// multiple of the caller's timeout. The per-read deadline alone would let a
/// peer that dribbles one byte just under it run forever; this generous bound
/// (far above any healthy-but-slow stream's needs) stops such a paced-forever
/// peer while never cutting a stream that keeps delivering bytes. Scaled by
/// the caller's timeout so tests can shrink it and production stays generous.
const DOWNLOAD_TOTAL_TIMEOUT_FACTOR: u32 = 8;

/// Builds the HTTPS-only client for resumable release downloads.
///
/// Unlike [`agent`], HTTP error statuses are returned as responses instead of
/// `Err(StatusCode)`: a resume attempt needs to see `416 Range Not
/// Satisfiable` (and its `Content-Range: bytes */total` header) itself.
/// The body is bounded per read by [`DOWNLOAD_PER_READ_TIMEOUT`] (a stalled
/// stream fails, a slow one does not), with connect setup by
/// [`DOWNLOAD_CONNECT_TIMEOUT`] (or `timeout` when that is shorter). A single
/// generous overall ceiling ([`DOWNLOAD_TOTAL_TIMEOUT_FACTOR`] × `timeout`)
/// still guards against a peer dribbling a byte just under the per-read
/// deadline forever; the caller's retry loop covers transient cuts.
pub(crate) fn download_agent(timeout: Duration) -> ureq::Agent {
    download_agent_with_https(timeout, true)
}

/// [`download_agent`] with the HTTPS policy as a parameter: the seam that
/// lets the drip test below exercise the timeout policy against a
/// plain-HTTP loopback server, which the HTTPS-only production agent would
/// refuse before any timeout mattered.
fn download_agent_with_https(timeout: Duration, https_only: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(timeout.min(DOWNLOAD_CONNECT_TIMEOUT)))
        .timeout_per_read(Some(DOWNLOAD_PER_READ_TIMEOUT))
        .timeout_global(Some(timeout.saturating_mul(DOWNLOAD_TOTAL_TIMEOUT_FACTOR)))
        .https_only(https_only)
        .http_status_as_error(false)
        .build()
        .into()
}

/// Builds the client for the in-process guest bridge on loopback.
///
/// Release downloads are HTTPS-only; the bridge is a local HTTP service and
/// must not inherit that policy.
///
/// The agent is shared per timeout class instead of rebuilt per call: a
/// ureq Agent owns its connection pool, and the bridge polls (clipboard
/// longpoll, paste, host-drop, active window) run on every tick. A fresh
/// agent per poll threw the pool away and opened a new loopback TCP
/// connection each time, accumulating TIME_WAIT sockets until the
/// ephemeral-port pool ran out. Clones share the pool, so every caller
/// asking for the same timeout now shares one agent.
pub(crate) fn loopback_agent(timeout: Duration) -> ureq::Agent {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    static AGENTS: OnceLock<Mutex<HashMap<Duration, ureq::Agent>>> = OnceLock::new();
    let agents = AGENTS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut agents = agents
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    agents
        .entry(timeout)
        .or_insert_with(|| {
            ureq::Agent::config_builder()
                .timeout_global(Some(timeout))
                .https_only(false)
                .build()
                .into()
        })
        .clone()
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
mod tests;

#[cfg(test)]
mod shared_agent_tests {
    use super::loopback_agent;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// Two polls with the same timeout reuse one keep-alive connection:
    /// the shared agent keeps its pooled socket instead of dialing a fresh
    /// loopback connection per poll (the TIME_WAIT accumulation this
    /// guards against).
    #[test]
    fn loopback_agent_reuses_one_connection_across_polls() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let accepted = Arc::new(AtomicUsize::new(0));
        let server_accepted = Arc::clone(&accepted);
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            server_accepted.fetch_add(1, Ordering::SeqCst);
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("read timeout");
            let mut chunk = [0_u8; 1024];
            for _ in 0..2 {
                let mut head = Vec::new();
                while !head.windows(4).any(|window| window == b"\r\n\r\n") {
                    let read = stream.read(&mut chunk).expect("read request");
                    assert!(read > 0, "the client closed before the second poll");
                    head.extend_from_slice(&chunk[..read]);
                }
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nok",
                    )
                    .expect("write response");
            }
        });
        let agent = loopback_agent(Duration::from_secs(2));
        let url = format!("http://{address}/poll");
        for _ in 0..2 {
            let mut response = agent.get(&url).call().expect("poll");
            response.body_mut().read_to_string().expect("poll body");
        }
        server.join().expect("server thread");
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            1,
            "the second poll must reuse the pooled connection"
        );
    }
}

#[cfg(test)]
mod download_agent_tests {
    use super::download_agent_with_https;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    /// A healthy but slow body must not be cut by the caller's overall
    /// budget: bytes drip in well past it while every gap stays far below
    /// the per-read deadline. With the old `timeout_global(timeout)` this
    /// read failed mid-body at one second.
    #[test]
    fn a_slow_but_flowing_download_is_not_cut_by_the_overall_budget() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let body = String::from("slow-but-flowing");
        let served = body.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("read timeout");
            let mut chunk = [0_u8; 1024];
            let mut head = Vec::new();
            while !head.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut chunk).expect("read request");
                assert!(read > 0, "the client closed before sending its request");
                head.extend_from_slice(&chunk[..read]);
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                served.len()
            )
            .expect("response head");
            for byte in served.bytes() {
                stream.write_all(&[byte]).expect("drip");
                stream.flush().expect("flush");
                std::thread::sleep(Duration::from_millis(80));
            }
        });

        // One second of overall budget against ~1.3 s of dripping body.
        let agent = download_agent_with_https(Duration::from_secs(1), false);
        let mut response = agent
            .get(&format!("http://{address}/asset"))
            .call()
            .expect("request");
        let mut received = String::new();
        response
            .body_mut()
            .as_reader()
            .read_to_string(&mut received)
            .expect("the flowing body must not hit a deadline");
        server.join().expect("server thread");
        assert_eq!(received, body);
    }

    /// A peer that dribbles one byte just under the per-read deadline must
    /// still be cut by the overall wall-clock ceiling: with only the per-read
    /// timeout, a paced-forever stream would run forever.
    #[test]
    fn a_paced_forever_peer_is_cut_by_the_overall_wall_clock() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
            let mut chunk = [0_u8; 1024];
            let mut head = Vec::new();
            while !head.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut chunk).expect("read request");
                assert!(read > 0, "the client closed before sending its request");
                head.extend_from_slice(&chunk[..read]);
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: 100000\r\nConnection: close\r\n\r\n"
            )
            .expect("response head");
            // Drip one byte every 100 ms — well under the 45 s per-read
            // deadline, but far past the small overall ceiling below. The
            // loop is long enough to outlast the ceiling without ever sending
            // the promised bytes or an EOF, so only the ceiling can cut it.
            for _ in 0..40 {
                if stream.write_all(b"x").is_err() {
                    break;
                }
                let _ = stream.flush();
                std::thread::sleep(Duration::from_millis(100));
            }
        });

        // A small caller budget scales the overall ceiling down (8 × 150 ms ≈
        // 1.2 s) so the test finishes quickly; healthy-slow still passes.
        let agent = download_agent_with_https(Duration::from_millis(150), false);
        let mut response = agent
            .get(&format!("http://{address}/asset"))
            .call()
            .expect("request");
        let result = response
            .body_mut()
            .as_reader()
            .read_to_string(&mut String::new());
        assert!(
            result.is_err(),
            "a paced-forever peer must hit the overall ceiling"
        );
        // Close the client side so the server observes the hang-up and stops
        // dripping; the bounded loop above caps the join either way.
        drop(response);
        server.join().expect("server thread");
    }
}
