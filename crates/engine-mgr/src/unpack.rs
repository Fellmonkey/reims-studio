//! Safe extraction of CI-built `.tar.zst` engine archives.
//!
//! Only regular files and directories are extracted. Symlinks, hard links,
//! device nodes, FIFOs and sparse entries are rejected outright: an archive
//! must never be able to create a link that escapes the destination folder.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use reims_core::units::hex_lower;
use sha2::{Digest, Sha256};
use tar::{Archive, EntryType};
use zstd::stream::read::Decoder;

use crate::manager::EngineError;

/// Read buffer reused for every extracted file.
///
/// `std::io::copy` would run on an 8 KiB stack buffer, turning a bundle with
/// hundreds of megabytes into thousands of small reads and writes; one
/// shared buffer amortizes both sides of the copy.
const COPY_BUFFER_BYTES: usize = 256 * 1024;

/// Distinguishes backup siblings created by this process.
static SIBLING_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Returns a hidden, unique sibling of `destination` for a backup tree, so a
/// crash never collides with the next attempt.
fn unique_sibling(destination: &Path, tag: &str) -> PathBuf {
    let sequence = SIBLING_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let suffix = format!("{tag}-{}-{sequence}", std::process::id());
    match destination.file_name() {
        Some(name) => {
            let mut sibling = OsString::from(".");
            sibling.push(name);
            sibling.push(".");
            sibling.push(suffix);
            destination.with_file_name(sibling)
        }
        None => destination.join(format!(".engine.{suffix}")),
    }
}

/// Returns the hidden staging sibling of `destination`.
///
/// The name is deterministic, unlike a backup's: the next attempt must find
/// (and clear) a staging tree left by a crashed one instead of leaking it
/// forever under a fresh unique name.
fn staging_sibling(destination: &Path) -> PathBuf {
    match destination.file_name() {
        Some(name) => {
            let mut sibling = OsString::from(".");
            sibling.push(name);
            sibling.push(".staging");
            destination.with_file_name(sibling)
        }
        None => destination.join(".engine.staging"),
    }
}

/// File-name prefix shared by every backup sibling of `destination`.
fn backup_prefix(destination: &Path) -> Option<String> {
    let name = destination.file_name()?;
    Some(format!(".{}.backup-", name.to_string_lossy()))
}

/// Restores the newest `.backup-*` sibling when `destination` is absent.
///
/// A commit parks the old tree under a backup name before renaming the new
/// one in; a crash in between leaves the destination missing. Without this
/// recovery the next attempt installs a fresh tree and abandons the previous
/// install under the backup name forever.
fn restore_backup(destination: &Path) -> Result<(), EngineError> {
    if destination.exists() {
        return Ok(());
    }
    let Some(prefix) = backup_prefix(destination) else {
        return Ok(());
    };
    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut backups: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(parent)
        .map_err(|source| EngineError::io(parent, source))?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, entry.path()))
        })
        .collect();
    // The newest backup is the most recent install; older ones stay put so a
    // recovery never deletes a tree it did not restore.
    backups.sort_by_key(|backup| std::cmp::Reverse(backup.0));
    if let Some((_, backup)) = backups.first() {
        std::fs::rename(backup, destination)
            .map_err(|source| EngineError::io(destination, source))?;
    }
    Ok(())
}

/// Validates one archive entry name and returns where to extract it,
/// relative to the destination.
///
/// A single component pass drops the producer's harmless `./` prefixes and
/// rejects `..`, roots, prefixes and drive-relative names. Windows already
/// parses `C:` as a [`Component::Prefix`]; on every other host the raw string
/// needs the explicit check.
fn relative_entry_path(path: &Path) -> Result<PathBuf, EngineError> {
    #[cfg(not(windows))]
    if reims_core::contracts::has_windows_prefix(&path.to_string_lossy()) {
        return Err(EngineError::UnsafePath(path.display().to_string()));
    }
    let mut relative = PathBuf::new();
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                has_normal = true;
                relative.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(EngineError::UnsafePath(path.display().to_string()));
            }
        }
    }
    // The producer's `"."` root marker has nothing to extract and is the only
    // name allowed to have no normal component; an empty name is not.
    if !has_normal && path != Path::new(".") {
        return Err(EngineError::UnsafePath(path.display().to_string()));
    }
    Ok(relative)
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
    let mode = mode.map_err(|source| EngineError::InvalidArchive(source.to_string()))? & 0o777;
    let current = std::fs::metadata(path)
        .map_err(|source| EngineError::io(path, source))?
        .permissions()
        .mode()
        & 0o777;
    // The freshly created file or directory usually already carries the
    // header mode through the umask; a chmod is only needed when it does not.
    if current == mode {
        return Ok(());
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(|source| EngineError::io(path, source))
}

