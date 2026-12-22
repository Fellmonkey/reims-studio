//! Safe extraction of CI-built `.tar.zst` engine archives.
//!
//! Only regular files and directories are extracted. Symlinks, hard links,
//! device nodes, FIFOs and sparse entries are rejected outright: an archive
//! must never be able to create a link that escapes the destination folder.
//!
//! Both entry points extract into a fresh staging sibling and rename it into
//! place, so `destination` is either the previous complete tree or the new
//! complete tree, never a half-extracted mix. Installs into one destination
//! are serialized with an OS file lock; the lock is the open handle, so the
//! OS releases it even after a crash, and the empty lock file stays behind as
//! a hidden sibling.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use reims_core::contracts::has_windows_prefix;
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

/// Name of the bundle manifest, written durably last.
const MANIFEST_FILE: &str = "manifest.json";

/// Largest decompressed-to-compressed expansion accepted from an archive.
///
/// Engine bundles are binaries and compress a few times; a long-name or PAX
/// header can declare a payload of many gigabytes inside a tiny archive, and
/// the tar reader buffers that payload before it looks at it. The budget is
/// derived from the archive size, so a small archive cannot expand far.
const MAX_EXPANSION_RATIO: u64 = 32;

/// Budget floor for very small archives (fixtures, metadata-only bundles).
const MIN_DECOMPRESSED_BUDGET: u64 = 16 * 1024 * 1024;

/// Maximum zstd back-reference window (128 MiB).
///
/// A frame header can ask for a huge window that the decoder allocates up
/// front; capping it keeps a crafted archive from reserving gigabytes.
const ZSTD_WINDOW_LOG_MAX: u32 = 27;

/// How long an install waits for another install of the same destination.
const INSTALL_LOCK_TIMEOUT: Duration = Duration::from_secs(600);

/// Pause between attempts to take the install lock.
const INSTALL_LOCK_RETRY: Duration = Duration::from_millis(10);

/// Distinguishes backup siblings created by this process.
static SIBLING_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Returns a hidden sibling of `destination` named `.{name}.{suffix}`.
fn hidden_sibling(destination: &Path, suffix: &str) -> PathBuf {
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

/// Returns a hidden, unique sibling of `destination` for a backup tree, so a
/// crash never collides with the next attempt.
fn unique_sibling(destination: &Path, tag: &str) -> PathBuf {
    let sequence = SIBLING_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    hidden_sibling(
        destination,
        &format!("{tag}-{}-{sequence}", std::process::id()),
    )
}

/// Returns the hidden staging sibling of `destination`.
///
/// The name is deterministic, unlike a backup's: the next attempt must find
/// (and clear) a staging tree left by a crashed one instead of leaking it
/// forever under a fresh unique name. The install lock serializes access, so
/// no other installer can own this tree.
fn staging_sibling(destination: &Path) -> PathBuf {
    hidden_sibling(destination, "staging")
}

/// File that records which backup a commit parked.
fn journal_sibling(destination: &Path) -> PathBuf {
    hidden_sibling(destination, "commit")
}

/// File the install lock is taken on.
fn lock_sibling(destination: &Path) -> PathBuf {
    hidden_sibling(destination, "lock")
}

/// File-name prefix shared by every backup sibling of `destination`.
fn backup_prefix(destination: &Path) -> Option<String> {
    let name = destination.file_name()?;
    Some(format!(".{}.backup-", name.to_string_lossy()))
}

/// Parent directory to operate in, treating an empty parent as the current one.
fn parent_of(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Whether `path` exists as any directory entry, including a dangling link.
fn path_exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// How an attempt to take the install lock ended.
enum LockAttempt {
    Acquired(File),
    Busy,
}

/// Opens the lock file and takes an exclusive OS lock, or reports it held.
///
/// On Unix the lock is `flock(2)` on the open descriptor; on Windows it is a
/// handle opened with no sharing. Either way the OS releases it when the
/// handle closes, even after a crash.
fn try_lock(path: &Path) -> std::io::Result<LockAttempt> {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;

        #[expect(
            unsafe_code,
            reason = "flock is the OS advisory lock and std exposes no file locking"
        )]
        // SAFETY: the declaration mirrors `flock(2)` from libc, which the Rust
        // standard library already links; it takes plain integers and no
        // pointers.
        unsafe extern "C" {
            fn flock(fd: i32, operation: i32) -> i32;
        }
        /// Exclusive lock.
        const LOCK_EX: i32 = 2;
        /// Fail instead of blocking.
        const LOCK_NB: i32 = 4;

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        // SAFETY: `flock` only reads the descriptor number and the operation
        // bits; the descriptor stays open for the call and, on success, for
        // the lifetime of the returned guard.
        #[expect(
            unsafe_code,
            reason = "flock is the only std-only way to take an OS file lock"
        )]
        let result = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
        if result == 0 {
            return Ok(LockAttempt::Acquired(file));
        }
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::WouldBlock {
            Ok(LockAttempt::Busy)
        } else {
            Err(error)
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;

        /// Share no access while the handle is open.
        const NO_SHARING: u32 = 0;
        /// `ERROR_SHARING_VIOLATION`: another handle already holds the file.
        const SHARING_VIOLATION: i32 = 32;

        match OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(NO_SHARING)
            .open(path)
        {
            Ok(file) => Ok(LockAttempt::Acquired(file)),
            Err(error) if error.raw_os_error() == Some(SHARING_VIOLATION) => Ok(LockAttempt::Busy),
            Err(error) => Err(error),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "file locking is not implemented for this host",
        ))
    }
}

