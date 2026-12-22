use std::io::Write as _;

use tar::EntryType;

use super::MIN_DECOMPRESSED_BUDGET;
use super::gc_backups;
use super::journal_sibling;
use super::staging_sibling;
use crate::EngineError;
use crate::sha256_file;
use crate::unpack_tar_zst;
use crate::unpack_verified_tar_zst;
use std::path::Path;

fn write_archive(path: &Path, entries: &[(&str, &[u8])]) -> Result<(), Box<dyn std::error::Error>> {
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
        assert!(
            !destination.exists(),
            "entry {name:?} must not leave a partial destination"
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
    let destination = dir.path().join("engines");
    assert!(matches!(
        unpack_tar_zst(&archive, &destination),
        Err(EngineError::InvalidArchive(_))
    ));
    assert!(!destination.exists());
}

/// Lowercase SHA256 of the archive file, as the release index would carry it.
fn digest(path: &Path) -> String {
    sha256_file(path).expect("digest")
}

/// Asserts that no staging, backup or commit-journal sibling survived next to
/// `destination`. The `.lock` file is expected to stay: the lock is the open
/// handle, not the file.
fn assert_no_siblings(destination: &Path) {
    let parent = destination.parent().expect("destination parent");
    let leftovers: Vec<String> = std::fs::read_dir(parent)
        .expect("destination parent")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.contains(".staging") || name.contains(".backup-") || name.ends_with(".commit")
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "staging/backup/journal must not survive: {leftovers:?}"
    );
}

#[test]
fn verified_unpack_installs_a_matching_archive() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("engine.tar.zst");
    write_archive(&archive, &[("firmware/OVMF_CODE.fd", b"firmware data")]).expect("archive");
    let expected = digest(&archive);
    let destination = dir.path().join("engines");
    unpack_verified_tar_zst(&archive, &destination, &expected.to_ascii_uppercase())
        .expect("uppercase digest is accepted");
    assert_eq!(
        std::fs::read(destination.join("firmware/OVMF_CODE.fd")).expect("content"),
        b"firmware data"
    );
    assert_no_siblings(&destination);
}

#[test]
fn verified_unpack_rejects_a_mismatch_and_installs_nothing() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("engine.tar.zst");
    write_archive(&archive, &[("firmware/OVMF_CODE.fd", b"firmware data")]).expect("archive");
    let wrong = "0".repeat(64);

    // An existing destination is left exactly as it was.
    let destination = dir.path().join("engines");
    std::fs::create_dir_all(&destination).expect("destination");
    std::fs::write(destination.join("keep.txt"), b"keep").expect("sentinel");
    assert!(matches!(
        unpack_verified_tar_zst(&archive, &destination, &wrong),
        Err(EngineError::HashMismatch { .. })
    ));
    assert_eq!(
        std::fs::read(destination.join("keep.txt")).expect("sentinel"),
        b"keep"
    );
    assert!(!destination.join("firmware").exists());
    assert_no_siblings(&destination);

    // A fresh destination is not even created.
    let fresh = dir.path().join("fresh");
    assert!(matches!(
        unpack_verified_tar_zst(&archive, &fresh, &wrong),
        Err(EngineError::HashMismatch { .. })
    ));
    assert!(!fresh.exists());
    assert_no_siblings(&fresh);
}

#[test]
fn verified_unpack_rejects_a_corrupt_archive_before_installing() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("broken.tar.zst");
    std::fs::write(&archive, b"not zstd").expect("corrupt archive");
    let destination = dir.path().join("engines");
    assert!(matches!(
        unpack_verified_tar_zst(&archive, &destination, &"0".repeat(64)),
        Err(EngineError::InvalidArchive(_))
    ));
    assert!(!destination.exists());
    assert_no_siblings(&destination);
}

#[test]
fn verified_unpack_rejects_traversal_and_cleans_the_staging_tree() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("evil.tar.zst");
    with_tar(&archive, |tar| {
        let mut header = raw_header("../escape.txt", 7);
        header.set_cksum();
        tar.append(&header, b"escaped".as_slice())
            .expect("append entry");
    })
    .expect("archive");
    let expected = digest(&archive);
    let destination = dir.path().join("engines");
    assert!(matches!(
        unpack_verified_tar_zst(&archive, &destination, &expected),
        Err(EngineError::UnsafePath(_))
    ));
    assert!(!destination.exists());
    assert!(!dir.path().join("escape.txt").exists());
    assert_no_siblings(&destination);
}

