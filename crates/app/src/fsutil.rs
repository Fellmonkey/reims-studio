//! Atomic replacement for user-visible configuration files.
//!
//! Writing in place can leave a truncated file after a crash or power loss.
//! A sibling temporary file plus `rename` makes the update all-or-nothing.

use std::io::{Error, ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::error::{AppError, AppResult};

/// Serializes `value` as TOML and replaces `path` atomically.
///
/// # Errors
///
/// Returns the serialization or atomic-write failure.
pub(crate) fn write_toml<T: serde::Serialize>(path: &Path, value: &T) -> AppResult<()> {
    let text = toml::to_string(value)?;
    write_atomic(path, text.as_bytes()).map_err(AppError::io)
}

/// Replaces `path` with `contents`, leaving the old file intact on failure.
pub(crate) fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "path has no file name"))?;
    let temporary = path.with_file_name(format!(".{}.tmp", name.to_string_lossy()));
    {
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
    }
    if let Err(error) = std::fs::rename(&temporary, path) {
        // Best effort: the temporary file is abandoned and must not mask the
        // rename failure that is returned below.
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    Ok(())
}

/// `path` with `.{suffix}` appended: `disk.qcow2` + `compact.tmp` is
/// `disk.qcow2.compact.tmp`.
pub(crate) fn sibling_path(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}.{}", path.to_string_lossy(), suffix))
}

/// Writes `contents` to the staged sibling of `path` ([`sibling_path`] with
/// suffix `tmp`) and syncs it, returning the staged path without renaming it
/// into place.
///
/// Unlike [`write_atomic`] (whose temporary is `.{name}.tmp` and which renames
/// immediately), the staged name and the rename moment stay with the caller:
/// suspend's crash recovery looks for exactly `suspend.json.tmp` beside the
/// state file and publishes the pair state-first, so the metadata rename must
/// wait until the state rename has happened. The `sync_all` (which the old
/// hand-rolled staging writes lacked) only strengthens that durability; the
/// rename order itself is the caller's and is unchanged.
///
/// # Errors
///
/// Returns the create, write, or sync failure of the staged file.
pub(crate) fn stage_bytes(path: &Path, contents: &[u8]) -> std::io::Result<PathBuf> {
    let staged = sibling_path(path, "tmp");
    {
        let mut file = std::fs::File::create(&staged)?;
        file.write_all(contents)?;
        file.sync_all()?;
    }
    Ok(staged)
}

/// The portable root: `$REIMS_STUDIO_PORTABLE_DIR` when set (see
/// [`crate::constants::PORTABLE_DIR_ENV`]), otherwise the current directory.
pub(crate) fn portable_root() -> PathBuf {
    std::env::var_os(crate::constants::PORTABLE_DIR_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

#[cfg(test)]
mod tests {
    use crate::fsutil::{sibling_path, stage_bytes, write_atomic};
    use std::path::Path;

    #[test]
    fn replaces_contents_and_leaves_no_temporary_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("settings.toml");
        std::fs::write(&path, "old").expect("seed");
        write_atomic(&path, b"new").expect("replace");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "new");
        let leftover: Vec<_> = std::fs::read_dir(directory.path())
            .expect("list")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover.is_empty());
    }

    #[test]
    fn sibling_path_appends_the_suffix_to_the_full_name() {
        assert_eq!(
            sibling_path(Path::new("disk.qcow2"), "compact.tmp"),
            Path::new("disk.qcow2.compact.tmp")
        );
        assert_eq!(
            sibling_path(Path::new("dir/suspend.json"), "tmp"),
            Path::new("dir/suspend.json.tmp")
        );
    }

    #[test]
    fn stage_bytes_writes_the_sibling_tmp_without_publishing() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("suspend.json");
        let staged = stage_bytes(&path, b"meta").expect("stage");
        assert_eq!(staged, sibling_path(&path, "tmp"));
        assert_eq!(std::fs::read(&staged).expect("read staged"), b"meta");
        assert!(!path.exists(), "staging must not publish the destination");
        // A second stage truncates instead of appending.
        stage_bytes(&path, b"x").expect("restage");
        assert_eq!(std::fs::read(&staged).expect("read staged"), b"x");
    }
}