/// Exclusive install lock for one destination, held while the handle is open.
struct InstallLock {
    /// The lock lives in the handle; the field is never read.
    _file: File,
}

impl InstallLock {
    /// Waits up to [`INSTALL_LOCK_TIMEOUT`] for another install to finish.
    fn acquire(destination: &Path) -> Result<Self, EngineError> {
        let path = lock_sibling(destination);
        let parent = parent_of(&path);
        std::fs::create_dir_all(parent).map_err(|source| EngineError::io(parent, source))?;
        let deadline = Instant::now() + INSTALL_LOCK_TIMEOUT;
        loop {
            match try_lock(&path).map_err(|source| EngineError::io(&path, source))? {
                LockAttempt::Acquired(file) => return Ok(Self { _file: file }),
                LockAttempt::Busy if Instant::now() < deadline => {
                    std::thread::sleep(INSTALL_LOCK_RETRY);
                }
                LockAttempt::Busy => {
                    return Err(EngineError::io(
                        &path,
                        std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "another install has held the engine lock for too long",
                        ),
                    ));
                }
            }
        }
    }
}

/// Removes a tree on drop unless disarmed.
///
/// Every error after the staging tree is created goes through this guard, so
/// no early return can leave a half-extracted tree behind.
struct Cleanup<'a> {
    path: &'a Path,
    armed: bool,
}

impl<'a> Cleanup<'a> {
    fn new(path: &'a Path) -> Self {
        Self { path, armed: true }
    }

    /// Keeps the tree: the commit renamed it into place.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        if self.armed {
            // Best effort: a leftover staging tree is cleared by the next
            // install under the same lock.
            let _ = remove_path(self.path);
        }
    }
}

/// Grants the owner write and search access so a tree can be removed.
///
/// Archive modes such as `0555` or `000` are restored on purpose, so a naive
/// `remove_dir_all` would fail on Windows (read-only attribute) and on Unix
/// (a `000` directory cannot be traversed). A directory is opened up before
/// it is listed, then its children are fixed, so every level becomes
/// reachable.
fn make_tree_removable(path: &Path) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    let file_type = metadata.file_type();
    if file_type.is_dir() {
        // Grant access before listing: a `000` directory cannot be read or
        // entered otherwise, so its children would never be reached.
        grant_owner_access(path, true);
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                make_tree_removable(&entry.path());
            }
        }
    } else if file_type.is_file() {
        grant_owner_access(path, false);
    }
}

