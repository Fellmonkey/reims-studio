//! Small filesystem primitives shared by every host-side crate:
//! all-or-nothing file replacement and the executable-file probe.
//!
//! The guest agent deliberately does not use this module: it ships
//! standalone to the macOS guest without a prod `reims-core`
//! dependency and keeps its shell-parity publish shapes.

use std::collections::HashSet;
use std::io::{Error, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

/// Largest target whose bytes are compared before skipping a rewrite.
///
/// Below it the read is cheaper than a temp write + sync + rename; above it
/// (an HFS image re-provisioned on every start, for example) the full extra
/// read would dominate.
const SKIP_COMPARE_BYTES: u64 = 64 * 1024;

/// Process-wide sequence that gives every publish attempt its own
/// temporary name; the process id separates processes.
static TEMPORARY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Attempts at a fresh temporary name before a stale-entry sweep.
const TEMPORARY_ATTEMPTS: usize = 8;

/// Temporaries this process created and has not yet renamed or removed.
/// The sweep may only reclaim same-pid entries absent here: the name alone
/// cannot tell a crashed predecessor's leftover from a live concurrent
/// writer, because a reused pid produces the same prefix.
static LIVE_TEMPORARIES: LazyLock<Mutex<HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// `(parent, name)` targets already swept this process run: the stale-temp
/// sweep runs once per target on its first use instead of only after
/// [`TEMPORARY_ATTEMPTS`] collisions, so a crashed predecessor's same-pid
/// leftover is reclaimed promptly rather than lingering until eight name
/// collisions force a sweep.
static SWEPT_SWEEP_TARGETS: LazyLock<Mutex<HashSet<(PathBuf, String)>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// The unique sibling temporary of one publish attempt:
/// `.{name}.{pid}.{sequence}.tmp`.
fn temporary_path(path: &Path, name: &str, sequence: u64) -> PathBuf {
    path.with_file_name(format!(".{name}.{}.{sequence}.tmp", std::process::id()))
}

/// The registry spelling of a temporary: absolute, so a relative target
/// (`foo`) and its `read_dir(".")` entry (`./foo`) compare equal.
fn registered(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Opens `candidate` and registers it as live in the same critical
/// section: a sweep sees the entry either registered (in use) or absent
/// (stale), never a just-created file it could delete underneath its owner.
fn try_create(options: &std::fs::OpenOptions, candidate: &Path) -> std::io::Result<std::fs::File> {
    let mut live = LIVE_TEMPORARIES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let file = options.open(candidate)?;
    live.insert(registered(candidate));
    Ok(file)
}

/// Forgets a temporary this process published or removed.
fn release_temporary(temporary: &Path) {
    LIVE_TEMPORARIES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&registered(temporary));
}

/// Reclaims `.{name}.{pid}.*.tmp` leftovers of a crashed predecessor whose
/// pid this process now reuses. Only entries with this process's own pid
/// prefix are considered, and a registered (live) temporary is spared, so
/// concurrent writers of the same target are never touched. Best effort:
/// losing a race against another remover is harmless.
fn sweep_stale_temporaries(path: &Path, name: &str) {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let prefix = format!(".{name}.{}.", std::process::id());
    let live = LIVE_TEMPORARIES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if !file_name.starts_with(&prefix) || !file_name.ends_with(".tmp") {
            continue;
        }
        let candidate = entry.path();
        if live.contains(&registered(&candidate)) {
            continue;
        }
        let _ = std::fs::remove_file(&candidate);
    }
}

