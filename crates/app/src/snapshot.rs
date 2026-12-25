//! Internal qcow2 snapshots of the VM system disk via the bundled `qemu-img`.
//!
//! Snapshots are disk-only restore points: they roll `disk.qcow2` back, but do
//! not capture RAM, OpenCore or `vm.toml`. The VM must be stopped before a
//! snapshot is created, restored or deleted; listing only reads image metadata
//! and forces share access, so it works in either state.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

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
    /// Pending host resize whose guest APFS expansion is still outstanding,
    /// when the marker beside the disk still applies to its current size.
    pub pending_resize: Option<crate::disk::PendingResize>,
    /// Whether the image currently carries extended L2 entries, as
    /// qemu-img reported its creation options (`None` when it did not
    /// say — a pre-extensions image or a non-qcow2 format).
    pub extended_l2: Option<bool>,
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
}

/// Trims and validates a snapshot tag.
///
/// The rules mirror the upstream-facing contract: at most 64 characters, no
/// controls, quotes or path separators, and no dot-leading name, so a tag can
/// always be shown verbatim and passed to `qemu-img` without shell quoting.
///
/// # Errors
///
/// Returns a human-readable reason when the tag is empty, too long or contains
/// a forbidden character.
pub(crate) fn validate_snapshot_name(
    name: &str,
    tr: &crate::i18n::Translator,
) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(tr.format("act-snap-name-required"));
    }
    if name.chars().count() > 64 {
        return Err(tr.format("act-snap-name-too-long"));
    }
    // A tag is a label, not a path: a dot-leading name (`../evil`) used to
    // ride into the qcow2 metadata as a "snapshot name".
    if name.starts_with('.') {
        return Err(tr.format("act-snap-name-invalid"));
    }
    if name.chars().any(|character| {
        character < '\u{20}'
            || character == '\u{7f}'
            || matches!(character, '"' | '\'' | '`' | '\\' | '/')
    }) {
        return Err(tr.format("act-snap-name-invalid"));
    }
    Ok(name.to_owned())
}

/// Builds the `qemu-img snapshot` command for one operation.
///
/// `qemu-img snapshot` is a subcommand dispatcher: the tag is the value of the
/// operation flag (`-c`/`-a`/`-d`), not a positional argument. Passing the tag
/// positionally makes qemu-img answer "Expecting one image file name".
///
/// No `-f qcow2`: older system qemu-img builds (Ubuntu 22.04 ships 6.2)
/// reject `-f` in the snapshot subcommand altogether ("unrecognized
/// option '-f'"), while format probing — the default — identifies a
/// qcow2 image unambiguously (internal snapshots exist only on qcow2).
/// The bundled engine qemu-img accepts the flag, but probing keeps the
/// command identical across both.
pub(crate) fn snapshot_command(img: &Path, disk: &Path, op: SnapshotOp, tag: &str) -> Command {
    let mut command = Command::new(img);
    command.args(["snapshot", op.flag(), tag]).arg(disk);
    output::no_console_window(&mut command);
    command
}

/// Lists the internal snapshots of `disk` via `qemu-img info --output=json`.
///
/// # Errors
///
/// Returns the tool failure when `qemu-img` is missing or refuses to read the
/// image.
pub(crate) fn list_snapshots(
    img: &Path,
    disk: &Path,
    locale: crate::i18n::Locale,
) -> AppResult<SnapshotList> {
    let tr = crate::i18n::Translator::new(locale);
    // A compaction interrupted between its two renames leaves the original
    // only at `.compact.bak`; open the real image before qemu-img reads it.
    crate::disk::recover_interrupted_compact(disk);
    ensure_tools(img, disk, &tr)?;
    let info = crate::qimg::info(img, disk, &tr)?;
    let pending_resize = crate::disk::pending_resize_for_virtual(disk, info.virtual_bytes);
    Ok(SnapshotList {
        snapshots: info.snapshots,
        disk_actual_bytes: info.actual_bytes,
        disk_virtual_bytes: info.virtual_bytes,
        format: info.format,
        pending_resize,
        extended_l2: info.options.extended_l2,
    })
}