#[cfg(not(unix))]
fn apply_tar_mode(_path: &Path, _mode: Result<u32, std::io::Error>) -> Result<(), EngineError> {
    Ok(())
}

fn validate_entry_type(path: &Path, entry_type: EntryType) -> Result<(), EngineError> {
    // Directories are part of the expected layout and are created inside the
    // destination. Everything else either carries no file data (links) or is
    // meaningless in an engine bundle (devices, FIFOs).
    if entry_type.is_file() || entry_type.is_dir() {
        return Ok(());
    }
    Err(EngineError::InvalidArchive(format!(
        "unsupported tar entry type {:?} for {}",
        entry_type,
        path.display()
    )))
}

/// Creates `directory` unless the previous entry already created it.
///
/// Archives are written directory by directory, so consecutive entries share
/// a parent; remembering the last one saves a `create_dir_all` per file.
fn ensure_directory(directory: &Path, last: &mut Option<PathBuf>) -> Result<(), EngineError> {
    if last.as_deref() == Some(directory) {
        return Ok(());
    }
    std::fs::create_dir_all(directory).map_err(|source| EngineError::io(directory, source))?;
    *last = Some(directory.to_path_buf());
    Ok(())
}

/// Copies one entry through the shared buffer into the already created file.
fn copy_entry(
    entry: &mut impl Read,
    output: &mut impl Write,
    buffer: &mut [u8],
) -> std::io::Result<()> {
    loop {
        let read = entry.read(buffer)?;
        if read == 0 {
            return Ok(());
        }
        output.write_all(&buffer[..read])?;
    }
}

fn invalid_archive(source: std::io::Error) -> EngineError {
    EngineError::InvalidArchive(source.to_string())
}

/// Extracts every entry of `reader` into `destination` and returns the reader.
///
/// Shared by the plain and the verifying entry points so both apply the same
/// path, entry-type and mode rules.
fn unpack_stream<R: Read>(reader: R, destination: &Path) -> Result<R, EngineError> {
    std::fs::create_dir_all(destination).map_err(|source| EngineError::io(destination, source))?;
    let mut tar = Archive::new(reader);
    let mut copy_buffer = vec![0_u8; COPY_BUFFER_BYTES];
    let mut last_directory: Option<PathBuf> = None;
    {
        let entries = tar.entries().map_err(invalid_archive)?;
        for entry in entries {
            let mut entry = entry.map_err(invalid_archive)?;
            let path = entry.path().map_err(invalid_archive)?;
            let relative = relative_entry_path(&path)?;
            validate_entry_type(&path, entry.header().entry_type())?;
            if relative.as_os_str().is_empty() {
                // The producer's `"."` root marker has nothing to extract.
                continue;
            }
            let target = destination.join(&relative);
            let mode = entry.header().mode();
            if entry.header().entry_type().is_dir() {
                ensure_directory(&target, &mut last_directory)?;
                apply_tar_mode(&target, mode)?;
                continue;
            }
            if let Some(parent) = target.parent() {
                ensure_directory(parent, &mut last_directory)?;
            }
            let mut output = std::fs::File::create(&target)
                .map_err(|source| EngineError::io(&target, source))?;
            copy_entry(&mut entry, &mut output, &mut copy_buffer)
                .map_err(|source| EngineError::io(&target, source))?;
            // File writes are unbuffered, but flushing documents that every
            // byte lands before the mode is restored.
            output
                .flush()
                .map_err(|source| EngineError::io(&target, source))?;
            drop(output);
            apply_tar_mode(&target, mode)?;
        }
    }
    Ok(tar.into_inner())
}

/// Removes a file or directory tree, best effort.
fn remove_path(path: &Path) {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            let _ = std::fs::remove_dir_all(path);
        }
        Ok(_) => {
            let _ = std::fs::remove_file(path);
        }
        Err(_) => {}
    }
}

