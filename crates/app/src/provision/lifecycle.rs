//! REIMSPROV image lifecycle: secure wipe, marker files, and the pure
//! attach/strip decision the VM-start sync drives (see
//! `vm::lifecycle::sync_provision_args_with`); a successful strip-path
//! wipe also records the stored `[provision]` state as `Wiped`.
//!
//! The semantics mirror `SecureRemoveProvisionImage` and the
//! `syncOfflineHelper` decision in the Reims-Go reference, adapted to
//! Rust's std-only filesystem surface (no `os.OpenRoot` pinning: entries
//! are type-checked with `symlink_metadata` immediately before use,
//! which closes the practical follow-a-symlink hole for a user-owned VM
//! directory).

use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::Path;

use super::{
    PROVISION_READY_MARKER_FILENAME, PROVISION_STAGED_MARKER_FILENAME,
    PROVISION_WIPE_PENDING_FILENAME, ProvisionError, provision_image_path,
};

/// What one [`secure_remove_provision_image`] call ended with. The
/// `WipePending` variant is the signal that the image could not be
/// wiped/deleted now (e.g. QEMU still holds it open on Windows) and the
/// wipe-pending marker was recorded for the next cold start — the file
/// was deliberately *not* deleted unwiped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SecureRemoveOutcome {
    /// The image was zeroed, synced and removed.
    Removed,
    /// There was no image to wipe (markers were still cleaned up).
    AlreadyAbsent,
    /// The image path was a symlink: the link itself was unlinked
    /// without following it, so its target is untouched.
    SymlinkUnlinked,
    /// Wiping/deleting failed (locked, read-only clearing failed, …);
    /// the wipe-pending marker is set and the image remains on disk to
    /// be retried — never attach it again, never delete it unwiped.
    WipePending,
}

/// Startup decision for the REIMSPROV disk. See
/// [`provision_attach_decision`] for the exact table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProvisionAttachDecision {
    /// Attach (merge) the provision args for this boot.
    Attach,
    /// Strip the provision args and securely wipe the image.
    StripAndWipe,
    /// No image action this boot (stale args may still be stripped by
    /// the caller, as in the Go else-branch).
    Noop,
}

/// Decides the REIMSPROV lifecycle for one cold start, mirroring the Go
/// `syncOfflineHelper`:
///
/// - Attach iff an image exists, no wipe is pending, and the boot will
///   reach provisioning: an installer is attached, recovery mode is
///   active, or the one-shot staged marker is still unconsumed.
/// - StripAndWipe iff attaching does not apply *and* a wipe is pending
///   or the installer has been extracted outside recovery (the image
///   has done its job or must never be re-attached).
/// - Noop otherwise (no image, but an installer/recovery boot is in
///   flight and nothing needs wiping).
pub(crate) fn provision_attach_decision(
    has_image: bool,
    installer_attached: bool,
    in_recovery: bool,
    staged: bool,
    wipe_pending: bool,
) -> ProvisionAttachDecision {
    if has_image && !wipe_pending && (installer_attached || in_recovery || staged) {
        ProvisionAttachDecision::Attach
    } else if wipe_pending || (!installer_attached && !in_recovery) {
        ProvisionAttachDecision::StripAndWipe
    } else {
        ProvisionAttachDecision::Noop
    }
}

fn marker_path(vm_dir: &Path, filename: &str) -> std::path::PathBuf {
    if vm_dir.as_os_str().is_empty() {
        return std::path::PathBuf::new();
    }
    vm_dir.join(filename)
}

fn marker_exists(vm_dir: &Path, filename: &str) -> bool {
    if vm_dir.as_os_str().is_empty() {
        return false;
    }
    std::fs::symlink_metadata(marker_path(vm_dir, filename))
        .is_ok_and(|metadata| metadata.file_type().is_file())
}

fn remove_marker(vm_dir: &Path, filename: &str) {
    if vm_dir.as_os_str().is_empty() {
        return;
    }
    // `remove_file` on a symlink unlinks the link itself, never its target.
    let _ = std::fs::remove_file(marker_path(vm_dir, filename));
}

