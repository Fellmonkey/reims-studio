//! QCOW2 disk operations through the bundled `qemu-img`.
//!
//! Compaction rewrites the image without the clusters freed inside the guest,
//! which returns their host space. It refuses linked (CoW overlay) images and
//! images with internal snapshots — compaction would discard those restore
//! points — and checks that the volume can hold a second copy plus a 2 GiB
//! safety margin before writing anything. The rewrite goes to a temporary
//! image, is verified with `qemu-img check`, and is swapped in with a backup
//! rename so a failed swap rolls the original back into place. A swap
//! interrupted between its two renames is recovered the next time the disk is
//! resolved for a start or snapshot ([`vm_disk_path`]), not only at the next
//! compaction.
//!
//! This module also covers resizing a disk image (with a pending-resize
//! journal beside it until the guest APFS volume is expanded) and importing
//! an existing disk image (vmdk/raw/qcow2) as a fresh qcow2.
//!
//! The work is split by operation: `compact` (compaction, overlay
//! creation), `resize` (growth + pending-resize journal), and `import`
//! (conversion of an existing image).

use std::path::{Path, PathBuf};

mod compact;
mod import;
mod installer;
mod resize;
mod trim;

#[cfg(test)]
pub(crate) use compact::compact_disk;
#[cfg(test)]
pub(crate) use compact::compact_disk_with_options_and_free_in;
pub(crate) use compact::{
    CompactOptions, CompactResult, compact_disk_in, compact_disk_with_l2_in,
    compact_disk_with_options_in, create_overlay, ensure_cloneable, recover_interrupted_compact,
    root_from_disk_path,
};
pub(crate) use import::{
    ensure_image_disk, ensure_raw_device_accessible, import_disk, import_disk_with_l2,
    is_raw_device_path,
};
pub(crate) use installer::{
    installer_file_size, installer_path_for, media_references_installer,
    remove_file_reporting_freed,
};
#[cfg(test)]
pub(crate) use resize::resize_disk;
pub(crate) use resize::{
    GUEST_APFS_EXPAND_COMMAND, GUEST_APFS_EXPAND_COMMAND_RECOVERY, PendingResize,
    RESIZE_STATE_HOST_DONE, ResizeResult, clear_pending_resize, parse_resize_target,
    pending_resize_for_virtual, read_pending_resize, resize_disk_in,
};
pub(crate) use trim::{
    TrimDecision, TrimOutcome, TrimUnsupported, parse_shrink_preflight, parse_shrink_result,
    trim_decision,
};

/// The VM's system-disk path, recovering an interrupted compaction swap
/// first.
///
/// Every start resolves the disk through here before QEMU is registered or
/// launched, so a crash between compaction's two renames (the original left
/// only at `.compact.bak`, no `disk.qcow2`) is repaired at the next start
/// instead of at the next compaction. Recovery is idempotent and a no-op
/// without its journal, so non-start callers are unaffected.
#[must_use]
pub(crate) fn vm_disk_path(
    root: &Path,
    name: &str,
    config: &reims_core::prelude::VmConfig,
) -> PathBuf {
    let disk = import::vm_disk_path(root, name, config);
    recover_interrupted_compact(&disk);
    disk
}

// Names whose only callers are the inline tests below (the qemu-img
// argument builders and preflight gates were private to the flat
// module's tests): cfg(test)-only at the same crate::disk:: paths.
// The flat module's `pub(crate) use crate::qimg::{...}` re-export is
// dropped: no caller anywhere names crate::disk::Qcow2* (everyone
// uses crate::qimg directly), and the submodules import qimg types
// directly now.
#[cfg(test)]
pub(crate) use compact::{
    build_compact_args, build_compact_convert_args, build_overlay_args, ensure_compactable,
};
#[cfg(test)]
pub(crate) use import::{build_import_args, ensure_importable};
#[cfg(test)]
pub(crate) use resize::{
    RESIZE_STATE_PREPARED, build_resize_args, ensure_resizable, write_pending_resize,
};
// Test-only helpers the inline tests reach through `crate::disk::` (they
// were private fns of the flat module before the split).
#[cfg(test)]
use import::{import_donor_running_with, import_source_is_destination};

#[cfg(test)]
mod compact_option_tests;
#[cfg(test)]
mod tests;

/// Open-path recovery tests: `vm_disk_path` is what a start resolves the
/// disk through, so these drive the same seam a start does.
#[cfg(test)]
mod open_tests {
    use std::path::Path;

    use reims_core::prelude::VmConfig;

    /// Writes the pending-compaction journal compaction leaves between its
    /// two renames.
    fn write_journal(disk: &Path) {
        std::fs::write(
            crate::fsutil::sibling_path(disk, "compact.json"),
            br#"{"state":"prepared","created_unix":0}"#,
        )
        .expect("journal");
    }

    fn vm_disk(root: &Path, name: &str) -> std::path::PathBuf {
        root.join("vms").join(name).join("disk.qcow2")
    }

    /// A crash between compaction's renames leaves the disk only at the
    /// backup path; opening the VM restores it before a start uses it.
    #[test]
    fn vm_open_restores_the_compact_backup_when_the_disk_is_missing() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let disk = vm_disk(root, "testvm");
        std::fs::create_dir_all(disk.parent().expect("vm dir")).expect("vm dir");
        let backup = crate::fsutil::sibling_path(&disk, "compact.bak");
        std::fs::write(&backup, b"original").expect("backup");
        write_journal(&disk);

        let opened = crate::disk::vm_disk_path(root, "testvm", &VmConfig::new("testvm"));

        assert_eq!(opened, disk);
        assert_eq!(std::fs::read(&disk).expect("restored disk"), b"original");
        assert!(!backup.exists(), "the backup was consumed");
        assert!(
            !crate::fsutil::sibling_path(&disk, "compact.json").exists(),
            "journal cleared"
        );
    }

    /// A crash after the new image landed leaves a complete disk plus the
    /// old backup; opening the VM keeps the disk and reclaims the backup.
    #[test]
    fn vm_open_reclaims_the_compact_backup_when_the_disk_exists() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let disk = vm_disk(root, "testvm");
        std::fs::create_dir_all(disk.parent().expect("vm dir")).expect("vm dir");
        let backup = crate::fsutil::sibling_path(&disk, "compact.bak");
        std::fs::write(&disk, b"compacted").expect("disk");
        std::fs::write(&backup, b"original").expect("backup");
        write_journal(&disk);

        let opened = crate::disk::vm_disk_path(root, "testvm", &VmConfig::new("testvm"));

        assert_eq!(opened, disk);
        assert_eq!(std::fs::read(&disk).expect("disk"), b"compacted");
        assert!(!backup.exists(), "the redundant backup is removed");
        assert!(
            !crate::fsutil::sibling_path(&disk, "compact.json").exists(),
            "journal cleared"
        );
    }
}