/// Opens a fresh temporary next to `path` with `create_new`, which never
/// truncates an existing file and never follows a symlink. On the first use
/// for each target the stale same-pid leftovers (a crashed process whose id
/// was reused) are swept at once, so the leftover is reclaimed immediately.
/// A collision (a stale temporary that appeared after the sweep, or a
/// wrapped sequence) is retried under a new name; after
/// [`TEMPORARY_ATTEMPTS`] collisions the sweep is repeated and one final
/// attempt decides between success and the error.
fn create_temporary(
    path: &Path,
    name: &str,
    options: &std::fs::OpenOptions,
) -> std::io::Result<(std::fs::File, PathBuf)> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    {
        let mut swept = SWEPT_SWEEP_TARGETS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if swept.insert((registered(parent), name.to_owned())) {
            drop(swept);
            sweep_stale_temporaries(path, name);
        }
    }
    for _ in 0..TEMPORARY_ATTEMPTS {
        let candidate = temporary_path(
            path,
            name,
            TEMPORARY_SEQUENCE.fetch_add(1, Ordering::Relaxed),
        );
        match try_create(options, &candidate) {
            Ok(file) => return Ok((file, candidate)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    sweep_stale_temporaries(path, name);
    let candidate = temporary_path(
        path,
        name,
        TEMPORARY_SEQUENCE.fetch_add(1, Ordering::Relaxed),
    );
    try_create(options, &candidate).map(|file| (file, candidate))
}

/// On Unix a rename is durable only once the parent directory entry is
/// synced. Best effort: the file is already published, so a filesystem that
/// cannot sync a directory must not turn a successful write into an error.
#[cfg(unix)]
fn sync_parent_directory(path: &Path) {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if let Ok(directory) = std::fs::File::open(parent) {
        // The write already succeeded; durability is the only thing at
        // stake, and callers cannot act on a failed directory sync.
        let _ = directory.sync_all();
    }
}

/// Replaces `path` with `contents` atomically: the bytes go to a unique
/// `.{name}.{pid}.{sequence}.tmp` sibling, are synced, then renamed over
/// `path`, so a crash or power loss mid-write leaves the old file intact.
/// The temporary is exclusive to the call (`create_new`), so concurrent
/// writers of one path never share, truncate or remove each other's file;
/// on failure only the temporary this call created is removed.
///
/// This is the non-critical-state writer: when `path` already holds
/// exactly `contents` nothing is written (no rewrite, no sync), and the
/// data sync (`sync_data`) is used because the rename only needs the
/// file's bytes on disk, not its metadata. Credential files go through
/// [`write_atomic_private`], which keeps the full `sync_all`.
///
/// # Errors
///
/// Invalid path (no file name), or the create/write/sync/rename
/// failure itself.
///
/// # Durability
///
/// On Unix the parent directory is synced after the rename, so the new
/// directory entry survives a power loss. On Windows the rename is not
/// write-through (std's rename does not pass `MOVEFILE_WRITE_THROUGH`), so
/// only the file contents are guaranteed synced: a crash can still lose
/// the rename itself. Callers that need the entry durable on Windows must
/// sync it themselves.
pub fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    // Reading the target first turns an idempotent rewrite (runtime state,
    // markers, cache files) into one read instead of a temp write + fsync +
    // rename. The length is compared before any read: reading a multi-MB
    // image back just to prove it unchanged costs more than rewriting it,
    // so only small targets are compared byte for byte. An unreadable,
    // oversized or length-mismatched target falls through to the write.
    if std::fs::metadata(path).is_ok_and(|metadata| metadata.len() == contents.len() as u64)
        && contents.len() as u64 <= SKIP_COMPARE_BYTES
        && std::fs::read(path).is_ok_and(|existing| existing == contents)
    {
        return Ok(());
    }
    let name = path
        .file_name()
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "path has no file name"))?;
    let name = name.to_string_lossy();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    let (mut file, temporary) = create_temporary(path, &name, &options)?;
    let written = file.write_all(contents).and_then(|()| file.sync_data());
    drop(file);
    if let Err(error) = written {
        // Best effort: this call's temporary must not outlive its failure,
        // and the removal must not mask the original error.
        let _ = std::fs::remove_file(&temporary);
        release_temporary(&temporary);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        release_temporary(&temporary);
        return Err(error);
    }
    release_temporary(&temporary);
    #[cfg(unix)]
    sync_parent_directory(path);
    Ok(())
}

/// Like [`write_atomic`], but the file is owner-only from the moment it
/// exists: on Unix the temporary is created with mode `0600` (the umask
/// cannot widen it back) before the rename, so a bearer token is never
/// briefly world-readable. Off Unix there is no portable mode: the file
/// inherits the ACL of the folder, which is why credentials belong under
/// the user's portable root.
///
/// Unlike [`write_atomic`] this always replaces the file (an unchanged
/// rewrite must still restore the owner-only mode) and keeps the full
/// `sync_all`: credentials are written rarely and must survive a crash.
/// The Windows rename-durability caveat documented on [`write_atomic`]
/// applies here too.
///
/// # Errors
///
/// Invalid path (no file name), or the create/write/sync/rename failure
/// itself.
pub fn write_atomic_private(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "path has no file name"))?;
    let name = name.to_string_lossy();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let (mut file, temporary) = create_temporary(path, &name, &options)?;
    let written = file.write_all(contents).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = written {
        // Best effort: this call's temporary must not outlive its failure,
        // and the removal must not mask the original error.
        let _ = std::fs::remove_file(&temporary);
        release_temporary(&temporary);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        release_temporary(&temporary);
        return Err(error);
    }
    release_temporary(&temporary);
    #[cfg(unix)]
    sync_parent_directory(path);
    Ok(())
}