#[test]
fn verified_unpack_hashes_the_whole_file_not_only_the_tar_stream() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("trailing.tar.zst");
    write_archive(&archive, &[("firmware/OVMF_CODE.fd", b"data")]).expect("archive");
    // Bytes after the zstd frame are still part of the asset the index hashes;
    // the one-pass reader must not stop hashing where the tar stream ends.
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&archive)
        .expect("open archive");
    file.write_all(b"trailing bytes outside the zstd frame")
        .expect("append trailing bytes");
    drop(file);
    let expected = digest(&archive);
    let destination = dir.path().join("engines");
    unpack_verified_tar_zst(&archive, &destination, &expected).expect("whole-file digest matches");
    assert_eq!(
        std::fs::read(destination.join("firmware/OVMF_CODE.fd")).expect("content"),
        b"data"
    );
}

#[test]
fn verified_unpack_clears_a_staging_tree_left_by_a_crashed_attempt() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("engine.tar.zst");
    write_archive(&archive, &[("firmware/OVMF_CODE.fd", b"new")]).expect("archive");
    let expected = digest(&archive);
    let destination = dir.path().join("engines");
    // The deterministic staging name is what lets this attempt find the
    // half-unpacked tree a crashed one left behind.
    let staging = dir.path().join(".engines.staging");
    std::fs::create_dir_all(staging.join("firmware")).expect("stale staging");
    std::fs::write(staging.join("firmware/OVMF_CODE.fd"), b"stale").expect("stale file");
    unpack_verified_tar_zst(&archive, &destination, &expected).expect("unpack");
    assert_eq!(
        std::fs::read(destination.join("firmware/OVMF_CODE.fd")).expect("content"),
        b"new"
    );
    assert_no_siblings(&destination);
}

#[test]
fn verified_unpack_restores_a_backup_left_by_a_crashed_commit() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("engine.tar.zst");
    write_archive(&archive, &[("firmware/OVMF_CODE.fd", b"new")]).expect("archive");
    let expected = digest(&archive);
    let destination = dir.path().join("engines");
    std::fs::create_dir_all(&destination).expect("destination");
    std::fs::write(destination.join("old.txt"), b"old").expect("old install");
    // The crash window: the old tree is parked, the journal names it, and
    // nothing is installed yet.
    let backup = dir.path().join(".engines.backup-1-0");
    std::fs::rename(&destination, &backup).expect("park the old tree");
    std::fs::write(
        journal_sibling(&destination),
        backup
            .file_name()
            .expect("backup name")
            .to_string_lossy()
            .as_bytes(),
    )
    .expect("journal");
    unpack_verified_tar_zst(&archive, &destination, &expected).expect("unpack");
    assert_eq!(
        std::fs::read(destination.join("firmware/OVMF_CODE.fd")).expect("content"),
        b"new"
    );
    assert!(
        !destination.join("old.txt").exists(),
        "the restored tree is replaced by the new install, not merged"
    );
    assert!(!backup.exists(), "the parked tree is recovered, not leaked");
    assert_no_siblings(&destination);
}

#[test]
fn backup_restore_follows_the_journal_not_the_newest_mtime() {
    let dir = tempfile::tempdir().expect("temp dir");
    let destination = dir.path().join("engines");
    // Two parked trees; the newer one is created last, so mtime would pick it.
    let named = dir.path().join(".engines.backup-1-0");
    let newer = dir.path().join(".engines.backup-2-0");
    std::fs::create_dir_all(&named).expect("named backup");
    std::fs::write(named.join("marker.txt"), b"named").expect("named marker");
    std::fs::create_dir_all(&newer).expect("newer backup");
    std::fs::write(newer.join("marker.txt"), b"newer").expect("newer marker");
    std::fs::write(
        journal_sibling(&destination),
        named
            .file_name()
            .expect("backup name")
            .to_string_lossy()
            .as_bytes(),
    )
    .expect("journal");

    let archive = dir.path().join("engine.tar.zst");
    write_archive(&archive, &[("firmware/OVMF_CODE.fd", b"new")]).expect("archive");
    // A wrong digest exercises recovery without committing anything.
    assert!(matches!(
        unpack_verified_tar_zst(&archive, &destination, &"0".repeat(64)),
        Err(EngineError::HashMismatch { .. })
    ));
    assert_eq!(
        std::fs::read(destination.join("marker.txt")).expect("restored marker"),
        b"named",
        "the journal decides, never the mtime"
    );
    assert!(
        !newer.exists(),
        "the unreferenced backup is garbage-collected"
    );
    assert_no_siblings(&destination);
}

