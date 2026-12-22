//! WebDAV lock keys: one spelling per on-disk resource, so a lock cannot
//! be bypassed by re-spelling the same file, plus the bounds on what one
//! lock may keep in memory.

use std::path::PathBuf;

use crate::State;

/// Longest LOCK owner href kept and echoed: the LOCK body may be ~178 MiB,
/// but the owner is display metadata, not somewhere to park memory for a
/// lock's 24-hour lifetime.
const MAX_LOCK_OWNER_BYTES: usize = 1024;

/// Most live locks the table holds: each one pins a path, an owner and a
/// token for up to a day.
const MAX_DAV_LOCKS: usize = 1024;

/// Truncates a LOCK owner to [`MAX_LOCK_OWNER_BYTES`] on a char boundary,
/// so a huge owner body is never stored (or echoed) whole.
pub(super) fn bounded_lock_owner(mut owner: String) -> String {
    if owner.len() <= MAX_LOCK_OWNER_BYTES {
        return owner;
    }
    let mut end = MAX_LOCK_OWNER_BYTES;
    while !owner.is_char_boundary(end) {
        end -= 1;
    }
    owner.truncate(end);
    owner
}

/// Whether the lock table can take one more lock.
pub(super) fn lock_table_has_capacity(
    locks: &std::collections::HashMap<(PathBuf, String), crate::DavLock>,
) -> bool {
    locks.len() < MAX_DAV_LOCKS
}

/// One segment's key spelling: ASCII case-folded on a case-insensitive
/// root, otherwise exactly as the client sent it.
fn folded(segment: &str, case_insensitive: bool) -> String {
    if case_insensitive {
        segment.to_ascii_lowercase()
    } else {
        segment.to_owned()
    }
}

/// The normalized segments a lock key is built from: `resolve_share_path`
/// semantics (empty and `.` segments dropped - the resolved path is
/// rebuilt from exactly these components), plus ASCII case-folding when the
/// share root's filesystem is case-insensitive, so `FILE.txt` and
/// `file.txt` share one lock there.
fn lock_key_segments(segments: &[String], case_insensitive: bool) -> Vec<String> {
    segments
        .iter()
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .map(|segment| folded(segment, case_insensitive))
        .collect()
}

/// The lock-key segments for one target: the existing prefix canonicalized
/// on disk, then the not-yet-existing remainder folded like
/// [`lock_key_segments`].
///
/// Canonicalizing the existing prefix folds every alias the filesystem
/// itself resolves - ASCII case on a case-insensitive root, Unicode
/// NFC/NFD on macOS, short names - into one key, instead of guessing from
/// the host OS. A symlink can expand to several on-disk components, so the
/// existing prefix is counted in request segments, not canonical ones.
async fn canonical_lock_segments(
    root: &std::path::Path,
    segments: &[String],
    case_insensitive: bool,
) -> Vec<String> {
    let fallback = || lock_key_segments(segments, case_insensitive);
    let Ok(canonical_root) = tokio::fs::canonicalize(root).await else {
        return fallback();
    };
    let mut existing = root.to_path_buf();
    let mut existing_segments = 0;
    for segment in segments {
        existing.push(segment);
        if tokio::fs::symlink_metadata(&existing).await.is_err() {
            break;
        }
        existing_segments += 1;
    }
    let Ok(canonical_existing) = tokio::fs::canonicalize(&existing).await else {
        return fallback();
    };
    let Ok(relative) = canonical_existing.strip_prefix(&canonical_root) else {
        return fallback();
    };
    let mut normalized: Vec<String> = relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect();
    for segment in segments.iter().skip(existing_segments) {
        normalized.push(folded(segment, case_insensitive));
    }
    if case_insensitive {
        // The on-disk spelling of an existing component is exact; fold it so
        // it still matches the folded spelling a lock was created under
        // before the resource existed (lock-null), or from another case.
        for segment in &mut normalized {
            segment.make_ascii_lowercase();
        }
    }
    normalized
}

/// The lock-map key for one target: folder root plus its normalized
/// joined segments (the empty relative path is the folder root itself).
pub(super) async fn lock_key(
    root: &std::path::Path,
    segments: &[String],
    case_insensitive: bool,
) -> (PathBuf, String) {
    (
        root.to_path_buf(),
        canonical_lock_segments(root, segments, case_insensitive)
            .await
            .join("/"),
    )
}

/// Whether this share root's filesystem is case-insensitive. The policy is
/// probed once at startup and stored in the bridge state; a root missing
/// from it (a directly built state in tests) falls back to `cfg!(windows)`.
pub(super) fn root_case_insensitive(state: &State, root: &std::path::Path) -> bool {
    state
        .dav_case_insensitive
        .get(root)
        .copied()
        .unwrap_or(cfg!(windows))
}

