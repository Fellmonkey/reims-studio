//! Shared HTTP client policy for release downloads.
//!
//! Every request is HTTPS-only and bounded by one overall timeout. A failed
//! index fetch is retried a few times because the catalog task runs in the
//! background and a transient network error should not empty the picker.

use std::fs::File;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// Message reported when the user cancels a download mid-stream. Callers
/// compare errors against this exact text to tell a cancel from a failure.
pub(crate) const CANCELLED_MESSAGE: &str = "cancelled by user";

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
/// Returns [`CANCELLED_MESSAGE`] on cancel, or a read/write failure.
pub(crate) fn copy_body(
    reader: &mut impl Read,
    file: &mut File,
    downloaded: &AtomicU64,
    cancel: &AtomicBool,
    mut on_chunk: impl FnMut(usize),
) -> Result<(), String> {
    let mut buffer = [0_u8; 64 * 1024];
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
            .map_err(|error| format!("download write failed: {error}"))?;
        downloaded.fetch_add(read as u64, Ordering::Relaxed);
        on_chunk(read);
    }
}

/// Fetches `url` as UTF-8 text, retrying transient failures.
///
/// # Errors
///
/// Returns the last network or body-read failure after the retries.
pub(crate) fn get_with_retry(url: &str, timeout: Duration) -> Result<String, String> {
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
    Err(failure)
}
