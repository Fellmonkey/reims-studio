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

/// The portable root: `$REIMS_STUDIO_PORTABLE_DIR` when set (see
/// [`crate::constants::PORTABLE_DIR_ENV`]), otherwise the current directory.
pub(crate) fn portable_root() -> PathBuf {
    std::env::var_os(crate::constants::PORTABLE_DIR_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

#[cfg(test)]
mod tests {
    use crate::fsutil::write_atomic;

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
}
