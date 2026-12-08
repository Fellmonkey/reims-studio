//! Safe extraction of CI-built `.tar.zst` engine archives.
//!
//! Only regular files and directories are extracted. Symlinks, hard links,
//! device nodes, FIFOs and sparse entries are rejected outright: an archive
//! must never be able to create a link that escapes the destination folder.

use std::path::{Component, Path};

use tar::{Archive, EntryType};
use zstd::stream::read::Decoder;

use crate::manager::EngineError;

fn has_windows_prefix(path: &Path) -> bool {
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn validate_entry_path(path: &Path) -> Result<(), EngineError> {
    // The archive producer (`find . -type f` in pack.sh) writes entry names
    // with a leading `./` and a `"."` directory entry. `CurDir` is harmless,
    // so only `..`, absolute paths and prefixes are unsafe.
    let has_normal_component = path
        .components()
        .any(|component| matches!(component, Component::Normal(_)));
    let unsafe_path = !has_normal_component && path != Path::new(".")
        || has_windows_prefix(path)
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
mod tests {
    use std::io::Write as _;

    use tar::EntryType;

    use crate::EngineError;
    use crate::unpack_tar_zst;
    use std::path::Path;

    fn write_archive(
        path: &Path,
        entries: &[(&str, &[u8])],
    ) -> Result<(), Box<dyn std::error::Error>> {
        let file = std::fs::File::create(path)?;
        let encoder = zstd::stream::write::Encoder::new(file, 1)?;
        let mut tar = tar::Builder::new(encoder);
        for (name, content) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, name, *content)?;
        }
        let encoder = tar.into_inner()?;
        encoder.finish()?;
        Ok(())
    }

    fn with_tar(
        archive: &Path,
        build: impl FnOnce(&mut tar::Builder<zstd::stream::write::Encoder<'static, std::fs::File>>),
    ) -> Result<(), Box<dyn std::error::Error>> {
        let file = std::fs::File::create(archive)?;
        let encoder = zstd::stream::write::Encoder::new(file, 1)?;
        let mut tar = tar::Builder::new(encoder);
        build(&mut tar);
        let encoder = tar.into_inner()?;
        encoder.finish()?;
        Ok(())
    }

    fn raw_header(name: &str, size: u64) -> tar::Header {
        let mut header = tar::Header::new_gnu();
        let raw = header.as_gnu_mut().expect("gnu header");
        raw.name.fill(0);
        raw.name[..name.len()].copy_from_slice(name.as_bytes());
        header.set_size(size);
        header.set_mode(0o644);
        header
    }

    #[test]
    fn extracts_a_valid_archive() {
        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("engine.tar.zst");
        write_archive(&archive, &[("firmware/OVMF_CODE.fd", b"firmware data")]).expect("archive");
        let destination = dir.path().join("engines");
        unpack_tar_zst(&archive, &destination).expect("unpack");
        let content = std::fs::read(destination.join("firmware/OVMF_CODE.fd")).expect("content");
        assert_eq!(content, b"firmware data");
    }

    #[cfg(unix)]
    #[test]
    fn preserves_executable_bits_from_tar_header_modes() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("modes.tar.zst");
        with_tar(&archive, |tar| {
            let mut dir_header = tar::Header::new_gnu();
            dir_header.set_entry_type(EntryType::Directory);
            dir_header.set_size(0);
            dir_header.set_mode(0o751);
            tar.append_data(&mut dir_header, "bin", &[][..])
                .expect("append bin dir");
            // 0o4755 carries a setuid bit the mask must strip, leaving the
            // executable permission bits intact.
            let mut binary = tar::Header::new_gnu();
            binary.set_size(4);
            binary.set_mode(0o4755);
            binary.set_cksum();
            tar.append_data(&mut binary, "bin/qemu-system-x86_64", b"fake".as_slice())
                .expect("append binary");
            let mut data = tar::Header::new_gnu();
            data.set_size(4);
            data.set_mode(0o640);
            data.set_cksum();
            tar.append_data(&mut data, "firmware/OVMF_CODE.fd", b"data".as_slice())
                .expect("append firmware");
        })
        .expect("archive");

        let destination = dir.path().join("engines");
        unpack_tar_zst(&archive, &destination).expect("unpack");
        let mode_of = |relative: &str| {
            std::fs::metadata(destination.join(relative))
                .expect("extracted entry")
                .permissions()
                .mode()
                & 0o7777
        };
        assert_eq!(mode_of("bin"), 0o751, "directory mode must survive");
        assert_eq!(
            mode_of("bin/qemu-system-x86_64"),
            0o755,
            "executable bit must survive (setuid masked off)"
        );
        assert_eq!(
            mode_of("firmware/OVMF_CODE.fd"),
            0o640,
            "non-executable file mode must survive"
        );
        assert_eq!(
            std::fs::read(destination.join("bin/qemu-system-x86_64")).expect("binary content"),
            b"fake"
        );
    }

    #[cfg(unix)]
    #[test]
    fn executable_file_keeps_mode_0755_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("executable.tar.zst");
        with_tar(&archive, |tar| {
            let mut header = tar::Header::new_gnu();
            header.set_size(4);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, "bin/reims-ctl", b"tool".as_slice())
                .expect("append executable");
        })
        .expect("archive");

        let destination = dir.path().join("engines");
        unpack_tar_zst(&archive, &destination).expect("unpack");
        let mode = std::fs::metadata(destination.join("bin/reims-ctl"))
            .expect("extracted executable")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o755, "the exec bit must survive unpacking");
    }

    #[test]
    fn extracts_the_produced_archive_with_curdir_prefixes() {
        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("produced.tar.zst");
        with_tar(&archive, |tar| {
            let mut dot = tar::Header::new_gnu();
            dot.set_entry_type(EntryType::Directory);
            dot.set_size(0);
            dot.set_mode(0o755);
            tar.append_data(&mut dot, ".", &[][..]).expect("append dot");
            let mut dir_header = tar::Header::new_gnu();
            dir_header.set_entry_type(EntryType::Directory);
            dir_header.set_size(0);
            dir_header.set_mode(0o755);
            tar.append_data(&mut dir_header, "./firmware", &[][..])
                .expect("append firmware dir");
            let mut header = tar::Header::new_gnu();
            header.set_size(4);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, "./firmware/OVMF_CODE.fd", b"data".as_slice())
                .expect("append file");
        })
        .expect("archive");

        let destination = dir.path().join("engines");
        unpack_tar_zst(&archive, &destination).expect("unpack");
        assert_eq!(
            std::fs::read(destination.join("firmware/OVMF_CODE.fd")).expect("content"),
            b"data"
        );
        assert_eq!(
            std::fs::read_dir(&destination)
                .expect("destination")
                .count(),
            1
        );
    }

    #[test]
    fn rejects_path_traversal() {
        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("evil.tar.zst");
        with_tar(&archive, |tar| {
            let mut header = raw_header("../escape.txt", 7);
            header.set_cksum();
            tar.append(&header, b"escaped".as_slice())
                .expect("append entry");
        })
        .expect("archive");

        let destination = dir.path().join("engines");
        assert!(matches!(
            unpack_tar_zst(&archive, &destination),
            Err(EngineError::UnsafePath(_))
        ));
        assert!(!dir.path().join("escape.txt").exists());
    }

    #[test]
    fn rejects_an_absolute_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("absolute.tar.zst");
        with_tar(&archive, |tar| {
            let mut header = raw_header("/etc/escape.txt", 7);
            header.set_cksum();
            tar.append(&header, b"escaped".as_slice())
                .expect("append entry");
        })
        .expect("archive");

        let destination = dir.path().join("engines");
        assert!(matches!(
            unpack_tar_zst(&archive, &destination),
            Err(EngineError::UnsafePath(_))
        ));
    }

    #[test]
    fn rejects_absolute_and_prefixed_paths() {
        // "." is allowed as the producer's root-directory marker; the other
        // shapes must be rejected.
        for name in ["/etc/x", "C:\\x", ""] {
            let dir = tempfile::tempdir().expect("temp dir");
            let archive = dir.path().join("unsafe.tar.zst");
            with_tar(&archive, |tar| {
                let mut header = raw_header(name, 0);
                header.set_cksum();
                tar.append(&header, &[][..]).expect("append entry");
            })
            .expect("archive");

            let destination = dir.path().join("engines");
            assert!(
                matches!(
                    unpack_tar_zst(&archive, &destination),
                    Err(EngineError::UnsafePath(_))
                ),
                "entry {name:?} must be rejected"
            );
            assert_eq!(
                std::fs::read_dir(&destination)
                    .expect("destination")
                    .count(),
                0,
                "entry {name:?} must not be extracted"
            );
        }
    }

    #[test]
    fn rejects_symlink_entries_before_they_escape() {
        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("symlink.tar.zst");
        with_tar(&archive, |tar| {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            tar.append_link(&mut header, "link", "../../outside.txt")
                .expect("append symlink");
        })
        .expect("archive");

        let destination = dir.path().join("engines");
        assert!(matches!(
            unpack_tar_zst(&archive, &destination),
            Err(EngineError::InvalidArchive(message)) if message.contains("Symlink")
        ));
        assert!(!destination.join("link").exists());
        assert!(!dir.path().join("outside.txt").exists());
    }

    #[test]
    fn rejects_symlink_escape() {
        let dir = tempfile::tempdir().expect("temp dir");
        let target = dir.path().join("outside.txt");
        std::fs::write(&target, b"untouched").expect("outside file");
        let archive = dir.path().join("escape.tar.zst");
        with_tar(&archive, |tar| {
            let mut link = tar::Header::new_gnu();
            link.set_entry_type(EntryType::Symlink);
            link.set_size(0);
            link.set_mode(0o777);
            tar.append_link(&mut link, "firmware/link", "../../outside.txt")
                .expect("append symlink");
            let mut header = tar::Header::new_gnu();
            header.set_size(4);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(
                &mut header,
                "firmware/link/overwritten.txt",
                b"evil".as_slice(),
            )
            .expect("append write-through entry");
        })
        .expect("archive");

        let destination = dir.path().join("engines");
        assert!(matches!(
            unpack_tar_zst(&archive, &destination),
            Err(EngineError::InvalidArchive(_))
        ));
        assert_eq!(std::fs::read(&target).expect("outside file"), b"untouched");
        assert!(!destination.join("firmware").exists());
    }

    #[test]
    fn rejects_hard_link_and_device_entries() {
        for entry_type in [
            EntryType::Link,
            EntryType::Char,
            EntryType::Block,
            EntryType::Fifo,
            EntryType::GNUSparse,
        ] {
            let dir = tempfile::tempdir().expect("temp dir");
            let archive = dir.path().join("special.tar.zst");
            with_tar(&archive, |tar| {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(entry_type);
                header.set_size(0);
                header.set_mode(0o644);
                if entry_type == EntryType::Link {
                    tar.append_link(&mut header, "hard", "firmware/OVMF_CODE.fd")
                        .expect("append hard link");
                } else {
                    tar.append(&header, &[][..]).expect("append special entry");
                }
            })
            .expect("archive");

            let destination = dir.path().join("engines");
            assert!(
                matches!(
                    unpack_tar_zst(&archive, &destination),
                    Err(EngineError::InvalidArchive(_))
                ),
                "entry type {entry_type:?} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_a_broken_tar_inside_a_valid_zstd_stream() {
        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("broken-inner.tar.zst");
        let file = std::fs::File::create(&archive).expect("create");
        let mut encoder = zstd::stream::write::Encoder::new(file, 1).expect("encoder");
        encoder.write_all(&[b'X'; 1024]).expect("write garbage tar");
        encoder.finish().expect("finish zstd");

        assert!(matches!(
            unpack_tar_zst(&archive, &dir.path().join("engines")),
            Err(EngineError::InvalidArchive(_))
        ));
    }

    #[test]
    fn rejects_broken_tar_inside_valid_zstd() {
        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("broken-tail.tar.zst");
        let mut header = raw_header("firmware/OVMF_CODE.fd", 4);
        header.set_cksum();
        let mut payload = header.as_bytes().to_vec();
        payload.extend_from_slice(b"data");
        payload.resize(1024, 0);
        payload.extend_from_slice(&[b'X'; 512]);

        let file = std::fs::File::create(&archive).expect("create");
        let mut encoder = zstd::stream::write::Encoder::new(file, 1).expect("encoder");
        encoder.write_all(&payload).expect("write payload");
        encoder.finish().expect("finish zstd");

        assert!(matches!(
            unpack_tar_zst(&archive, &dir.path().join("engines")),
            Err(EngineError::InvalidArchive(_))
        ));
    }

    #[test]
    fn accepts_an_empty_archive() {
        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("empty.tar.zst");
        write_archive(&archive, &[]).expect("archive");
        let destination = dir.path().join("engines");
        unpack_tar_zst(&archive, &destination).expect("empty archive");
        assert!(destination.is_dir());
        assert_eq!(
            std::fs::read_dir(&destination)
                .expect("destination")
                .count(),
            0
        );
    }

    #[test]
    fn accepts_directory_entries_and_duplicates() {
        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("duplicates.tar.zst");
        with_tar(&archive, |tar| {
            let mut directory = tar::Header::new_gnu();
            directory.set_entry_type(EntryType::Directory);
            directory.set_size(0);
            directory.set_mode(0o755);
            tar.append_data(&mut directory, "firmware", &[][..])
                .expect("append directory");
            for content in [b"first".as_slice(), b"second".as_slice()] {
                let mut header = tar::Header::new_gnu();
                header.set_size(content.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                tar.append_data(&mut header, "firmware/OVMF_CODE.fd", content)
                    .expect("append file");
            }
        })
        .expect("archive");

        let destination = dir.path().join("engines");
        unpack_tar_zst(&archive, &destination).expect("unpack");
        assert!(destination.join("firmware").is_dir());
        assert_eq!(
            std::fs::read(destination.join("firmware/OVMF_CODE.fd")).expect("content"),
            b"second"
        );
    }

    #[test]
    fn rejects_a_non_zstd_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let archive = dir.path().join("broken.tar.zst");
        let mut file = std::fs::File::create(&archive).expect("create");
        file.write_all(b"not zstd").expect("write");
        drop(file);
        assert!(matches!(
            unpack_tar_zst(&archive, dir.path()),
            Err(EngineError::InvalidArchive(_))
        ));
    }
}