/// Whether `path` is an executable file: on Unix, a regular file with
/// any execute bit; elsewhere, a regular file (the fixture-friendly
/// reading — Windows has no execute bit). The one spelling every
/// tool-resolution probe shares.
#[must_use]
pub fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{SKIP_COMPARE_BYTES, is_executable_file, write_atomic, write_atomic_private};

    /// A per-test directory under the host temp directory, emptied first so
    /// a crashed earlier run cannot leak a stale temporary into the
    /// assertions.
    fn temp_dir(label: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("reims-core-fsutil-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// The directory's entry names, sorted: an exact list proves both what
    /// survived and what did not.
    fn directory_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("list directory")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn write_atomic_private_replaces_and_is_owner_only() {
        let dir = temp_dir("private");
        let path = dir.join("bridge.token");
        write_atomic_private(&path, b"secret-one").expect("first write");
        assert_eq!(std::fs::read(&path).expect("read back"), b"secret-one");
        write_atomic_private(&path, b"secret-two").expect("replace");
        assert_eq!(std::fs::read(&path).expect("read back"), b"secret-two");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "token files are owner-only");
        }
        assert_eq!(
            directory_names(&dir),
            ["bridge.token".to_owned()],
            "no temporary may survive a successful publish"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn write_atomic_private_leaves_a_foreign_temporary_alone() {
        let dir = temp_dir("private-foreign");
        let path = dir.join("bridge.token");
        // The historical fixed staging name: a temporary this call did not
        // create must never be reused, truncated or removed.
        let foreign = dir.join(".bridge.token.tmp");
        std::fs::write(&foreign, b"not ours").expect("plant the foreign temporary");
        write_atomic_private(&path, b"secret").expect("write");
        assert_eq!(
            std::fs::read(&foreign).expect("foreign temporary"),
            b"not ours",
            "a name this call did not create is never removed"
        );
        assert_eq!(std::fs::read(&path).expect("read back"), b"secret");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn write_atomic_replaces_and_leaves_no_temporary() {
        let dir = temp_dir("replace");
        let path = dir.join("settings.toml");
        write_atomic(&path, b"one").expect("first write");
        assert_eq!(std::fs::read(&path).expect("read back"), b"one");
        write_atomic(&path, b"two-two").expect("replace");
        assert_eq!(std::fs::read(&path).expect("read back"), b"two-two");
        assert_eq!(
            directory_names(&dir),
            ["settings.toml".to_owned()],
            "temporary must not survive a successful publish"
        );
        assert!(
            write_atomic(&dir, b"x").is_err(),
            "a directory is not a file"
        );
        assert_eq!(
            directory_names(&dir),
            ["settings.toml".to_owned()],
            "a failed publish removes its own temporary"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn write_atomic_skips_an_unchanged_rewrite() {
        let dir = temp_dir("skip");
        let path = dir.join("state.json");
        write_atomic(&path, b"same").expect("first write");
        // A hard link is a second name for the same file: if the unchanged
        // write really skipped, an in-place write through the alias stays
        // visible through `path`; a rename would have replaced `path` with
        // a new file detached from the alias.
        let alias = dir.join("state.alias");
        std::fs::hard_link(&path, &alias).expect("hard link");
        write_atomic(&path, b"same").expect("unchanged content needs no write");
        std::fs::write(&alias, b"mutated").expect("write through the alias");
        assert_eq!(
            std::fs::read(&path).expect("read back"),
            b"mutated",
            "the unchanged write must not replace the file"
        );
        write_atomic(&path, b"changed").expect("changed content must still write");
        assert_eq!(std::fs::read(&path).expect("read back"), b"changed");
        assert_eq!(
            std::fs::read(&alias).expect("read alias"),
            b"mutated",
            "the changed write publishes a new file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn write_atomic_skips_an_unchanged_target_at_the_compare_limit() {
        assert_eq!(SKIP_COMPARE_BYTES, 64 * 1024);
        let dir = temp_dir("edge");
        let path = dir.join("state.json");
        let contents = vec![7_u8; usize::try_from(SKIP_COMPARE_BYTES).expect("fits")];
        write_atomic(&path, &contents).expect("first write");
        // Exactly at the limit the unchanged target is still compared and
        // skipped: the hard-linked alias proves `path` was not replaced.
        let alias = dir.join("state.alias");
        std::fs::hard_link(&path, &alias).expect("hard link");
        write_atomic(&path, &contents).expect("unchanged content at the limit needs no write");
        std::fs::write(&alias, b"mutated").expect("write through the alias");
        assert_eq!(
            std::fs::read(&path).expect("read back"),
            b"mutated",
            "content at the compare limit is skipped, not rewritten"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn write_atomic_rewrites_an_oversized_target_instead_of_reading_it_back() {
        let dir = temp_dir("large");
        let path = dir.join("disk.img");
        let contents = vec![7_u8; usize::try_from(SKIP_COMPARE_BYTES).expect("fits") + 1];
        write_atomic(&path, &contents).expect("first write");
        // The hard-linked alias proves the oversized unchanged target was
        // rewritten: a skip would have kept `path` attached to the alias.
        let alias = dir.join("disk.alias");
        std::fs::hard_link(&path, &alias).expect("hard link");
        write_atomic(&path, &contents).expect("oversized unchanged target is rewritten");
        std::fs::write(&alias, b"mutated").expect("write through the alias");
        assert_eq!(
            std::fs::read(&path).expect("read back"),
            contents,
            "an oversized target is rewritten, not compared byte for byte"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Repeated collisions (a reused pid) sweep only same-pid, same-target
    /// leftovers this process does not own: a live concurrent temporary,
    /// another process's and another target's files all survive.
    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn stale_temporaries_of_a_reused_pid_are_swept_but_live_ones_survive() {
        let dir = temp_dir("sweep");
        let target = dir.join("settings.toml");
        let pid = std::process::id();
        let stale = dir.join(format!(".settings.toml.{pid}.7.tmp"));
        let live = dir.join(format!(".settings.toml.{pid}.8.tmp"));
        let foreign = dir.join(format!(".settings.toml.{}.9.tmp", pid.wrapping_add(1)));
        let other_target = dir.join(format!(".other.toml.{pid}.10.tmp"));
        for path in [&stale, &live, &foreign, &other_target] {
            std::fs::write(path, b"planted").expect("plant");
        }
        // A concurrent writer's temporary is registered exactly like
        // `create_temporary` registers it.
        super::LIVE_TEMPORARIES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(super::registered(&live));

        super::sweep_stale_temporaries(&target, "settings.toml");

        assert!(!stale.exists(), "a stale same-pid temporary is reclaimed");
        assert!(live.exists(), "a live temporary is never swept");
        assert!(
            foreign.exists(),
            "another process's temporary is out of scope"
        );
        assert!(
            other_target.exists(),
            "another target's temporary is out of scope"
        );
        super::release_temporary(&live);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A same-pid leftover must be reclaimed on the first write to its
    /// target — without needing `TEMPORARY_ATTEMPTS` collisions to trigger
    /// the sweep (the crash-predecessor case).
    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn stale_same_pid_temporary_is_reclaimed_on_first_use() {
        let dir = temp_dir("first-use");
        let target = dir.join("settings.toml");
        let pid = std::process::id();
        let stale = dir.join(format!(".settings.toml.{pid}.3.tmp"));
        std::fs::write(&stale, b"planted").expect("plant");
        write_atomic(&target, b"fresh").expect("first write");
        assert!(
            !stale.exists(),
            "stale same-pid temporary is reclaimed on first use"
        );
        assert_eq!(std::fs::read(&target).expect("read back"), b"fresh");
        assert_eq!(
            directory_names(&dir),
            ["settings.toml".to_owned()],
            "no temporary survives the first use"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn write_atomic_concurrent_writers_publish_only_whole_contents() {
        let dir = temp_dir("race");
        let path = dir.join("shared.json");
        // Distinct lengths and markers: a torn write matches no payload.
        let payloads: Vec<Vec<u8>> = (0..4_u8)
            .map(|writer| {
                let body = format!("{writer}").repeat(1024 + usize::from(writer) * 512);
                format!("writer-{writer}-start-{body}-writer-{writer}-end").into_bytes()
            })
            .collect();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(payloads.len()));
        let mut writers = Vec::new();
        for payload in &payloads {
            let path = path.clone();
            let barrier = std::sync::Arc::clone(&barrier);
            let payload = payload.clone();
            writers.push(std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..25 {
                    write_atomic(&path, &payload).expect("concurrent write");
                }
            }));
        }
        for writer in writers {
            writer.join().expect("writer thread");
        }
        let published = std::fs::read(&path).expect("read the published file");
        assert!(
            payloads.contains(&published),
            "the published file mixes writers ({} bytes)",
            published.len()
        );
        assert_eq!(
            directory_names(&dir),
            ["shared.json".to_owned()],
            "no temporary may survive the race"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn is_executable_file_reads_the_execute_bit() {
        let dir = temp_dir("exec");
        let plain = dir.join("plain");
        std::fs::write(&plain, b"x").expect("plain file");
        assert!(!is_executable_file(&dir.join("missing")));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(!is_executable_file(&plain), "no execute bit yet");
            let mut permissions = std::fs::metadata(&plain).expect("meta").permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&plain, permissions).expect("chmod");
            assert!(is_executable_file(&plain));
            assert!(!is_executable_file(&dir), "a directory is not a file");
        }
        #[cfg(not(unix))]
        assert!(is_executable_file(&plain), "existence is the test off Unix");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
