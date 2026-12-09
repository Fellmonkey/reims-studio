//! Shared HTTP client policy for release downloads.
//!
//! Every request is HTTPS-only and bounded by one overall timeout. A failed
//! index fetch is retried a few times because the catalog task runs in the
//! background and a transient network error should not empty the picker.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use crate::error::{AppError, AppResult};

/// Builds the HTTPS-only client used by the catalog and archive downloads.
pub(crate) fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .https_only(true)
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

/// Copies a response body into `file`, updating `downloaded` as bytes arrive
/// and honouring `cancel` between chunks. `on_chunk` runs after each chunk
/// (for example to publish a smoothed download speed). Bytes already written
/// stay in the partial file when the caller cancels, so a retry never has to
/// guess how much of a truncated archive is present.
///
/// # Errors
/// Returns [`AppError::Cancelled`] on cancel, or a read/write failure.
pub(crate) fn copy_body(
    reader: &mut impl Read,
    file: &mut File,
    downloaded: &AtomicU64,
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
        file.write_all(&buffer[..read])
            .map_err(|error| AppError::Task(format!("download write failed: {error}")))?;
        downloaded.fetch_add(read as u64, Ordering::Relaxed);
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

#[cfg(test)]
mod tests {
    use crate::error::AppError;
    use crate::http::publish_verified;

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
}