/// Adds owner access to one entry.
#[cfg(unix)]
fn grant_owner_access(path: &Path, directory: bool) {
    use std::os::unix::fs::PermissionsExt;

    let Ok(metadata) = std::fs::metadata(path) else {
        return;
    };
    let current = metadata.permissions().mode();
    let extra = if directory { 0o700 } else { 0o600 };
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(current | extra));
}

/// Clears the read-only attribute of one entry.
#[cfg(not(unix))]
#[expect(
    clippy::permissions_set_readonly_false,
    reason = "this branch is non-Unix, where the read-only attribute is exactly what blocks removal"
)]
fn grant_owner_access(path: &Path, _directory: bool) {
    let Ok(metadata) = std::fs::metadata(path) else {
        return;
    };
    let mut permissions = metadata.permissions();
    if permissions.readonly() {
        permissions.set_readonly(false);
        let _ = std::fs::set_permissions(path, permissions);
    }
}

/// Removes a file, link or directory tree, fixing archive modes first.
fn remove_path(path: &Path) -> std::io::Result<()> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let file_type = metadata.file_type();
    if file_type.is_dir() {
        make_tree_removable(path);
        std::fs::remove_dir_all(path)
    } else if file_type.is_symlink() {
        // A Windows directory symlink needs remove_dir; a file symlink (and
        // every dangling link) needs remove_file.
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(_) => std::fs::remove_dir(path),
        }
    } else {
        grant_owner_access(path, false);
        std::fs::remove_file(path)
    }
}

