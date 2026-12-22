//! Small helpers shared by the clipboard routes, split out of
//! `clipboard_http` so that file stays inside its size ratchet.

use tokio::io::AsyncReadExt;

use reims_core::contracts::ClipboardPolicy;

use crate::State;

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
