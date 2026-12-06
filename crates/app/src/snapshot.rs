//! Internal qcow2 snapshots of the VM system disk via the bundled `qemu-img`.
//!
//! Snapshots are disk-only restore points: they roll `disk.qcow2` back, but do
//! not capture RAM, OpenCore or `vm.toml`. The VM must be stopped before a
//! snapshot is created, restored or deleted; listing only reads image metadata
//! and forces share access, so it works in either state.

use std::path::Path;
use std::process::Command;

use crate::error::{AppError, AppResult};
use crate::output;
use crate::qimg::ensure_tools;

// The snapshot record and its parser live in `qimg` (shared with disk
// compaction); re-exported here so `snapshot::SnapshotInfo` keeps working.
pub(crate) use crate::qimg::SnapshotInfo;

/// Everything the dashboard shows about the disk's restore points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SnapshotList {
    /// Snapshots in creation order as qemu-img reports them.
    pub snapshots: Vec<SnapshotInfo>,
    /// Host bytes the disk image occupies right now.
    pub disk_actual_bytes: u64,
    /// Guest-visible disk size.
    pub disk_virtual_bytes: u64,
    /// Image format as reported (snapshots exist only on qcow2).
    pub format: String,
}

/// A snapshot operation and the `qemu-img snapshot` flag that selects it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SnapshotOp {
    /// Create a restore point (`-c`).
    Create,
    /// Roll the disk back to a restore point (`-a`).
    Restore,
    /// Delete a restore point (`-d`).
    Delete,
}

impl SnapshotOp {
    /// The flag `qemu-img snapshot` expects for this operation.
    pub(crate) const fn flag(self) -> &'static str {
        match self {
            Self::Create => "-c",
            Self::Restore => "-a",
            Self::Delete => "-d",
        }
    }

    /// Past-tense verb for status lines, e.g. `snapshot studio-1 created`.
    pub(crate) const fn verb(self) -> &'static str {
        match self {
            Self::Create => "created",
            Self::Restore => "restored",
            Self::Delete => "deleted",
        }
    }

    /// Gerund used in progress toasts, e.g. `Restoring snapshot`.
    pub(crate) const fn working(self) -> &'static str {
        match self {
            Self::Create => "Creating snapshot",
            Self::Restore => "Restoring snapshot",
            Self::Delete => "Deleting snapshot",
        }
    }
}

/// Trims and validates a snapshot tag.
///
/// The rules mirror the upstream-facing contract: at most 64 characters, no
/// controls and no quotes, so a tag can always be shown verbatim and passed to
/// `qemu-img` without shell quoting.
///
/// # Errors
///
/// Returns a human-readable reason when the tag is empty, too long or contains
/// a forbidden character.
pub(crate) fn validate_snapshot_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(String::from("snapshot name is required"));
    }
    if name.chars().count() > 64 {
        return Err(String::from("snapshot name must be 64 characters or fewer"));
    }
    if name.chars().any(|character| {
        character < '\u{20}'
            || character == '\u{7f}'
            || matches!(character, '"' | '\'' | '`' | '\\')
    }) {
        return Err(String::from("snapshot name contains invalid characters"));
    }
    Ok(name.to_owned())
}

/// Builds the `qemu-img snapshot` command for one operation.
///
/// `qemu-img snapshot` is a subcommand dispatcher: the tag is the value of the
/// operation flag (`-c`/`-a`/`-d`), not a positional argument. Passing the tag
/// positionally makes qemu-img answer "Expecting one image file name".
pub(crate) fn snapshot_command(img: &Path, disk: &Path, op: SnapshotOp, tag: &str) -> Command {
    let mut command = Command::new(img);
    command
        .args(["snapshot", op.flag(), tag, "-f", "qcow2"])
        .arg(disk);
    output::no_console_window(&mut command);
    command
}

