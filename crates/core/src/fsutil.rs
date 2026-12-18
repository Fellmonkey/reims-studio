//! Small filesystem primitives shared by every host-side crate:
//! all-or-nothing file replacement and the executable-file probe.
//!
//! The guest agent deliberately does not use this module: it ships
//! standalone to the macOS guest without a prod `reims-core`
//! dependency and keeps its shell-parity publish shapes.

use std::io::{Error, ErrorKind, Write};
use std::path::Path;

/// Replaces `path` with `contents` atomically: the bytes go to a
/// `.{name}.tmp` sibling, are synced, then renamed over `path`, so a
/// crash or power loss mid-write leaves the old file intact. On
/// rename failure the temporary is removed on a best-effort basis and
/// the rename error is returned.
///
/// # Errors
///
/// Invalid path (no file name), or the create/write/sync/rename
/// failure itself.
pub fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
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

/// Like [`write_atomic`], but the file is owner-only from the moment it
/// exists: on Unix the temporary is created with mode `0600` (the umask
/// cannot widen it back) before the rename, so a bearer token is never
/// briefly world-readable. Off Unix there is no portable mode: the file
/// inherits the ACL of the folder, which is why credentials belong under
/// the user's portable root.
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
