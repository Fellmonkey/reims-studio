//! Small helpers shared by the clipboard routes, split out of
//! `clipboard_http` so that file stays inside its size ratchet.

use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

use reims_core::contracts::ClipboardPolicy;

use crate::{BridgeError, ClipOrigin, PASTE_REQUEST_TIMEOUT, State};

/// True when a strictly padded base64 string is longer than any encoding of
/// `max_decoded` bytes, so oversize payloads are rejected before decoding.
pub(super) fn base64_len_exceeds(encoded_len: usize, max_decoded: usize) -> bool {
    encoded_len > max_decoded.div_ceil(3) * 4
}

/// Reads at most `cap + 1` bytes of `file`: `Ok(None)` means the file holds
/// more than `cap`, so an oversize file is refused without ever allocating
/// it whole.
pub(super) async fn read_capped(
    file: &mut tokio::fs::File,
    cap: usize,
) -> std::io::Result<Option<Vec<u8>>> {
    let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).await?;
    Ok((bytes.len() <= cap).then_some(bytes))
}

/// A snapshot of the live clipboard policy behind the shared handle.
pub(super) fn policy_snapshot(state: &State) -> ClipboardPolicy {
    state.clipboard_policy_snapshot()
}

pub(super) async fn count_policy_error(state: &State) {
    let mut stats = state.clipboard_stats.lock().await;
    stats.errors = stats.errors.saturating_add(1);
}

/// Slot arbitration for one clipboard write: `false` (after answering
/// `409` and counting the refusal) when the post is a stale cross-origin
/// retry that would supersede a newer payload from the other side; `true`
/// lets the handler store it. See `ClipboardState::admit_post`.
pub(super) async fn admit_or_refuse(
    stream: &mut TcpStream,
    state: &State,
    origin: ClipOrigin,
    seen: Option<u64>,
) -> Result<bool, BridgeError> {
    if state.clipboard.lock().await.admit_post(origin, seen) {
        return Ok(true);
    }
    {
        let mut stats = state.clipboard_stats.lock().await;
        stats.refused = stats.refused.saturating_add(1);
    }
    crate::http::respond(
        stream,
        "409 Conflict",
        "application/json",
        b"{\"error\":\"stale clipboard post\"}",
    )
    .await?;
    Ok(false)
}

/// Parses a claim/done body of the form `<seq>:<token>`: a positive
/// sequence and a non-empty opaque claim token (the presser's own
/// credential for this attempt; see `PasteState`). Anything else —
/// including the tokenless seq-only form the pre-token wire used — is
/// rejected.
pub(super) fn parse_paste_claim(body: &[u8]) -> Option<(u64, String)> {
    let text = String::from_utf8_lossy(body).trim().to_owned();
    let (seq, token) = text.split_once(':')?;
    let seq: u64 = seq.trim().parse().ok()?;
    let token = token.trim();
    if seq == 0 || token.is_empty() {
        return None;
    }
    Some((seq, token.to_owned()))
}

/// Waits until the host confirms paste sequence `seq` (or the wait budget
/// expires). Polls the paste state on a short cadence: the confirmation
/// arrives through a separate connection, and the launcher notices the
/// pending paste on its own periodic tick.
pub(super) async fn wait_for_paste_done(state: &State, seq: u64) -> bool {
    let deadline = tokio::time::Instant::now() + PASTE_REQUEST_TIMEOUT;
    loop {
        if state
            .paste
            .lock()
            .await
            .done
            .as_ref()
            .is_some_and(|done| done.seq == seq)
        {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::read_capped;

    /// An oversize file is detected after reading one byte past the cap:
    /// the helper never buffers a whole file just to refuse it, and a file
    /// exactly at the cap still fits.
    #[tokio::test]
    async fn capped_file_reads_stop_one_byte_past_the_cap() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("big.bin");
        tokio::fs::write(&path, vec![7_u8; 8 * 1024])
            .await
            .expect("file");
        let mut file = tokio::fs::File::open(&path).await.expect("open");
        assert!(
            read_capped(&mut file, 1024).await.expect("read").is_none(),
            "an oversize file must be refused"
        );
        let mut file = tokio::fs::File::open(&path).await.expect("open");
        let bytes = read_capped(&mut file, 8 * 1024)
            .await
            .expect("read")
            .expect("a file at the cap fits");
        assert_eq!(bytes.len(), 8 * 1024);
    }
}