/// Restores the tar header mode (masked to permission bits) on Unix.
///
/// Engine bundles carry executables (`qemu-system-*`, `reims-ctl`, ...);
/// without this the extracted files keep `File::create`'s default mode and
/// every spawn fails with `EACCES` on Linux. Windows has no POSIX mode bits
/// to restore, so this is a no-op there and unpacking stays byte-identical.
#[cfg(unix)]
fn apply_tar_mode(path: &Path, mode: u32) -> Result<(), EngineError> {
    use std::os::unix::fs::PermissionsExt;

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
fn apply_tar_mode(_path: &Path, _mode: u32) -> Result<(), EngineError> {
    Ok(())
}

/// Parses a tar header mode. On Unix a malformed field is an invalid archive;
/// on Windows modes are not restored, so the old permissive behavior stays.
fn tar_mode(mode: Result<u32, std::io::Error>) -> Result<u32, EngineError> {
    #[cfg(unix)]
    {
        mode.map(|mode| mode & 0o777)
            .map_err(|source| EngineError::InvalidArchive(source.to_string()))
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        Ok(0)
    }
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

/// Validates one archive entry name and returns where to extract it,
/// relative to the destination.
///
/// A single component pass drops the producer's harmless `./` prefixes and
/// rejects `..`, roots, prefixes and drive-relative names. The raw string is
/// checked too, because a host that does not parse `C:` as a prefix would
/// otherwise accept a name that replaces the base when joined on Windows.
fn relative_entry_path(path: &Path) -> Result<PathBuf, EngineError> {
    if has_windows_prefix(&path.to_string_lossy()) {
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

/// Flushes one directory entry to disk on Unix; Windows has no std API for it.
fn sync_dir(path: &Path) -> Result<(), EngineError> {
    #[cfg(unix)]
    {
        let directory = File::open(path).map_err(|source| EngineError::io(path, source))?;
        directory
            .sync_all()
            .map_err(|source| EngineError::io(path, source))
    }
    #[cfg(not(unix))]
    {
        // File data is flushed by each file's `sync_all`; directory durability
        // is not exposed through std on Windows.
        let _ = path;
        Ok(())
    }
}

/// Flushes every directory of the tree, deepest first.
fn sync_tree_directories(directory: &Path) -> Result<(), EngineError> {
    #[cfg(unix)]
    {
        let entries =
            std::fs::read_dir(directory).map_err(|source| EngineError::io(directory, source))?;
        for entry in entries {
            let entry = entry.map_err(|source| EngineError::io(directory, source))?;
            let metadata = entry
                .metadata()
                .map_err(|source| EngineError::io(&entry.path(), source))?;
            if metadata.is_dir() {
                sync_tree_directories(&entry.path())?;
            }
        }
        sync_dir(directory)
    }
    #[cfg(not(unix))]
    {
        let _ = directory;
        Ok(())
    }
}

/// Extracts every entry of `reader` into `destination` and returns the reader.
///
/// Shared by the plain and the verifying entry points so both apply the same
/// path, entry-type, mode and durability rules. Directory modes are queued and
/// applied after every entry exists: a `0555` directory applied in place would
/// fail the creation of its children, and a `000` one would wedge cleanup.
fn unpack_stream<R: Read>(reader: R, destination: &Path) -> Result<R, EngineError> {
    std::fs::create_dir_all(destination).map_err(|source| EngineError::io(destination, source))?;
    let mut tar = Archive::new(reader);
    let mut copy_buffer = vec![0_u8; COPY_BUFFER_BYTES];
    let mut last_directory: Option<PathBuf> = None;
    let mut directory_modes: Vec<(PathBuf, u32)> = Vec::new();
    let mut deferred_manifests: Vec<(PathBuf, u32)> = Vec::new();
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
            let mode = tar_mode(entry.header().mode())?;
            if entry.header().entry_type().is_dir() {
                ensure_directory(&target, &mut last_directory)?;
                directory_modes.push((target, mode));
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
            // byte lands before the mode is restored and the file is synced.
            output
                .flush()
                .map_err(|source| EngineError::io(&target, source))?;
            if relative == Path::new(MANIFEST_FILE) {
                // The manifest is the engine's identity: sync it after every
                // other file, so a crash never leaves a durable manifest for
                // a tree whose payload is not durable yet.
                deferred_manifests.push((target, mode));
                continue;
            }
            output
                .sync_all()
                .map_err(|source| EngineError::io(&target, source))?;
            drop(output);
            apply_tar_mode(&target, mode)?;
        }
    }
    for (target, mode) in deferred_manifests {
        let output = OpenOptions::new()
            .write(true)
            .open(&target)
            .map_err(|source| EngineError::io(&target, source))?;
        output
            .sync_all()
            .map_err(|source| EngineError::io(&target, source))?;
        drop(output);
        apply_tar_mode(&target, mode)?;
    }
    sync_tree_directories(destination)?;
    // Deepest first: a read-only parent must not block the chmod of its
    // children (the children are chmodded before the parent).
    directory_modes.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
    for (path, mode) in directory_modes {
        apply_tar_mode(&path, mode)?;
    }
    Ok(tar.into_inner())
}

/// A reader that refuses to decompress past a byte budget.
struct BudgetReader<R> {
    inner: R,
    remaining: u64,
}

impl<R> BudgetReader<R> {
    fn new(inner: R, budget: u64) -> Self {
        Self {
            inner,
            remaining: budget,
        }
    }

    fn into_inner(self) -> R {
        self.inner
    }
}

impl<R: Read> Read for BudgetReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buffer)?;
        let bytes = u64::try_from(read)
            .map_err(|_| std::io::Error::other("read size does not fit in u64"))?;
        if bytes > self.remaining {
            self.remaining = 0;
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "engine archive expands past its decompressed-size budget",
            ));
        }
        self.remaining -= bytes;
        Ok(read)
    }
}

/// Decompressed-byte budget for one archive, derived from its compressed size.
fn decompressed_budget(archive: &Path) -> Result<u64, EngineError> {
    let compressed = std::fs::metadata(archive)
        .map_err(|source| EngineError::io(archive, source))?
        .len();
    Ok(compressed
        .saturating_mul(MAX_EXPANSION_RATIO)
        .max(MIN_DECOMPRESSED_BUDGET))
}