/// Lists the internal snapshots of `disk` via `qemu-img info --output=json`.
///
/// # Errors
///
/// Returns the tool failure when `qemu-img` is missing or refuses to read the
/// image.
pub(crate) fn list_snapshots(img: &Path, disk: &Path) -> AppResult<SnapshotList> {
    ensure_tools(img, disk)?;
    let mut command = Command::new(img);
    output::no_console_window(&mut command);
    let output = command
        .args(["info", "--force-share", "--output=json"])
        .arg(disk)
        .output()
        .map_err(|error| AppError::Task(format!("cannot run qemu-img: {error}")))?;
    if !output.status.success() {
        return Err(AppError::Task(format!(
            "qemu-img info failed: {}",
            output::detail(&output)
        )));
    }
    let info = crate::qimg::parse_qcow2_info(&output.stdout)
        .map_err(|error| AppError::Task(format!("qemu-img info failed: {error}")))?;
    Ok(SnapshotList {
        snapshots: info.snapshots,
        disk_actual_bytes: info.actual_bytes,
        disk_virtual_bytes: info.virtual_bytes,
        format: info.format,
    })
}

/// Runs one snapshot operation and returns a one-line summary for the log.
///
/// # Errors
///
/// Returns the tool's stderr when `qemu-img` rejects the operation, for
/// example because the image is locked by a running VM.
pub(crate) fn run_snapshot_op(
    img: &Path,
    disk: &Path,
    op: SnapshotOp,
    tag: &str,
) -> AppResult<String> {
    ensure_tools(img, disk)?;
    let tag = validate_snapshot_name(tag).map_err(AppError::Invalid)?;
    let output = snapshot_command(img, disk, op, &tag)
        .output()
        .map_err(|error| AppError::Task(format!("cannot run qemu-img: {error}")))?;
    if output.status.success() {
        Ok(format!("snapshot {tag} {}", op.verb()))
    } else {
        Err(AppError::Task(format!(
            "qemu-img snapshot {} failed: {}",
            op.flag(),
            output::detail(&output)
        )))
    }
}

#[cfg(test)]
mod tests {
    use crate::snapshot::SnapshotOp;
    use crate::snapshot::snapshot_command;
    use crate::snapshot::validate_snapshot_name;
    use std::path::Path;

    #[test]
    fn snapshot_operations_map_to_the_qemu_img_flags() {
        assert_eq!(SnapshotOp::Create.flag(), "-c");
        assert_eq!(SnapshotOp::Restore.flag(), "-a");
        assert_eq!(SnapshotOp::Delete.flag(), "-d");
        let image = Path::new("C:/engine/bin/qemu-img.exe");
        let disk = Path::new("C:/vms/mac/disk.qcow2");
        for (op, flag) in [
            (SnapshotOp::Create, "-c"),
            (SnapshotOp::Restore, "-a"),
            (SnapshotOp::Delete, "-d"),
        ] {
            let command = snapshot_command(image, disk, op, "studio-1");
            let arguments: Vec<String> = command
                .get_args()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect();
            assert_eq!(
                arguments,
                [
                    "snapshot",
                    flag,
                    "studio-1",
                    "-f",
                    "qcow2",
                    &disk.to_string_lossy()
                ]
            );
        }
    }

    #[test]
    fn snapshot_restore_and_delete_use_the_apply_and_delete_flags() {
        let image = Path::new("C:/engine/bin/qemu-img.exe");
        let disk = Path::new("C:/vms/mac/disk.qcow2");
        for (op, flag) in [(SnapshotOp::Restore, "-a"), (SnapshotOp::Delete, "-d")] {
            let command = snapshot_command(image, disk, op, "studio-1");
            let arguments: Vec<String> = command
                .get_args()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect();
            assert_eq!(arguments[1], flag);
            assert_eq!(arguments[2], "studio-1");
        }
    }

    #[test]
    fn snapshot_names_are_trimmed_and_bounded() {
        assert_eq!(
            validate_snapshot_name("  keep-me  ").expect("valid"),
            "keep-me"
        );
        assert!(validate_snapshot_name("").is_err());
        assert!(validate_snapshot_name("   ").is_err());
        assert!(validate_snapshot_name(&"x".repeat(65)).is_err());
        assert!(validate_snapshot_name("bad\"name").is_err());
        assert!(validate_snapshot_name("bad\\name").is_err());
        assert!(validate_snapshot_name("bad\nname").is_err());
    }
}