#[test]
fn verified_unpack_replaces_an_existing_install() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("engine.tar.zst");
    write_archive(&archive, &[("firmware/OVMF_CODE.fd", b"new")]).expect("archive");
    let expected = digest(&archive);
    let destination = dir.path().join("engines");
    std::fs::create_dir_all(&destination).expect("destination");
    std::fs::write(destination.join("stale.txt"), b"stale").expect("stale file");
    unpack_verified_tar_zst(&archive, &destination, &expected).expect("reinstall");
    assert!(
        !destination.join("stale.txt").exists(),
        "a reinstall must not merge stale files into the new bundle"
    );
    assert_eq!(
        std::fs::read(destination.join("firmware/OVMF_CODE.fd")).expect("content"),
        b"new"
    );
    assert_no_siblings(&destination);
}

#[test]
fn concurrent_verified_unpacks_to_one_destination_both_succeed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("engine.tar.zst");
    write_archive(&archive, &[("firmware/OVMF_CODE.fd", b"firmware data")]).expect("archive");
    let expected = digest(&archive);
    let destination = dir.path().join("engines");
    let mut threads = Vec::new();
    for _ in 0..2 {
        let archive = archive.clone();
        let destination = destination.clone();
        let expected = expected.clone();
        threads.push(std::thread::spawn(move || {
            unpack_verified_tar_zst(&archive, &destination, &expected)
        }));
    }
    for thread in threads {
        thread
            .join()
            .expect("installer thread")
            .expect("both installers must succeed");
    }
    assert_eq!(
        std::fs::read(destination.join("firmware/OVMF_CODE.fd")).expect("content"),
        b"firmware data"
    );
    assert_no_siblings(&destination);
}

#[cfg(unix)]
#[test]
fn read_only_directory_modes_do_not_wedge_extraction_or_the_next_install() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("modes.tar.zst");
    with_tar(&archive, |tar| {
        for (name, mode) in [("locked", 0o000_u32), ("readonly", 0o555)] {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(EntryType::Directory);
            header.set_size(0);
            header.set_mode(mode);
            tar.append_data(&mut header, name, &[][..])
                .expect("append directory");
            let mut file = tar::Header::new_gnu();
            file.set_size(4);
            file.set_mode(0o644);
            file.set_cksum();
            tar.append_data(&mut file, format!("{name}/payload.bin"), b"data".as_slice())
                .expect("append child");
        }
    })
    .expect("archive");
    let destination = dir.path().join("engines");
    let mode_of = |relative: &str| {
        std::fs::metadata(destination.join(relative))
            .expect("extracted entry")
            .permissions()
            .mode()
            & 0o777
    };
    unpack_tar_zst(&archive, &destination)
        .expect("a restrictive directory mode must not fail its children");
    assert_eq!(mode_of("readonly"), 0o555);
    assert_eq!(mode_of("locked"), 0o000);
    unpack_tar_zst(&archive, &destination)
        .expect("the next install must not wedge on 000/555 directories");
    assert_no_siblings(&destination);
    // Let `TempDir` clean up after the deliberately unreadable tree.
    for name in ["locked", "readonly"] {
        std::fs::set_permissions(
            destination.join(name),
            std::fs::Permissions::from_mode(0o755),
        )
        .expect("restore mode");
    }
}

#[cfg(unix)]
#[test]
fn plain_unpack_does_not_follow_a_preexisting_symlink() {
    let dir = tempfile::tempdir().expect("temp dir");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).expect("outside");
    let destination = dir.path().join("engines");
    std::fs::create_dir_all(&destination).expect("destination");
    std::os::unix::fs::symlink(&outside, destination.join("firmware")).expect("pre-existing link");
    let archive = dir.path().join("engine.tar.zst");
    write_archive(&archive, &[("firmware/OVMF_CODE.fd", b"data")]).expect("archive");
    unpack_tar_zst(&archive, &destination).expect("unpack");
    assert!(
        !outside.join("OVMF_CODE.fd").exists(),
        "extraction must not write through a pre-existing link"
    );
    assert!(destination.join("firmware/OVMF_CODE.fd").is_file());
    assert!(!destination.join("firmware").is_symlink());
}

#[test]
fn staging_occupied_by_a_file_is_cleared() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("engine.tar.zst");
    write_archive(&archive, &[("firmware/OVMF_CODE.fd", b"data")]).expect("archive");
    let destination = dir.path().join("engines");
    std::fs::write(staging_sibling(&destination), b"not a directory").expect("stale staging file");
    unpack_tar_zst(&archive, &destination).expect("install");
    assert!(destination.join("firmware/OVMF_CODE.fd").is_file());
    assert_no_siblings(&destination);
}