/// Bound for one `qemu-img snapshot` operation: creating or restoring a
/// restore point rewrites metadata on a large image, so minutes are normal
/// and ten only fires on a wedged tool.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(600);

/// Runs one snapshot operation and returns a one-line summary for the log.
///
/// # Errors
///
/// Returns the tool's stderr when `qemu-img` rejects the operation, for
/// example because the image is locked by a running VM, or when it does not
/// answer within [`SNAPSHOT_TIMEOUT`].
#[cfg(test)]
pub(crate) fn run_snapshot_op(
    img: &Path,
    disk: &Path,
    op: SnapshotOp,
    tag: &str,
    locale: crate::i18n::Locale,
) -> AppResult<String> {
    run_snapshot_op_inner(None, img, disk, op, tag, locale, SNAPSHOT_TIMEOUT)
}

/// [`run_snapshot_op`] against an explicitly known portable root, so the
/// clone-backing guard scans the real root even when the disk lives in a
/// custom storage folder.
///
/// # Errors
///
/// Same failures as [`run_snapshot_op`].
pub(crate) fn run_snapshot_op_in(
    root: &Path,
    img: &Path,
    disk: &Path,
    op: SnapshotOp,
    tag: &str,
    locale: crate::i18n::Locale,
) -> AppResult<String> {
    run_snapshot_op_inner(Some(root), img, disk, op, tag, locale, SNAPSHOT_TIMEOUT)
}

/// [`run_snapshot_op`] under an explicit deadline (a parameter so tests can
/// prove the deadline path without waiting the production budget).
#[cfg(test)]
fn run_snapshot_op_with_timeout(
    img: &Path,
    disk: &Path,
    op: SnapshotOp,
    tag: &str,
    locale: crate::i18n::Locale,
    timeout: Duration,
) -> AppResult<String> {
    run_snapshot_op_inner(None, img, disk, op, tag, locale, timeout)
}

