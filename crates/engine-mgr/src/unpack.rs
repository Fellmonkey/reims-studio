//! Safe extraction of CI-built `.tar.zst` engine archives.
//!
//! Only regular files and directories are extracted. Symlinks, hard links,
//! device nodes, FIFOs and sparse entries are rejected outright: an archive
//! must never be able to create a link that escapes the destination folder.

use std::path::{Component, Path};

use tar::{Archive, EntryType};
use zstd::stream::read::Decoder;

use crate::manager::EngineError;

fn validate_entry_path(path: &Path) -> Result<(), EngineError> {
    // The archive producer (`find . -type f` in pack.sh) writes entry names
    // with a leading `./` and a `"."` directory entry. `CurDir` is harmless,
    // so only `..`, absolute paths and prefixes are unsafe.
    let has_normal_component = path
        .components()
        .any(|component| matches!(component, Component::Normal(_)));
    let unsafe_path = !has_normal_component && path != Path::new(".")
        || reims_core::contracts::has_windows_prefix(&path.to_string_lossy())
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        });
    if unsafe_path {
        return Err(EngineError::UnsafePath(path.display().to_string()));
    }
    Ok(())
}

/// Strips a harmless leading `./` so `tar` unpacks into `destination` cleanly.
fn strip_curdir(path: &Path) -> std::borrow::Cow<'_, Path> {
    match path.components().next() {
        Some(Component::CurDir) => {
            let mut stripped = path.components().skip(1).collect::<Vec<_>>();
            while let Some(Component::CurDir) = stripped.first() {
                stripped.remove(0);
            }
            if stripped.is_empty() {
                std::borrow::Cow::Borrowed(Path::new("."))
            } else {
                std::borrow::Cow::Owned(stripped.iter().collect())
            }
        }
        _ => std::borrow::Cow::Borrowed(path),
    }
}

/// Restores the tar header mode (masked to permission bits) on Unix.
///
/// Engine bundles carry executables (`qemu-system-*`, `reims-ctl`, ...);
/// without this the extracted files keep `File::create`'s default mode and
/// every spawn fails with `EACCES` on Linux. Windows has no POSIX mode bits
/// to restore, so this is a no-op there and unpacking stays byte-identical.
#[cfg(unix)]
fn apply_tar_mode(path: &Path, mode: Result<u32, std::io::Error>) -> Result<(), EngineError> {
    use std::os::unix::fs::PermissionsExt;

    // `Header::mode` parses the octal field and can fail on a malformed
    // header; on Unix that is an invalid archive, not a silent 0o000.
    let mode = mode.map_err(|source| EngineError::InvalidArchive(source.to_string()))?;
    let permissions = std::fs::Permissions::from_mode(mode & 0o777);
    std::fs::set_permissions(path, permissions).map_err(|source| EngineError::io(path, source))
}

#[cfg(not(unix))]
fn apply_tar_mode(_path: &Path, _mode: Result<u32, std::io::Error>) -> Result<(), EngineError> {
    Ok(())
}

fn validate_entry_type(path: &Path, entry_type: EntryType) -> Result<(), EngineError> {
    // Directories are part of the expected layout and `unpack_in` creates them
    // inside the destination. Everything else either carries no file data
    // (links) or is meaningless in an engine bundle (devices, FIFOs).
    if entry_type.is_file() || entry_type.is_dir() {
        return Ok(());
    }
    Err(EngineError::InvalidArchive(format!(
        "unsupported tar entry type {:?} for {}",
        entry_type,
        path.display()
    )))
}

/// Unpacks a verified engine archive into `destination`.
///
/// Every entry must be a relative path without `..`, a root or a Windows
/// prefix, and must be a regular file or a directory. The caller must call
/// [`crate::verify_archive`] first.
///
/// # Errors
///
/// Returns [`EngineError::InvalidArchive`] for a broken stream or a
/// non-regular entry type, and [`EngineError::UnsafePath`] for path traversal
/// attempts.
pub fn unpack_tar_zst(archive: &Path, destination: &Path) -> Result<(), EngineError> {
    let file = std::fs::File::open(archive).map_err(|source| EngineError::io(archive, source))?;
    let decoder =
        Decoder::new(file).map_err(|source| EngineError::InvalidArchive(source.to_string()))?;
    std::fs::create_dir_all(destination).map_err(|source| EngineError::io(destination, source))?;
    let mut tar = Archive::new(decoder);
    let entries = tar
        .entries()
        .map_err(|source| EngineError::InvalidArchive(source.to_string()))?;
    for entry in entries {
        let mut entry = entry.map_err(|source| EngineError::InvalidArchive(source.to_string()))?;
        let path = entry
            .path()
            .map_err(|source| EngineError::InvalidArchive(source.to_string()))?;
        validate_entry_path(&path)?;
        validate_entry_type(&path, entry.header().entry_type())?;
        // The producer's `"."` directory entry has nothing to extract.
        if path == Path::new(".") {
            continue;
        }
        let relative = strip_curdir(&path);
        let target = destination.join(&relative);
        let mode = entry.header().mode();
        if entry.header().entry_type().is_dir() {
            std::fs::create_dir_all(&target).map_err(|source| EngineError::io(&target, source))?;
            apply_tar_mode(&target, mode)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|source| EngineError::io(parent, source))?;
        }
        {
            let mut output = std::fs::File::create(&target)
                .map_err(|source| EngineError::io(&target, source))?;
            std::io::copy(&mut entry, &mut output)
                .map_err(|source| EngineError::io(&target, source))?;
        }
        apply_tar_mode(&target, mode)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