/// Whether `joined` (a normalized lock key) sits strictly below
/// `target` (also normalized): a proper descendant at a segment
/// boundary, never the target itself or a mere string prefix.
pub(super) fn lock_key_is_strict_descendant(joined: &str, target: &str) -> bool {
    if target.is_empty() {
        !joined.is_empty()
    } else {
        joined
            .strip_prefix(target)
            .is_some_and(|rest| rest.starts_with('/'))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_DAV_LOCKS, MAX_LOCK_OWNER_BYTES, bounded_lock_owner, lock_key, lock_key_segments,
        lock_table_has_capacity,
    };
    use crate::DavLock;
    use std::path::PathBuf;

    fn owned(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn dummy_lock() -> DavLock {
        DavLock {
            token: String::from("opaquelocktoken:test"),
            owner: String::from("owner"),
            expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        }
    }

    #[test]
    fn lock_keys_fold_ascii_case_only_under_the_case_insensitive_policy() {
        let input = owned(&["Folder", "FILE.txt", "Ünïcode.txt"]);
        assert_eq!(
            lock_key_segments(&input, true),
            owned(&["folder", "file.txt", "Ünïcode.txt"]),
            "case-insensitive roots fold ASCII case, never other scripts"
        );
        assert_eq!(
            lock_key_segments(&input, false),
            input,
            "case-sensitive roots keep the spelling the client sent"
        );
    }

    #[test]
    fn lock_keys_drop_empty_and_dot_segments_under_both_policies() {
        let input = owned(&["", ".", "a", "", ".", "b"]);
        assert_eq!(lock_key_segments(&input, true), owned(&["a", "b"]));
        assert_eq!(lock_key_segments(&input, false), owned(&["a", "b"]));
    }

    /// A huge owner body is cut to the cap on a char boundary, so the lock
    /// table never stores (or echoes) the whole body for hours.
    #[test]
    fn lock_owners_are_capped_on_a_char_boundary() {
        let ascii = bounded_lock_owner("x".repeat(8192));
        assert_eq!(ascii.len(), MAX_LOCK_OWNER_BYTES);
        assert!(ascii.is_ascii());
        // Two-byte characters straddling the cap: the cut backs off to a
        // boundary instead of panicking on String::truncate.
        let wide = bounded_lock_owner("é".repeat(8192));
        assert!(wide.len() <= MAX_LOCK_OWNER_BYTES);
        assert!(wide.len() > MAX_LOCK_OWNER_BYTES - 2);
        assert!(wide.chars().all(|character| character == 'é'));
        let short = bounded_lock_owner(String::from("http://owner"));
        assert_eq!(short, "http://owner");
    }

    #[test]
    fn lock_table_takes_at_most_its_cap() {
        let mut locks = std::collections::HashMap::new();
        assert!(lock_table_has_capacity(&locks));
        for index in 0..MAX_DAV_LOCKS {
            locks.insert((PathBuf::from("share"), index.to_string()), dummy_lock());
        }
        assert!(!lock_table_has_capacity(&locks));
    }

    /// The existing prefix keys by its canonical on-disk path: a symlink
    /// alias and its target share one lock key, while a different file
    /// keeps its own.
    #[tokio::test]
    async fn lock_keys_follow_the_canonical_on_disk_path() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("share");
        std::fs::create_dir_all(root.join("real")).expect("real dir");
        std::fs::write(root.join("real/file.txt"), b"x").expect("file");
        if !reims_testkit::make_symlink(&root.join("real"), &root.join("alias")) {
            return;
        }
        let via_alias = lock_key(&root, &owned(&["alias", "file.txt"]), false).await;
        let via_real = lock_key(&root, &owned(&["real", "file.txt"]), false).await;
        assert_eq!(via_alias, via_real);
        let other = lock_key(&root, &owned(&["real", "other.txt"]), false).await;
        assert_ne!(via_alias, other);
    }

    /// An existing component keyed with another spelling still matches: the
    /// canonical on-disk spelling replaces the sent one.
    #[tokio::test]
    async fn lock_keys_canonicalize_the_on_disk_spelling() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("share");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::write(root.join("Mixed.txt"), b"x").expect("file");
        let canonical = lock_key(&root, &owned(&["Mixed.txt"]), false).await;
        // On a case-sensitive filesystem the other spelling is a different
        // (missing) file, so only the on-disk spelling must match itself.
        assert_eq!(
            lock_key(&root, &owned(&["Mixed.txt"]), false).await,
            canonical
        );
        // When the filesystem aliases the spelling (case-insensitive roots
        // above all), the canonical key unifies it; otherwise it stays a
        // distinct file.
        let other_spelling = lock_key(&root, &owned(&["mixed.txt"]), false).await;
        if root.join("mixed.txt").exists() {
            assert_eq!(other_spelling, canonical);
        } else {
            assert_ne!(other_spelling, canonical);
        }
        // A missing leaf keeps the folded fallback and stays a child key.
        let child = lock_key(&root, &owned(&["Mixed.txt", "new.txt"]), false).await;
        assert_eq!(child.0, canonical.0);
        assert!(child.1.starts_with(&format!("{}/", canonical.1)));
    }
}