#[cfg(unix)]
#[test]
fn staging_occupied_by_a_dangling_symlink_is_cleared() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("engine.tar.zst");
    write_archive(&archive, &[("firmware/OVMF_CODE.fd", b"data")]).expect("archive");
    let destination = dir.path().join("engines");
    let staging = staging_sibling(&destination);
    std::os::unix::fs::symlink(dir.path().join("missing"), &staging)
        .expect("dangling staging link");
    unpack_tar_zst(&archive, &destination).expect("install");
    assert!(destination.join("firmware/OVMF_CODE.fd").is_file());
    assert!(!staging.exists());
}

#[test]
fn gnu_long_names_extract() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("long.tar.zst");
    let name = format!("firmware/{}/OVMF_CODE.fd", "a".repeat(200));
    write_archive(&archive, &[(name.as_str(), b"data")]).expect("archive");
    let destination = dir.path().join("engines");
    unpack_tar_zst(&archive, &destination).expect("GNU long name");
    assert_eq!(
        std::fs::read(destination.join(&name)).expect("content"),
        b"data"
    );
}

#[test]
fn oversized_long_name_is_refused_by_the_size_budget() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("bomb.tar.zst");
    let file = std::fs::File::create(&archive).expect("create");
    let mut encoder = zstd::stream::write::Encoder::new(file, 1).expect("encoder");
    // The tar reader buffers a GNU long-name payload completely before it
    // looks at the next entry, so the declared size alone must not decide
    // how much memory is spent.
    let declared = 512 * 1024 * 1024_u64;
    let mut header = raw_header("././@LongLink", declared);
    header.set_entry_type(EntryType::GNULongName);
    header.set_cksum();
    encoder.write_all(header.as_bytes()).expect("header");
    let chunk = vec![0_u8; 1024 * 1024];
    let chunks = MIN_DECOMPRESSED_BUDGET / (chunk.len() as u64) + 1;
    for _ in 0..chunks {
        encoder.write_all(&chunk).expect("payload");
    }
    encoder.finish().expect("finish zstd");

    let destination = dir.path().join("engines");
    match unpack_tar_zst(&archive, &destination) {
        Err(EngineError::InvalidArchive(message)) => {
            assert!(message.contains("budget"), "unexpected error: {message}");
        }
        other => panic!("expected a budget error, got {other:?}"),
    }
    assert!(!destination.exists());
    assert_no_siblings(&destination);
}

#[test]
fn verified_unpack_removes_staging_after_a_truncated_payload() {
    let dir = tempfile::tempdir().expect("temp dir");
    let archive = dir.path().join("engine.tar.zst");
    write_archive(&archive, &[("firmware/OVMF_CODE.fd", b"data")]).expect("archive");
    let truncated = std::fs::read(&archive).expect("archive bytes");
    let keep = truncated.len() - 5;
    std::fs::write(&archive, &truncated[..keep]).expect("truncate archive");
    let expected = digest(&archive);
    let destination = dir.path().join("engines");
    assert!(
        unpack_verified_tar_zst(&archive, &destination, &expected).is_err(),
        "a truncated zstd frame must not install"
    );
    assert!(!destination.exists());
    assert_no_siblings(&destination);
}

#[test]
fn a_forged_journal_never_touches_another_tree() {
    let dir = tempfile::tempdir().expect("temp dir");
    let destination = dir.path().join("engines");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).expect("outside");
    std::fs::write(outside.join("keep.txt"), b"keep").expect("outside file");
    std::fs::write(journal_sibling(&destination), b"../outside").expect("forged journal");
    let archive = dir.path().join("engine.tar.zst");
    write_archive(&archive, &[("firmware/OVMF_CODE.fd", b"new")]).expect("archive");
    let expected = digest(&archive);
    unpack_verified_tar_zst(&archive, &destination, &expected).expect("unpack");
    assert_eq!(
        std::fs::read(outside.join("keep.txt")).expect("outside file survived"),
        b"keep"
    );
    assert_no_siblings(&destination);
}

#[test]
fn gc_backups_collects_backups_when_destination_is_absent() {
    let dir = tempfile::tempdir().expect("temp dir");
    let destination = dir.path().join("engines");
    // A crashed commit parked the old tree but crashed before writing (or
    // after losing) the journal, so no destination is installed: the
    // orphaned backup must still be collected, not leaked forever.
    let backup = dir.path().join(".engines.backup-1-0");
    std::fs::create_dir_all(&backup).expect("backup");
    std::fs::write(backup.join("old.txt"), b"old").expect("stale file");
    gc_backups(&destination).expect("gc");
    assert!(!backup.exists(), "the orphaned backup must be collected");
}