/// Moves the verified staging tree onto `destination`.
///
/// The final rename is atomic. An existing destination is first parked under
/// a backup sibling (a reinstall must not merge stale files into the new
/// bundle), restored when the commit fails, and deleted after success.
fn commit_staging(staging: &Path, destination: &Path) -> Result<(), EngineError> {
    if let Some(parent) = destination.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|source| EngineError::io(parent, source))?;
    }
    // A crashed commit may have parked the old tree under a backup name:
    // put it back first so a failed install never costs the previous one.
    restore_backup(destination)?;
    if !destination.exists() {
        return std::fs::rename(staging, destination)
            .map_err(|source| EngineError::io(destination, source));
    }
    let backup = unique_sibling(destination, "backup");
    std::fs::rename(destination, &backup).map_err(|source| EngineError::io(destination, source))?;
    match std::fs::rename(staging, destination) {
        Ok(()) => {
            remove_path(&backup);
            Ok(())
        }
        Err(source) => {
            if let Err(restore) = std::fs::rename(&backup, destination) {
                // Both failures matter: the install is broken and the
                // previous tree is still parked under the backup name.
                return Err(EngineError::io(
                    destination,
                    std::io::Error::new(
                        source.kind(),
                        format!(
                            "{source}; restoring the previous install from {} failed: {restore}",
                            backup.display()
                        ),
                    ),
                ));
            }
            Err(EngineError::io(destination, source))
        }
    }
}

/// A reader that feeds every byte it pulls from the archive into SHA256.
struct HashingReader<R> {
    inner: R,
    hasher: Sha256,
}

impl<R> HashingReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
        }
    }

    /// Returns the lowercase digest of everything read so far.
    fn finish(self) -> String {
        hex_lower(&self.hasher.finalize())
    }
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.hasher.update(&buffer[..read]);
        Ok(read)
    }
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
    let decoder = Decoder::new(file).map_err(invalid_archive)?;
    unpack_stream(decoder, destination)?;
    Ok(())
}

/// Verifies and unpacks an engine archive in a single pass.
///
/// Unlike [`crate::verify_archive`] followed by [`unpack_tar_zst`], the
/// archive file is read once: a hashing reader wraps it, the entries are
/// decoded into a staging sibling of `destination`, and the tree is renamed
/// into place only when the SHA256 digest matches `expected` (compared
/// ASCII case-insensitively, like [`crate::verify_archive`]). A mismatch
/// deletes the staging tree, so a corrupted archive installs nothing and an
/// existing destination is left untouched.
///
/// # Errors
///
/// Returns [`EngineError::HashMismatch`] for a corrupted or replaced asset,
/// [`EngineError::InvalidArchive`] for a broken stream or a non-regular
/// entry type, [`EngineError::UnsafePath`] for path traversal attempts, and
/// [`EngineError::Io`] for a file operation failure.
pub fn unpack_verified_tar_zst(
    archive: &Path,
    destination: &Path,
    expected: &str,
) -> Result<(), EngineError> {
    let file = std::fs::File::open(archive).map_err(|source| EngineError::io(archive, source))?;
    let decoder = Decoder::new(HashingReader::new(file)).map_err(invalid_archive)?;
    let staging = staging_sibling(destination);
    if staging.exists() {
        std::fs::remove_dir_all(&staging).map_err(|source| EngineError::io(&staging, source))?;
    }
    let decoder = match unpack_stream(decoder, &staging) {
        Ok(decoder) => decoder,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(error);
        }
    };
    // The tar reader stops at the end-of-archive marker and can leave
    // compressed bytes unread; draining the rest of the file makes the digest
    // cover exactly what verify_archive would have hashed.
    let mut buffered = decoder.into_inner();
    std::io::copy(&mut buffered, &mut std::io::sink())
        .map_err(|source| EngineError::io(archive, source))?;
    let actual = buffered.into_inner().finish();
    if !actual.eq_ignore_ascii_case(expected) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(EngineError::HashMismatch {
            expected: expected.to_owned(),
            actual,
        });
    }
    // A failed commit leaves the verified tree in staging; the next attempt
    // clears it before unpacking, so do not destroy the only good copy here.
    commit_staging(&staging, destination)
}

#[cfg(test)]
mod tests;