/// Writes a marker file (`"1\n"`) atomically via
/// [`crate::fsutil::write_atomic`], refusing to follow a symlink planted
/// at the marker path.
///
/// # Errors
///
/// Returns [`ProvisionError::SymlinkRefused`] when the marker path is a
/// symlink, [`ProvisionError::NotRegular`] when it exists as a
/// non-regular entry, or the underlying I/O error.
pub(crate) fn write_marker(vm_dir: &Path, filename: &str) -> Result<(), ProvisionError> {
    let path = marker_path(vm_dir, filename);
    if path.as_os_str().is_empty() {
        return Err(ProvisionError::Invalid(String::from(
            "VM directory is required",
        )));
    }
    if let Ok(metadata) = std::fs::symlink_metadata(&path) {
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            return Err(ProvisionError::SymlinkRefused);
        }
        if !file_type.is_file() {
            return Err(ProvisionError::NotRegular(path));
        }
    }
    crate::fsutil::write_atomic(&path, b"1\n").map_err(ProvisionError::Io)
}

fn write_wipe_pending_marker(vm_dir: &Path) -> Result<(), ProvisionError> {
    write_marker(vm_dir, PROVISION_WIPE_PENDING_FILENAME)
}

/// Whether a freshly staged REIMSPROV image is waiting for its first
/// boot (the Go `HasProvisionStagedMarker`).
pub(crate) fn has_provision_staged_marker(vm_dir: &Path) -> bool {
    marker_exists(vm_dir, PROVISION_STAGED_MARKER_FILENAME)
}

/// Consumes the one-shot staged marker (the Go
/// `ClearProvisionStagedMarker`).
pub(crate) fn clear_provision_staged_marker(vm_dir: &Path) {
    remove_marker(vm_dir, PROVISION_STAGED_MARKER_FILENAME);
}

/// Whether a previous wipe could not finish and the next cold start
/// must wipe without re-attaching (the Go `HasProvisionWipePending`).
pub(crate) fn has_provision_wipe_pending(vm_dir: &Path) -> bool {
    marker_exists(vm_dir, PROVISION_WIPE_PENDING_FILENAME)
}

/// Records that the provision-ready serial marker was observed (the Go
/// `WriteProvisionReadyMarker`).
///
/// # Errors
///
/// Returns [`ProvisionError`] if the marker cannot be written without
/// following a symlink (see [`write_marker`]).
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "provision ready-marker observation is not wired into boot yet; the trio is pinned by lifecycle tests"
    )
)]
pub(crate) fn write_provision_ready_marker(vm_dir: &Path) -> Result<(), ProvisionError> {
    write_marker(vm_dir, PROVISION_READY_MARKER_FILENAME)
}

/// Whether the persisted provision-ready marker exists.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "provision ready-marker observation is not wired into boot yet; the trio is pinned by lifecycle tests"
    )
)]
pub(crate) fn has_provision_ready_marker(vm_dir: &Path) -> bool {
    marker_exists(vm_dir, PROVISION_READY_MARKER_FILENAME)
}

/// Removes any persisted provision-ready marker.
#[expect(
    dead_code,
    reason = "provision ready-marker observation is not wired into boot yet; kept with its write/has siblings for that wiring"
)]
pub(crate) fn clear_provision_ready_marker(vm_dir: &Path) {
    remove_marker(vm_dir, PROVISION_READY_MARKER_FILENAME);
}

/// Makes a read-only regular file writable in place (without following
/// a symlink — callers check the type first). Windows clears the
/// read-only attribute; Unix falls back to `0600` like the Go wipe
/// retry.
#[allow(
    clippy::permissions_set_readonly_false,
    reason = "off-Unix this only clears the read-only attribute; the Unix path sets 0600 explicitly"
)]
fn ensure_writable(path: &Path) -> Result<(), ProvisionError> {
    let metadata = std::fs::metadata(path).map_err(ProvisionError::Io)?;
    if !metadata.permissions().readonly() {
        return Ok(());
    }
    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::Permissions::from_mode(0o600)
    };
    #[cfg(not(unix))]
    let permissions = {
        let mut permissions = metadata.permissions();
        permissions.set_readonly(false);
        permissions
    };
    std::fs::set_permissions(path, permissions).map_err(ProvisionError::Io)
}

