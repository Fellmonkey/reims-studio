//! Shared HTTP client policy for release downloads.
//!
//! Every request is HTTPS-only and bounded by one overall timeout. A failed
//! index fetch is retried a few times because the catalog task runs in the
//! background and a transient network error should not empty the picker.

use std::time::Duration;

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