fn run_snapshot_op_inner(
    root: Option<&Path>,
    img: &Path,
    disk: &Path,
    op: SnapshotOp,
    tag: &str,
    locale: crate::i18n::Locale,
    timeout: Duration,
) -> AppResult<String> {
    let tr = crate::i18n::Translator::new(locale);
    // Internal snapshots exist only on a qcow2 image; a raw host device
    // has no image to snapshot, restore or delete points from.
    if crate::disk::is_raw_device_path(disk) {
        return Err(AppError::Invalid(tr.format("disk-raw-unsupported")));
    }
    // Finish or roll back a compaction swap a previous run left half-done
    // before qemu-img opens the image.
    crate::disk::recover_interrupted_compact(disk);
    ensure_tools(img, disk, &tr)?;
    let tag = validate_snapshot_name(tag, &tr).map_err(AppError::Invalid)?;
    // Restoring rewrites the disk's contents: a backing parent of clone
    // overlays must not roll back underneath them. Create/delete only add
    // or drop internal restore points and stay allowed.
    if op == SnapshotOp::Restore
        && let Some(root) = root
            .map(Path::to_path_buf)
            .or_else(|| crate::disk::root_from_disk_path(disk))
    {
        crate::vm_clone::ensure_not_backing_parent(&root, disk, img).map_err(AppError::Invalid)?;
    }
    let mut command = snapshot_command(img, disk, op, &tag);
    let output =
        reims_platform::run_bounded_output_command(&mut command, timeout).map_err(|error| {
            AppError::Task(tr.format_args(
                "disk-img-run",
                Some(&crate::i18n::make_args([(
                    "error",
                    crate::i18n::owned_arg(error.to_string()),
                )])),
            ))
        })?;
    if output.status.success() {
        let key = match op {
            SnapshotOp::Create => "snap-op-create",
            SnapshotOp::Restore => "snap-op-restore",
            SnapshotOp::Delete => "snap-op-delete",
        };
        Ok(tr.format_args(
            key,
            Some(&crate::i18n::make_args([(
                "tag",
                crate::i18n::str_arg(&tag),
            )])),
        ))
    } else {
        Err(AppError::Task(tr.format_args(
            "snap-op-failed",
            Some(&crate::i18n::make_args([
                ("flag", crate::i18n::str_arg(op.flag())),
                ("detail", crate::i18n::owned_arg(output::detail(&output))),
            ])),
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
            // No "-f qcow2": older qemu-img (6.2) rejects it in the
            // snapshot subcommand; probing identifies qcow2 anyway.
            assert_eq!(
                arguments,
                ["snapshot", flag, "studio-1", &disk.to_string_lossy()]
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
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        assert_eq!(
            validate_snapshot_name("  keep-me  ", &tr).expect("valid"),
            "keep-me"
        );
        assert!(validate_snapshot_name("", &tr).is_err());
        assert!(validate_snapshot_name("   ", &tr).is_err());
        assert!(validate_snapshot_name(&"x".repeat(65), &tr).is_err());
        assert!(validate_snapshot_name("bad\"name", &tr).is_err());
        assert!(validate_snapshot_name("bad\\name", &tr).is_err());
        assert!(validate_snapshot_name("bad\nname", &tr).is_err());
        // Path-looking tags are refused, not written into the metadata.
        assert!(validate_snapshot_name("../evil", &tr).is_err());
        assert!(validate_snapshot_name("a/b", &tr).is_err());
        assert!(validate_snapshot_name(".hidden", &tr).is_err());
        assert!(validate_snapshot_name("..", &tr).is_err());
    }

    /// A compaction crash between its two renames leaves no `disk.qcow2`;
    /// listing snapshots must restore the backup before qemu-img reads it.
    #[test]
    fn listing_snapshots_recovers_an_interrupted_compact_first() {
        let dir = tempfile::tempdir().expect("temp dir");
        let disk = dir.path().join("vms").join("testvm").join("disk.qcow2");
        std::fs::create_dir_all(disk.parent().expect("vm dir")).expect("vm dir");
        let backup = crate::fsutil::sibling_path(&disk, "compact.bak");
        std::fs::write(&backup, b"original").expect("backup");
        std::fs::write(
            crate::fsutil::sibling_path(&disk, "compact.json"),
            br#"{"state":"prepared","created_unix":0}"#,
        )
        .expect("journal");
        let shim = reims_testkit::write_executable(
            dir.path(),
            "qemu-img",
            "@echo off\r\necho {\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":2048,\"snapshots\":[]}\r\nexit /b 0\r\n",
            "#!/bin/sh\nprintf '{\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":2048,\"snapshots\":[]}\\n'\n",
        );

        let list = super::list_snapshots(&shim, &disk, crate::i18n::Locale::ENGLISH)
            .expect("list through the shim");

        assert_eq!(list.format, "qcow2");
        assert_eq!(std::fs::read(&disk).expect("restored disk"), b"original");
        assert!(!backup.exists(), "the backup was consumed");
        assert!(
            !crate::fsutil::sibling_path(&disk, "compact.json").exists(),
            "journal cleared"
        );
    }

    /// A wedged `qemu-img snapshot` is killed at the deadline and surfaces
    /// as an error instead of blocking the worker forever.
    #[test]
    fn snapshot_op_times_out_on_a_hung_qemu_img() {
        use std::time::{Duration, Instant};

        let dir = std::env::temp_dir().join(format!("reims-snapshot-hang-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("stub dir");
        let shim = reims_testkit::write_executable(
            &dir,
            "qemu-img",
            "@echo off\r\n:loop\r\ngoto loop\r\n",
            "#!/bin/sh\nwhile :; do :; done\n",
        );
        let disk = dir.join("disk.qcow2");
        std::fs::write(&disk, b"qcow2").expect("disk");
        let started = Instant::now();
        let error = super::run_snapshot_op_with_timeout(
            &shim,
            &disk,
            SnapshotOp::Create,
            "studio-1",
            crate::i18n::Locale::ENGLISH,
            Duration::from_millis(200),
        )
        .expect_err("a hung qemu-img must hit the deadline");
        assert!(error.to_string().contains("timed out"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the deadline bounds the call, took {:?}",
            started.elapsed()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