/// Overwrites the whole open file with zeros in 64 KiB chunks and syncs.
fn overwrite_zeros(file: &std::fs::File, size: u64) -> Result<(), ProvisionError> {
    let mut remaining = size;
    let zeros = [0_u8; 64 * 1024];
    // `Write` is implemented for `&File`; the handle was just opened at
    // offset 0, so sequential writes overwrite from the start.
    let mut writer = file;
    while remaining > 0 {
        let zero_len = u64::try_from(zeros.len()).unwrap_or(0);
        let chunk_len = usize::try_from(remaining.min(zero_len)).unwrap_or(0);
        writer
            .write_all(&zeros[..chunk_len])
            .map_err(ProvisionError::Io)?;
        remaining -= u64::try_from(chunk_len).unwrap_or(0);
    }
    writer.sync_all().map_err(ProvisionError::Io)?;
    Ok(())
}

/// Zeroes and removes `<vm_dir>/.reims-studio-provision.img` so password
/// hashes do not linger after provisioning finishes or a VM is deleted.
///
/// Order is load-bearing: the file is overwritten with zeros and synced
/// *before* any removal. If opening, zeroing or removing fails (for
/// example QEMU still holds the file open on Windows), the wipe-pending
/// marker is written and [`SecureRemoveOutcome::WipePending`] is
/// returned — the unwiped file is never deleted. A symlink at the image
/// path is unlinked itself, never followed. Staged/ready markers are
/// cleaned up entry-first, mirroring the Go implementation.
///
/// # Errors
///
/// Returns [`ProvisionError::NotRegular`] when the image path is a
/// directory/special file (a wipe-pending marker is still recorded), and
/// propagates marker I/O errors when the pending state cannot even be
/// persisted.
pub(crate) fn secure_remove_provision_image(
    vm_dir: &Path,
) -> Result<SecureRemoveOutcome, ProvisionError> {
    let path = provision_image_path(vm_dir);
    if path.as_os_str().is_empty() {
        return Ok(SecureRemoveOutcome::AlreadyAbsent);
    }

    remove_marker(vm_dir, PROVISION_STAGED_MARKER_FILENAME);
    remove_marker(vm_dir, PROVISION_READY_MARKER_FILENAME);

    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            remove_marker(vm_dir, PROVISION_WIPE_PENDING_FILENAME);
            return Ok(SecureRemoveOutcome::AlreadyAbsent);
        }
        Err(error) => {
            let _ = write_wipe_pending_marker(vm_dir);
            return Err(ProvisionError::Io(error));
        }
    };
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        return match std::fs::remove_file(&path) {
            Ok(()) => {
                remove_marker(vm_dir, PROVISION_WIPE_PENDING_FILENAME);
                Ok(SecureRemoveOutcome::SymlinkUnlinked)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                remove_marker(vm_dir, PROVISION_WIPE_PENDING_FILENAME);
                Ok(SecureRemoveOutcome::SymlinkUnlinked)
            }
            Err(error) => {
                write_wipe_pending_marker(vm_dir)?;
                Err(ProvisionError::Io(error))
            }
        };
    }
    if !file_type.is_file() {
        let _ = write_wipe_pending_marker(vm_dir);
        return Err(ProvisionError::NotRegular(path));
    }

    // From here any failure means "wipe pending": record the marker and
    // report it, leaving the (possibly partially zeroed) file in place.
    let attempt = |path: &Path, size: u64| -> Result<(), ProvisionError> {
        ensure_writable(path)?;
        let file = OpenOptions::new().write(true).open(path)?;
        overwrite_zeros(&file, size)?;
        drop(file);
        std::fs::remove_file(path)?;
        Ok(())
    };
    match attempt(&path, metadata.len()) {
        Ok(()) => {
            remove_marker(vm_dir, PROVISION_WIPE_PENDING_FILENAME);
            Ok(SecureRemoveOutcome::Removed)
        }
        Err(ProvisionError::Io(error)) if error.kind() == ErrorKind::NotFound => {
            // Removed by a concurrent actor after zeroing — the bytes
            // that matter (the zeroed contents) are gone with the file.
            remove_marker(vm_dir, PROVISION_WIPE_PENDING_FILENAME);
            Ok(SecureRemoveOutcome::Removed)
        }
        Err(_) => {
            write_wipe_pending_marker(vm_dir)?;
            Ok(SecureRemoveOutcome::WipePending)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ProvisionAttachDecision, SecureRemoveOutcome, clear_provision_staged_marker,
        has_provision_ready_marker, has_provision_staged_marker, has_provision_wipe_pending,
        provision_attach_decision, secure_remove_provision_image, write_marker,
        write_provision_ready_marker,
    };
    use crate::provision::{
        PROVISION_READY_MARKER_FILENAME, PROVISION_STAGED_MARKER_FILENAME, provision_image_path,
    };

    #[test]
    fn decision_table_matches_go_startprep_semantics() {
        use ProvisionAttachDecision::{Attach, Noop, StripAndWipe};
        // (has_image, installer, recovery, staged, wipe_pending) -> want
        let cases: [(bool, bool, bool, bool, bool, ProvisionAttachDecision); 16] = [
            // Installer attached: attach whenever an image exists.
            (true, true, false, false, false, Attach),
            (true, true, true, false, false, Attach),
            (true, true, false, true, false, Attach),
            // Recovery without installer: attach.
            (true, false, true, false, false, Attach),
            // Staged-once (installer already extracted, not recovery):
            // first such boot attaches, consuming the marker.
            (true, false, false, true, false, Attach),
            // Installer extracted, not recovery, marker consumed: wipe.
            (true, false, false, false, false, StripAndWipe),
            // Wipe pending overrides everything, incl. installer/recovery.
            (true, true, true, true, true, StripAndWipe),
            (true, false, true, false, true, StripAndWipe),
            (false, false, false, false, true, StripAndWipe),
            // No image but installer/recovery in flight: nothing to do.
            (false, true, false, false, false, Noop),
            (false, false, true, false, false, Noop),
            (false, true, true, true, false, Noop),
            // No image, nothing attached: wipe attempt is a safe no-op
            // sweep (clears stale markers).
            (false, false, false, false, false, StripAndWipe),
            (false, false, false, true, false, StripAndWipe),
            // Image present but only recovery exited via staged consume
            // path already covered above; recovery+staged attaches.
            (true, false, true, true, false, Attach),
            (true, true, false, false, true, StripAndWipe),
        ];
        for (has_image, installer, recovery, staged, wipe, want) in cases {
            assert_eq!(
                provision_attach_decision(has_image, installer, recovery, staged, wipe),
                want,
                "has_image={has_image} installer={installer} recovery={recovery} \
                 staged={staged} wipe_pending={wipe}"
            );
        }
    }

    #[test]
    fn secure_remove_zeroes_and_deletes_regular_image_and_clears_markers() {
        let dir = tempfile::tempdir().expect("temp dir");
        let vm_dir = dir.path();
        let image = provision_image_path(vm_dir);
        std::fs::write(&image, vec![b'S'; 200_000]).expect("seed image");
        write_marker(vm_dir, PROVISION_STAGED_MARKER_FILENAME).expect("staged marker");
        write_provision_ready_marker(vm_dir).expect("ready marker");
        assert!(has_provision_staged_marker(vm_dir));
        assert!(has_provision_ready_marker(vm_dir));

        // Spy on the zeroing by checking the outcome + absence afterwards;
        // the zero-then-delete order is covered by the locked-file test
        // (unwiped bytes must survive a refused removal).
        let outcome = secure_remove_provision_image(vm_dir).expect("secure remove");
        assert_eq!(outcome, SecureRemoveOutcome::Removed);
        assert!(!image.exists());
        assert!(!has_provision_staged_marker(vm_dir));
        assert!(!has_provision_ready_marker(vm_dir));
        assert!(!has_provision_wipe_pending(vm_dir));

        // A second call is an idempotent AlreadyAbsent.
        assert_eq!(
            secure_remove_provision_image(vm_dir).expect("again"),
            SecureRemoveOutcome::AlreadyAbsent
        );
    }

    #[test]
    fn secure_remove_succeeds_on_read_only_image() {
        let dir = tempfile::tempdir().expect("temp dir");
        let vm_dir = dir.path();
        let image = provision_image_path(vm_dir);
        std::fs::write(&image, b"secret-readonly-provision").expect("seed");
        let mut permissions = std::fs::metadata(&image).expect("stat").permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&image, permissions).expect("make readonly");

        let outcome = secure_remove_provision_image(vm_dir).expect("secure remove");
        assert_eq!(outcome, SecureRemoveOutcome::Removed);
        assert!(!image.exists());
        assert!(!has_provision_wipe_pending(vm_dir));
    }

    #[test]
    fn secure_remove_refuses_to_follow_symlinked_image() {
        let dir = tempfile::tempdir().expect("temp dir");
        let vm_dir = dir.path();
        let victim = vm_dir.join("disk.qcow2");
        std::fs::write(&victim, b"precious-disk-bytes").expect("seed victim");
        let link = provision_image_path(vm_dir);
        // Shared helper: tries a symlink, then (directories only) a
        // Windows junction; a file link refused by the host skips.
        if !reims_testkit::make_symlink(&victim, &link) {
            // Symlink creation needs privileges on some Windows setups;
            // the Go suite skips the same way.
            eprintln!("skipping symlink test: cannot create symlink");
            return;
        }

        let outcome = secure_remove_provision_image(vm_dir).expect("secure remove");
        assert_eq!(outcome, SecureRemoveOutcome::SymlinkUnlinked);
        assert!(
            std::fs::symlink_metadata(&link).is_err(),
            "link itself unlinked"
        );
        assert_eq!(
            std::fs::read(&victim).expect("victim readable"),
            b"precious-disk-bytes",
            "symlink target must be untouched"
        );
    }

    #[test]
    fn marker_write_refuses_symlink_target() {
        let dir = tempfile::tempdir().expect("temp dir");
        let vm_dir = dir.path();
        let victim = vm_dir.join("marker-victim.txt");
        std::fs::write(&victim, b"untouched").expect("seed victim");
        let link = vm_dir.join(PROVISION_READY_MARKER_FILENAME);
        if !reims_testkit::make_symlink(&victim, &link) {
            eprintln!("skipping symlink marker test: cannot create symlink");
            return;
        }
        assert!(
            write_provision_ready_marker(vm_dir).is_err(),
            "marker write through a symlink must be refused"
        );
        assert!(!has_provision_ready_marker(vm_dir));
        assert_eq!(std::fs::read(&victim).expect("victim"), b"untouched");
    }

    #[test]
    fn secure_remove_clears_staged_marker_via_clear_helper() {
        let dir = tempfile::tempdir().expect("temp dir");
        write_marker(dir.path(), PROVISION_STAGED_MARKER_FILENAME).expect("marker");
        assert!(has_provision_staged_marker(dir.path()));
        clear_provision_staged_marker(dir.path());
        assert!(!has_provision_staged_marker(dir.path()));
    }

    /// Locked-file reproduction (Windows): hold the image open with
    /// share mode 0 so the wipe open must fail. The file must survive
    /// *unwiped-but-present* with the wipe-pending marker set; after
    /// releasing the lock a retry removes it.
    #[cfg(windows)]
    #[test]
    fn locked_image_yields_wipe_pending_and_survives() {
        use std::os::windows::ffi::OsStrExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let vm_dir = dir.path();
        let image = provision_image_path(vm_dir);
        let payload = b"SECRET_HASH_DATA";
        std::fs::write(&image, payload).expect("seed image");

        let wide: Vec<u16> = image
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            windows_sys::Win32::Storage::FileSystem::CreateFileW(
                wide.as_ptr(),
                // GENERIC_READ | GENERIC_WRITE (raw access masks; the
                // named constants are not in this windows-sys module).
                0x8000_0000 | 0x4000_0000,
                0,
                std::ptr::null_mut(),
                windows_sys::Win32::Storage::FileSystem::OPEN_EXISTING,
                windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(
            handle,
            windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE,
            "lock handle must open"
        );
        let outcome = secure_remove_provision_image(vm_dir).expect("secure remove while locked");
        assert_eq!(outcome, SecureRemoveOutcome::WipePending);
        assert!(has_provision_wipe_pending(vm_dir));
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(handle);
        }
        // Not deleted unwiped: the original bytes are still there.
        assert_eq!(std::fs::read(&image).expect("locked image bytes"), payload);
        // Retry after release completes the wipe.
        assert_eq!(
            secure_remove_provision_image(vm_dir).expect("retry"),
            SecureRemoveOutcome::Removed
        );
        assert!(!image.exists());
        assert!(!has_provision_wipe_pending(vm_dir));
    }
}
