//! Small filesystem primitives shared by every host-side crate:
//! all-or-nothing file replacement and the executable-file probe.
//!
//! The guest agent deliberately does not use this module: it ships
//! standalone to the macOS guest without a prod `reims-core`
//! dependency and keeps its shell-parity publish shapes.

use std::io::{Error, ErrorKind, Write};
use std::path::Path;

/// Largest target whose bytes are compared before skipping a rewrite.
///
/// Below it the read is cheaper than a temp write + sync + rename; above it
/// (an HFS image re-provisioned on every start, for example) the full extra
/// read would dominate.
const SKIP_COMPARE_BYTES: u64 = 64 * 1024;

/// Replaces `path` with `contents` atomically: the bytes go to a
/// `.{name}.tmp` sibling, are synced, then renamed over `path`, so a
/// crash or power loss mid-write leaves the old file intact. On
/// rename failure the temporary is removed on a best-effort basis and
/// the rename error is returned.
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
    let temporary = path.with_file_name(format!(".{}.tmp", name.to_string_lossy()));
    {
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(contents)?;
        file.sync_data()?;
    }
    if let Err(error) = std::fs::rename(&temporary, path) {
        // Best effort: the temporary file is abandoned and must not mask the
        // rename failure that is returned below.
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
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
///
/// # Errors
///
/// Invalid path (no file name), or the create/write/sync/rename failure
/// itself.
pub fn write_atomic_private(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "path has no file name"))?;
    let temporary = path.with_file_name(format!(".{}.tmp", name.to_string_lossy()));
    // A stale temporary from an earlier failure could carry wider
    // permissions; `create_new` below refuses it, so remove it first.
    let _ = std::fs::remove_file(&temporary);
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
    }
    if let Err(error) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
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
    use super::{is_executable_file, write_atomic, write_atomic_private};

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn write_atomic_private_replaces_and_is_owner_only() {
        let dir = std::env::temp_dir().join(format!(
            "reims-core-fsutil-private-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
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
        assert!(!dir.join(".bridge.token.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn write_atomic_replaces_and_leaves_no_temporary() {
        let dir =
            std::env::temp_dir().join(format!("reims-core-fsutil-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("settings.toml");
        write_atomic(&path, b"one").expect("first write");
        assert_eq!(std::fs::read(&path).expect("read back"), b"one");
        write_atomic(&path, b"two-two").expect("replace");
        assert_eq!(std::fs::read(&path).expect("read back"), b"two-two");
        assert!(
            !dir.join(".settings.toml.tmp").exists(),
            "temporary must not survive a successful publish"
        );
        assert!(
            write_atomic(&dir, b"x").is_err(),
            "a directory is not a file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn write_atomic_skips_an_unchanged_rewrite() {
        let dir =
            std::env::temp_dir().join(format!("reims-core-fsutil-skip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("state.json");
        write_atomic(&path, b"same").expect("first write");
        // A directory squatting on the temporary name makes any real write
        // fail, so success proves the unchanged content was not rewritten.
        std::fs::create_dir(dir.join(".state.json.tmp")).expect("block the temporary");
        write_atomic(&path, b"same").expect("unchanged content needs no write");
        assert!(
            write_atomic(&path, b"changed").is_err(),
            "changed content must still write"
        );
        assert_eq!(std::fs::read(&path).expect("read back"), b"same");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn write_atomic_skips_an_unchanged_target_at_the_compare_limit() {
        assert_eq!(super::SKIP_COMPARE_BYTES, 64 * 1024);
        let dir =
            std::env::temp_dir().join(format!("reims-core-fsutil-edge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("state.json");
        let contents = vec![7_u8; 64 * 1024];
        write_atomic(&path, &contents).expect("first write");
        // Exactly at the limit the unchanged target is still compared and
        // skipped: a directory squatting on the temporary name makes any
        // real write fail, so success proves there was no rewrite.
        std::fs::create_dir(dir.join(".state.json.tmp")).expect("block the temporary");
        write_atomic(&path, &contents).expect("unchanged content at the limit needs no write");
        assert_eq!(std::fs::read(&path).expect("read back"), contents);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn write_atomic_rewrites_an_oversized_target_instead_of_reading_it_back() {
        let dir =
            std::env::temp_dir().join(format!("reims-core-fsutil-large-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("disk.img");
        let contents = vec![7_u8; usize::try_from(super::SKIP_COMPARE_BYTES).expect("fits") + 1];
        write_atomic(&path, &contents).expect("first write");
        // A directory squatting on the temporary name makes any real write
        // fail, so an error proves the oversized unchanged target was not
        // skipped by reading the whole file back.
        std::fs::create_dir(dir.join(".disk.img.tmp")).expect("block the temporary");
        assert!(
            write_atomic(&path, &contents).is_err(),
            "an oversized target is rewritten, not compared byte for byte"
        );
        assert_eq!(std::fs::read(&path).expect("read back"), contents);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg_attr(
        miri,
        ignore = "Miri isolation has no temp directory or cwd, and this test needs real files"
    )]
    #[test]
    fn is_executable_file_reads_the_execute_bit() {
        let dir =
            std::env::temp_dir().join(format!("reims-core-fsutil-exec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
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