/// Restores the backup a crashed commit parked.
///
/// The journal names the exact backup, so recovery never guesses by mtime and
/// never restores a tree that a finished install left behind.
fn recover_commit(destination: &Path) -> Result<(), EngineError> {
    let journal = journal_sibling(destination);
    let recorded = match std::fs::read(&journal) {
        Ok(recorded) => recorded,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(EngineError::io(&journal, error)),
    };
    let recorded = String::from_utf8_lossy(&recorded);
    let name = recorded.trim();
    let valid = !name.is_empty()
        && backup_prefix(destination).is_some_and(|prefix| name.starts_with(&prefix))
        && Path::new(name).components().count() == 1;
    if valid {
        let backup = destination.with_file_name(name);
        if path_exists(destination) {
            // The commit finished; only the parked tree was left behind.
            remove_path(&backup).map_err(|source| EngineError::io(&backup, source))?;
        } else if path_exists(&backup) {
            std::fs::rename(&backup, destination)
                .map_err(|source| EngineError::io(destination, source))?;
        }
    }
    std::fs::remove_file(&journal).map_err(|source| EngineError::io(&journal, source))
}

/// Deletes backup trees that no journal references, even when `destination`
/// itself is absent: a crashed commit with a missing journal would otherwise
/// leave its parked tree behind forever. A validated GC instead of a blind
/// restore. Called with the install lock held, so no live installer owns any
/// backup sibling.
fn gc_backups(destination: &Path) -> Result<(), EngineError> {
    let Some(prefix) = backup_prefix(destination) else {
        return Ok(());
    };
    let parent = parent_of(destination);
    let entries = std::fs::read_dir(parent).map_err(|source| EngineError::io(parent, source))?;
    for entry in entries {
        let entry = entry.map_err(|source| EngineError::io(parent, source))?;
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let path = entry.path();
            remove_path(&path).map_err(|source| EngineError::io(&path, source))?;
        }
    }
    Ok(())
}

/// Clears leftovers from a crashed attempt and finishes its commit.
fn prepare_destination(destination: &Path) -> Result<(), EngineError> {
    recover_commit(destination)?;
    let staging = staging_sibling(destination);
    remove_path(&staging).map_err(|source| EngineError::io(&staging, source))?;
    gc_backups(destination)
}

/// Records which backup a commit is about to park and flushes the record.
fn write_journal(destination: &Path, backup: &Path) -> Result<(), EngineError> {
    let journal = journal_sibling(destination);
    let Some(name) = backup.file_name() else {
        return Err(EngineError::UnsafePath(backup.display().to_string()));
    };
    let mut file =
        std::fs::File::create(&journal).map_err(|source| EngineError::io(&journal, source))?;
    file.write_all(name.to_string_lossy().as_bytes())
        .map_err(|source| EngineError::io(&journal, source))?;
    // The journal must be durable before the rename it describes.
    file.sync_all()
        .map_err(|source| EngineError::io(&journal, source))?;
    sync_dir(parent_of(destination))
}

