//! Echo ledger for files this agent uploaded: the ids and file-list
//! fingerprints of our own registrations, so a later longpoll returning
//! one of them (the bridge slot may still hold it) is never downloaded
//! and applied back over the pasteboard.
//!
//! The id alone is not enough: the applied-id marker advances past an
//! upload as soon as a newer upload registers, while the retained
//! longpoll meta can still carry the older id - comparing the marker for
//! equality then misses, and the guest consumes its own payload. Keeping
//! `(id, fingerprint)` pairs makes the match exact for our uploads and
//! still lets a genuinely new host payload through: its id is new, so a
//! same-named file list does not match any recorded pair.
//!
//! The ledger is plain text, one `<id> <fingerprint>` line per upload,
//! bounded to the most recent [`MAX_ENTRIES`] entries. A missing or
//! unreadable ledger reads as empty, so nothing is skipped.

use std::fs;
use std::path::Path;

use crate::bridge::ClipboardMetaWire;

/// State file name, next to `clipboard-guest-files.hash`.
pub(super) const SENT_STATE: &str = "clipboard-guest-files.sent";

/// Marker holding the bridge session epoch the id-scoped markers belong
/// to. Payload ids restart at 1 with every bridge session, so an id
/// recorded under one epoch must never match an id from another.
pub(super) const BRIDGE_EPOCH_STATE: &str = "clipboard-bridge-epoch";

/// The one image echo marker: the checksum of the last image the agent
/// handled in either direction. It is a single bidirectional guard, read
/// and written by three call sites that all ask the same question -
/// "is this image the one already on the other side?":
///
/// - guest upload dedupe (`sync_guest_image`): the pasteboard image with
///   this checksum was already sent (or deliberately dropped), so it is
///   not uploaded again;
/// - host-apply echo (`apply_typed_image_from_host`): a payload whose
///   bytes match it is our own upload coming back, consumed and never
///   re-applied;
/// - post-apply seed (the same apply, after a successful write): the
///   host image just put on the pasteboard is recorded so capturing it
///   back does not upload it straight to the host again.
///
/// Content-keyed on purpose: unlike the id-scoped markers
/// ([`SENT_STATE`], `clipboard-host-last-id`) it survives a bridge
/// session, because the same image deserves the same answer in the next
/// one.
pub(super) const IMAGE_ECHO_STATE: &str = "clipboard-guest-image.hash";

/// How many uploads the ledger remembers: enough to cover the payloads a
/// retained longpoll meta can still name, without growing forever.
const MAX_ENTRIES: usize = 16;

/// One files payload's identity the way the bridge meta spells it:
/// `name:size` per file, sorted by name, comma-joined. Upload entries and
/// meta entries describe the same payload, so both sides build the same
/// string.
pub(super) fn fingerprint_files<'a>(entries: impl Iterator<Item = (&'a str, u64)>) -> String {
    let mut parts: Vec<String> = entries
        .map(|(name, size)| format!("{name}:{size}"))
        .collect();
    parts.sort();
    parts.join(",")
}

/// Records one successful upload under the bridge-assigned `id`:
/// `entries` are the registered names with their byte sizes.
pub(super) fn record_upload<'a>(
    state: &Path,
    id: u64,
    entries: impl Iterator<Item = (&'a str, u64)>,
) {
    let fingerprint = fingerprint_files(entries);
    if fingerprint.is_empty() {
        return;
    }
    let own_prefix = format!("{id} ");
    let mut lines: Vec<String> = fs::read_to_string(state)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with(&own_prefix))
        .map(str::to_owned)
        .collect();
    lines.push(format!("{id} {fingerprint}"));
    let keep_from = lines.len().saturating_sub(MAX_ENTRIES);
    let _ = fs::write(state, lines[keep_from..].join("\n"));
}

/// True when `meta` is one of our own uploads: id and file-list
/// fingerprint both match a recorded registration.
pub(super) fn is_own_payload(state: &Path, meta: &ClipboardMetaWire) -> bool {
    meta.kind == "files"
        && is_own_upload(
            state,
            meta.id,
            &fingerprint_files(
                meta.files
                    .iter()
                    .map(|file| (file.name.as_str(), file.size)),
            ),
        )
}

/// True when `(id, fingerprint)` is one of our recorded uploads.
fn is_own_upload(state: &Path, id: u64, fingerprint: &str) -> bool {
    if id == 0 || fingerprint.is_empty() {
        return false;
    }
    let needle = format!("{id} {fingerprint}");
    fs::read_to_string(state)
        .unwrap_or_default()
        .lines()
        .any(|line| line == needle)
}

#[cfg(test)]
mod tests {
    use super::{SENT_STATE, fingerprint_files, is_own_upload, record_upload};

    #[test]
    fn recorded_uploads_match_by_id_and_fingerprint_only() {
        let directory = tempfile::tempdir().expect("temp dir");
        let state = directory.path().join(SENT_STATE);
        assert!(!is_own_upload(&state, 1, "a.txt:1"), "missing ledger");
        record_upload(&state, 1, [("a.txt", 1)].into_iter());
        assert!(is_own_upload(&state, 1, "a.txt:1"));
        // Same id, different content shape: not ours.
        assert!(!is_own_upload(&state, 1, "a.txt:2"));
        // Same shape, different id: a genuinely new payload.
        assert!(!is_own_upload(&state, 2, "a.txt:1"));
    }

    #[test]
    fn the_ledger_is_bounded_and_dedups_by_id() {
        let directory = tempfile::tempdir().expect("temp dir");
        let state = directory.path().join(SENT_STATE);
        for id in 1..=40 {
            let name = format!("f{id}.txt");
            record_upload(&state, id, [(name.as_str(), id)].into_iter());
        }
        assert!(!is_own_upload(&state, 1, "f1.txt:1"), "oldest pruned");
        assert!(is_own_upload(&state, 40, "f40.txt:40"));
        let lines = std::fs::read_to_string(&state).expect("ledger");
        assert_eq!(lines.lines().count(), super::MAX_ENTRIES);
        // Re-recording the same id replaces its line instead of
        // appending a duplicate.
        record_upload(&state, 40, [("f40.txt", 41)].into_iter());
        let lines = std::fs::read_to_string(&state).expect("ledger");
        assert_eq!(lines.lines().count(), super::MAX_ENTRIES);
        assert!(lines.ends_with("40 f40.txt:41"));
        assert!(!lines.contains("f40.txt:40"));
    }

    #[test]
    fn the_fingerprint_is_order_insensitive_and_size_exact() {
        let forward = fingerprint_files([("a.txt", 3), ("b.txt", 5)].into_iter());
        let backward = fingerprint_files([("b.txt", 5), ("a.txt", 3)].into_iter());
        assert_eq!(forward, backward);
        assert_eq!(forward, "a.txt:3,b.txt:5");
        assert_ne!(
            forward,
            fingerprint_files([("a.txt", 4), ("b.txt", 5)].into_iter())
        );
    }
}
