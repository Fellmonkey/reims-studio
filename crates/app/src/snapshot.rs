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

/// One internal snapshot of `disk.qcow2`, as reported by `qemu-img info`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SnapshotInfo {
    /// Numeric id assigned by qemu-img (rendered as text, as ids may be
    /// numbers or strings depending on the QEMU build).
    pub id: String,
    /// Snapshot tag, e.g. `studio-1796428531`.
    pub name: String,
    /// Creation time as Unix seconds, when qemu-img reported one.
    pub created_at_unix: i64,
    /// Human-readable creation time, formatted from `created_at_unix` (or the
    /// text form older QEMU builds report) — never a raw epoch number.
    pub created_label: String,
    /// Saved VM-state size; always zero for offline disk-only snapshots.
    pub vm_state_bytes: u64,
    /// Instruction count at snapshot time; zero for offline snapshots.
    pub icount: u64,
}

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

/// Parses `qemu-img info --output=json` into snapshot entries, newest last as
/// reported by qemu-img; callers reverse for display.
///
/// QEMU builds differ in the snapshot record shape (`id` number or string,
/// `date` text versus `date-sec`/`date-ns` numbers), so the parser reads the
/// fields it finds instead of deserialising into a rigid struct.
///
/// # Errors
///
/// Returns a message when the output is not valid JSON.
pub(crate) fn parse_snapshots_json(raw: &[u8]) -> Result<Vec<SnapshotInfo>, String> {
    let value: serde_json::Value = serde_json::from_slice(raw)
        .map_err(|error| format!("parse qemu-img info json: {error}"))?;
    let format = value
        .get("format")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if format != "qcow2" {
        return Ok(Vec::new());
    }
    let mut snapshots = Vec::new();
    let Some(entries) = value.get("snapshots").and_then(serde_json::Value::as_array) else {
        return Ok(snapshots);
    };
    for entry in entries {
        let Some(name) = entry.get("name").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let id = match entry.get("id") {
            Some(serde_json::Value::String(text)) => text.clone(),
            Some(serde_json::Value::Number(number)) => number.to_string(),
            _ => String::new(),
        };
        let created_at_unix = created_unix(entry);
        let created_label = created_label(entry, created_at_unix);
        let vm_state_bytes = entry
            .get("vm-state-size")
            .and_then(|field| {
                field
                    .as_u64()
                    .or_else(|| field.as_i64().map(|v| v.max(0) as u64))
            })
            .unwrap_or(0);
        let icount = entry
            .get("icount")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        snapshots.push(SnapshotInfo {
            id,
            name: name.to_owned(),
            created_at_unix,
            created_label,
            vm_state_bytes,
            icount,
        });
    }
    Ok(snapshots)
}

fn created_unix(entry: &serde_json::Value) -> i64 {
    if let Some(seconds) = entry.get("date-sec").and_then(serde_json::Value::as_i64)
        && seconds > 0
    {
        return seconds;
    }
    if let Some(nanos) = entry.get("date-ns").and_then(serde_json::Value::as_i64)
        && nanos > 0
    {
        return nanos / 1_000_000_000;
    }
    0
}

fn created_label(entry: &serde_json::Value, created_at_unix: i64) -> String {
    if created_at_unix > 0 {
        return format!("{} UTC", crate::suspend::format_unix_label(created_at_unix));
    }
    entry
        .get("date")
        .and_then(serde_json::Value::as_str)
        .map(|date| date.trim().to_owned())
        .unwrap_or_default()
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
    command
}

pub(crate) fn ensure_tools(img: &Path, disk: &Path) -> AppResult<()> {
    if !img.is_file() {
        return Err(AppError::Invalid(String::from(
            "engine bundle has no qemu-img binary",
        )));
    }
    if !disk.is_file() {
        return Err(AppError::Invalid(String::from("the VM has no disk.qcow2")));
    }
    Ok(())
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
    let info = crate::disk::parse_qcow2_info(&output.stdout)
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
    use super::*;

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

    #[test]
    fn parses_qemu_img_info_json_with_string_and_number_ids() {
        let raw = br#"{
            "format": "qcow2",
            "snapshots": [
                {"id": 1, "name": "studio-1", "date": "2026-12-05 02:55:31", "vm-state-size": 0},
                {"id": "2", "name": "studio-2", "date-sec": 1796428531, "vm-state-size": 4096}
            ]
        }"#;
        let snapshots = parse_snapshots_json(raw).expect("parse");
        assert_eq!(snapshots.len(), 2);
        assert_eq!(snapshots[0].id, "1");
        assert_eq!(snapshots[0].name, "studio-1");
        assert_eq!(snapshots[0].created_label, "2026-12-05 02:55:31");
        assert_eq!(snapshots[1].id, "2");
        assert_eq!(snapshots[1].created_at_unix, 1_796_428_531);
        assert_eq!(snapshots[1].vm_state_bytes, 4096);
    }

    #[test]
    fn snapshot_dates_are_formatted_not_epoch_seconds() {
        let raw = br#"{
            "format": "qcow2",
            "snapshots": [
                {"id": "1", "name": "real-qemu-shape", "date-sec": 1700000000, "date-nsec": 123,
                 "vm-state-size": 0, "vm-clock-sec": 0, "vm-clock-nsec": 0, "icount": 0}
            ]
        }"#;
        let snapshots = parse_snapshots_json(raw).expect("parse");
        assert_eq!(snapshots[0].created_at_unix, 1_700_000_000);
        assert_eq!(snapshots[0].created_label, "2023-11-14 22:13:20 UTC");
    }

    #[test]
    fn non_qcow2_and_snapshot_free_images_list_empty() {
        assert!(
            parse_snapshots_json(br#"{"format":"raw"}"#)
                .expect("parse")
                .is_empty()
        );
        assert!(
            parse_snapshots_json(br#"{"format":"qcow2"}"#)
                .expect("parse")
                .is_empty()
        );
        assert!(parse_snapshots_json(b"not json").is_err());
    }
}