/// Moves the verified staging tree onto `destination`.
///
/// The final rename is atomic. An existing destination is first parked under
/// a backup sibling (a reinstall must not merge stale files into the new
/// bundle), recorded in a journal, restored when the commit fails, and
/// deleted after success. A crash at any point is finished by the next
/// attempt: the journal says exactly which tree to restore or discard.
fn commit_staging(staging: &Path, destination: &Path) -> Result<(), EngineError> {
    let parent = parent_of(destination);
    std::fs::create_dir_all(parent).map_err(|source| EngineError::io(parent, source))?;
    if !path_exists(destination) {
        std::fs::rename(staging, destination)
            .map_err(|source| EngineError::io(destination, source))?;
        return sync_dir(parent);
    }
    let backup = unique_sibling(destination, "backup");
    write_journal(destination, &backup)?;
    if let Err(source) = std::fs::rename(destination, &backup) {
        // Nothing moved, so the journal describes a backup that never existed.
        let _ = std::fs::remove_file(journal_sibling(destination));
        return Err(EngineError::io(destination, source));
    }
    match std::fs::rename(staging, destination) {
        Ok(()) => {
            // Cleanup failures are not install failures: the journal lets the
            // next attempt finish removing the parked tree.
            let _ = remove_path(&backup);
            let _ = std::fs::remove_file(journal_sibling(destination));
            sync_dir(parent)
        }
        Err(source) => match std::fs::rename(&backup, destination) {
            Ok(()) => {
                let _ = std::fs::remove_file(journal_sibling(destination));
                Err(EngineError::io(destination, source))
            }
            Err(restore) => Err(EngineError::io(
                destination,
                std::io::Error::new(
                    source.kind(),
                    format!(
                        "{source}; restoring the previous install from {} failed: {restore}",
                        backup.display()
                    ),
                ),
            )),
        },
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

/// Unpacks an engine archive into `destination`.
///
/// The archive is extracted into a fresh staging sibling and renamed into
/// place, so on success `destination` is the complete tree and a failure never
/// leaves a half-extracted destination: the previous install stays, and a
/// commit that fails after parking it is restored from the journal on the next
/// attempt. No digest is checked: prefer [`unpack_verified_tar_zst`] for
/// downloaded releases, which verifies and unpacks in one pass without a
/// time-of-check/time-of-use gap. Use this only for archives trusted by other
/// means.
///
/// # Errors
///
/// Returns [`EngineError::InvalidArchive`] for a broken stream, an entry that
/// expands past the size budget or a non-regular entry type,
/// [`EngineError::UnsafePath`] for path traversal attempts, and
/// [`EngineError::Io`] for a file operation failure.
pub fn unpack_tar_zst(archive: &Path, destination: &Path) -> Result<(), EngineError> {
    let _lock = InstallLock::acquire(destination)?;
    prepare_destination(destination)?;
    let staging = staging_sibling(destination);
    let mut cleanup = Cleanup::new(&staging);
    let file = File::open(archive).map_err(|source| EngineError::io(archive, source))?;
    let budget = decompressed_budget(archive)?;
    let mut decoder = Decoder::new(file).map_err(invalid_archive)?;
    decoder
        .window_log_max(ZSTD_WINDOW_LOG_MAX)
        .map_err(invalid_archive)?;
    let reader = BudgetReader::new(decoder, budget);
    let reader = unpack_stream(reader, &staging)?;
    // Draining the rest of the frame validates the compressed epilogue, not
    // just the tar end marker. It stops at the frame end, so trailing bytes
    // outside the frame stay untouched.
    let mut decoder = reader.into_inner();
    decoder
        .finish_frame()
        .map_err(|source| EngineError::io(archive, source))?;
    drop(decoder);
    commit_staging(&staging, destination)?;
    cleanup.disarm();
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
/// [`EngineError::InvalidArchive`] for a broken stream, an entry that expands
/// past the size budget or a non-regular entry type,
/// [`EngineError::UnsafePath`] for path traversal attempts, and
/// [`EngineError::Io`] for a file operation failure.
pub fn unpack_verified_tar_zst(
    archive: &Path,
    destination: &Path,
    expected: &str,
) -> Result<(), EngineError> {
    let _lock = InstallLock::acquire(destination)?;
    prepare_destination(destination)?;
    let staging = staging_sibling(destination);
    let mut cleanup = Cleanup::new(&staging);
    let file = File::open(archive).map_err(|source| EngineError::io(archive, source))?;
    let budget = decompressed_budget(archive)?;
    let mut decoder = Decoder::new(HashingReader::new(file)).map_err(invalid_archive)?;
    decoder
        .window_log_max(ZSTD_WINDOW_LOG_MAX)
        .map_err(invalid_archive)?;
    let reader = BudgetReader::new(decoder, budget);
    let reader = unpack_stream(reader, &staging)?;
    // The tar reader stops at the end-of-archive marker; finishing the frame
    // validates its compressed epilogue before the digest is taken.
    let mut decoder = reader.into_inner();
    decoder
        .finish_frame()
        .map_err(|source| EngineError::io(archive, source))?;
    // Bytes after the frame are still part of the asset the index hashes;
    // drain them raw (no further decoding) so the digest covers the whole
    // file exactly like verify_archive.
    let mut buffered = decoder.into_inner();
    std::io::copy(&mut buffered, &mut std::io::sink())
        .map_err(|source| EngineError::io(archive, source))?;
    let actual = buffered.into_inner().finish();
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(EngineError::HashMismatch {
            expected: expected.to_owned(),
            actual,
        });
    }
    commit_staging(&staging, destination)?;
    cleanup.disarm();
    Ok(())
}

#[cfg(test)]
mod tests;
