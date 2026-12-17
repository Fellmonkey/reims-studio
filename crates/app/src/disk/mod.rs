//! QCOW2 disk operations through the bundled `qemu-img`.
//!
//! Compaction rewrites the image without the clusters freed inside the guest,
//! which returns their host space. It refuses linked (CoW overlay) images and
//! images with internal snapshots — compaction would discard those restore
//! points — and checks that the volume can hold a second copy plus a 2 GiB
//! safety margin before writing anything. The rewrite goes to a temporary
//! image, is verified with `qemu-img check`, and is swapped in with a backup
//! rename so a failed swap rolls the original back into place.
//!
//! This module also covers resizing a disk image (with a pending-resize
//! journal beside it until the guest APFS volume is expanded) and importing
//! an existing disk image (vmdk/raw/qcow2) as a fresh qcow2.
//!
//! The work is split by operation: `compact` (compaction, overlay
//! creation), `resize` (growth + pending-resize journal), and `import`
//! (conversion of an existing image).

mod compact;
mod import;
mod resize;

pub(crate) use compact::{
    CompactResult, compact_disk, compact_disk_with_l2, create_overlay, ensure_cloneable,
    root_from_disk_path,
};
pub(crate) use import::{
    ensure_image_disk, ensure_raw_device_accessible, import_disk, import_disk_with_l2,
    is_raw_device_path, vm_disk_path,
};
pub(crate) use resize::{
    GUEST_APFS_EXPAND_COMMAND, GUEST_APFS_EXPAND_COMMAND_RECOVERY, PendingResize,
    RESIZE_STATE_HOST_DONE, ResizeResult, clear_pending_resize, parse_resize_target,
    pending_resize_for_virtual, read_pending_resize, resize_disk,
};

// Names whose only callers are the inline tests below (the qemu-img
// argument builders and preflight gates were private to the flat
// module's tests): cfg(test)-only at the same crate::disk:: paths.
// The flat module's `pub(crate) use crate::qimg::{...}` re-export is
// dropped: no caller anywhere names crate::disk::Qcow2* (everyone
// uses crate::qimg directly), and the submodules import qimg types
// directly now.
#[cfg(test)]
pub(crate) use compact::{build_compact_args, build_overlay_args, ensure_compactable};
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
mod tests;
