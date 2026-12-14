//! Path normalization for comparisons: the longest existing ancestor
//! of a path, canonicalized, with the non-existent remainder appended
//! unchanged.
//!
//! The same folder can be spelled several ways — most importantly on
//! Windows, where a path built from `%TEMP%` may carry the 8.3 short
//! form (`C:\Users\RUNNER~1\...`) while `fs::canonicalize` returns the
//! long form (`C:\Users\runneradmin\...`), and where canonicalize
//! prefixes a verbatim `\\?\` marker. Comparing such spellings as
//! strings (or as `Path`s) never matches, so containment and prefix
//! checks normalize both sides through [`normalize_existing_ancestor`]
//! first: the existing prefix collapses to the one canonical spelling
//! the filesystem itself reports, and the remainder — which names
//! files that may not exist (yet) — rides along verbatim.

use std::path::{Path, PathBuf};

/// Normalizes `path` for comparison against other paths to the same
/// place: canonicalizes the longest existing ancestor of `path`
/// (the path itself when it exists), appends the remaining suffix
/// unchanged, and drops the Windows verbatim prefix (`\\?\`,
/// `\\?\UNC\`) `fs::canonicalize` would otherwise leave on the
/// result.
///
/// A relative path resolves against the current directory — through
/// its longest existing ancestor, or the current directory itself
/// when no ancestor exists — so the result is absolute whenever the
/// current directory can be canonicalized. An empty path stays empty,
/// and a path with no existing ancestor at all (and no canonicalizable
/// current directory) is returned unchanged apart from the verbatim
/// prefix strip.
///
/// The normalization is idempotent: normalizing an already-normalized
/// path returns it unchanged.
#[must_use]
pub fn normalize_existing_ancestor(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        return path.to_path_buf();
    }
    for ancestor in path.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        if let Ok(canonical) = std::fs::canonicalize(ancestor) {
            let base = strip_verbatim_prefix(canonical);
            return match path.strip_prefix(ancestor) {
                Ok(rest) if !rest.as_os_str().is_empty() => base.join(rest),
                _ => base,
            };
        }
    }
    // A relative path with no existing ancestor: the current
    // directory is the implied ancestor (its `ancestors()` tail is
    // the empty path, skipped above).
    if let Ok(current) = std::fs::canonicalize(".") {
        return strip_verbatim_prefix(current).join(path);
    }
    strip_verbatim_prefix(path.to_path_buf())
}

/// Drops the Windows verbatim prefix (`\\?\`, `\\?\UNC\`) from a
/// canonicalized path: `\\?\C:\...` becomes `C:\...` and
/// `\\?\UNC\server\share\...` becomes `\\server\share\...`. Paths
/// without the prefix (every non-Windows canonicalization) pass
/// through unchanged.
fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let text = path.display().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

#[cfg(test)]
mod tests {
    use super::normalize_existing_ancestor;
    use std::path::{Path, PathBuf};

    /// A non-existent tail under an existing ancestor: the ancestor
    /// canonicalizes (collapsing any 8.3 short-name or symlink
    /// spelling of the temp dir to the filesystem's own form) and
    /// the tail rides along verbatim. This is the structure the
    /// data-migration repair relies on for a stored path whose
    /// final file may not exist.
    #[test]
    fn nonexistent_tail_keeps_its_shape_under_the_canonical_ancestor() {
        let tail = Path::new("reims-normalize-nonexistent/nested/file.txt");
        let input = std::env::temp_dir().join(tail);
        let normalized = normalize_existing_ancestor(&input);
        assert!(
            normalized.ends_with(tail),
            "tail survives verbatim: {}",
            normalized.display()
        );
        assert_eq!(
            normalized,
            normalize_existing_ancestor(&std::env::temp_dir()).join(tail),
            "the existing ancestor is the canonical temp dir"
        );
        assert!(normalized.is_absolute(), "{}", normalized.display());
    }

    /// An existing path normalizes to its canonical form with no
    /// verbatim prefix, and the normalization is idempotent —
    /// including over a path that was already normalized.
    #[test]
    fn existing_paths_normalize_idempotently_without_a_verbatim_prefix() {
        let temp = std::env::temp_dir();
        let once = normalize_existing_ancestor(&temp);
        assert!(once.exists(), "{}", once.display());
        assert!(
            !once.display().to_string().starts_with(r"\\?\"),
            "verbatim prefix stripped: {}",
            once.display()
        );
        assert_eq!(normalize_existing_ancestor(&once), once);
        let with_tail = once.join("reims-normalize-nonexistent/file.txt");
        assert_eq!(normalize_existing_ancestor(&with_tail), with_tail);
    }

    /// A relative path with no existing ancestor resolves against
    /// the canonical current directory, and an empty path stays
    /// empty (the `ancestors()` tail must not absolutize it).
    #[test]
    fn relative_paths_resolve_against_the_current_directory() {
        let relative = Path::new("reims-normalize-nonexistent/file.txt");
        let normalized = normalize_existing_ancestor(relative);
        assert!(normalized.is_absolute(), "{}", normalized.display());
        assert!(normalized.ends_with(relative), "{}", normalized.display());
        assert_eq!(normalize_existing_ancestor(Path::new("")), PathBuf::new());
    }
}
