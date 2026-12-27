use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicU64;

use crate::error::{AppError, AppResult};
use crate::output;
use crate::qimg::{Qcow2CreateOptions, Qcow2Info, ensure_tools};

use super::import::is_raw_device_path;

/// Safety headroom required on top of the compacted copy, in bytes.
pub(super) const SAFETY_MARGIN_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Journal state written before the original disk is moved aside. Recovery
/// trusts the filesystem over the state, so it is the only value today;
/// the field keeps the format open for a later step.
pub(crate) const COMPACT_STATE_PREPARED: &str = "prepared";

/// The pending-compaction journal kept beside the disk
/// (`disk.qcow2.compact.json`), mirroring `disk-resize.json`: written
/// before the original is renamed to the backup, removed once the new
/// image is installed. A crash between the two renames leaves the original
/// only at the backup path; [`recover_interrupted_compact`] restores it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PendingCompact {
    /// Swap step the writer reached ([`COMPACT_STATE_PREPARED`]).
    pub state: String,
    /// When the journal was written, as Unix seconds.
    pub created_unix: i64,
}

/// Path of the compaction journal beside `disk`.
fn pending_compact_path(disk: &Path) -> PathBuf {
    crate::fsutil::sibling_path(disk, "compact.json")
}

fn unix_now() -> i64 {
    i64::try_from(reims_core::units::unix_now()).unwrap_or(i64::MAX)
}

/// Writes the swap journal beside `disk`, atomically replacing any old one.
fn write_pending_compact(disk: &Path, marker: &PendingCompact) -> AppResult<()> {
    let path = pending_compact_path(disk);
    let raw = serde_json::to_vec_pretty(marker)
        .map_err(|error| AppError::io_at(path.clone(), std::io::Error::other(error)))?;
    crate::fsutil::write_atomic(&path, &raw).map_err(|error| AppError::io_at(path, error))
}

/// Recovers a compaction interrupted between its two renames.
///
/// The disk itself is the authority: when it exists the swap either never
/// started or already completed, so only the leftovers are removed; when
/// it is missing the original lives at the backup path and is moved back.
/// Idempotent, so a crash during recovery is simply retried next time.
///
/// Callers run this before the disk is opened for a start or a snapshot,
/// not only before the next compaction.
pub(crate) fn recover_interrupted_compact(disk: &Path) {
    let journal = pending_compact_path(disk);
    if !journal.exists() {
        return;
    }
    let backup = crate::fsutil::sibling_path(disk, "compact.bak");
    let staged = crate::fsutil::sibling_path(disk, "compact.tmp");
    if !disk.exists() && backup.exists() {
        let _ = std::fs::rename(&backup, disk);
    }
    if disk.exists() {
        let _ = std::fs::remove_file(&backup);
    }
    let _ = std::fs::remove_file(&staged);
    let _ = std::fs::remove_file(&journal);
}

/// Per-run compaction choices (not persisted in `vm.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct CompactOptions {
    /// Force extended L2 entries on the rewritten image.
    pub extended_l2: bool,
    /// Compress clusters with zstd (`qemu-img convert -c`).
    pub compress: bool,
}

/// Result of a successful compaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompactResult {
    /// Host bytes before compaction.
    pub before_bytes: u64,
    /// Host bytes after compaction.
    pub after_bytes: u64,
    /// Bytes returned to the host volume.
    pub reclaimed_bytes: u64,
    /// Whether the rewritten image carries extended L2 entries (the
    /// resolved creation options, so a source image that already had
    /// them reports true even when the caller did not ask for them).
    pub extended_l2_enabled: bool,
    /// Whether the rewrite compressed clusters with zstd.
    pub compressed: bool,
}

/// Builds `qemu-img convert -p -f qcow2 -O qcow2` arguments preserving the
/// explicit qcow2 creation options of the source image.
pub(crate) fn build_compact_args(
    src: &Path,
    dst: &Path,
    options: &Qcow2CreateOptions,
) -> Vec<String> {
    build_compact_convert_args(src, dst, options, false)
}

/// [`build_compact_args`] with the optional `-c` compression flag (the
/// caller passes options resolved by [`crate::qimg::resolve_compression`]).
pub(crate) fn build_compact_convert_args(
    src: &Path,
    dst: &Path,
    options: &Qcow2CreateOptions,
    compress: bool,
) -> Vec<String> {
    let mut arguments: Vec<String> = ["convert", "-p", "-f", "qcow2", "-O", "qcow2"]
        .iter()
        .map(|part| (*part).to_owned())
        .collect();
    if compress {
        arguments.push("-c".to_owned());
    }
    let option_string = options.option_string();
    if !option_string.is_empty() {
        arguments.push("-o".to_owned());
        arguments.push(option_string);
    }
    arguments.push(src.to_string_lossy().into_owned());
    arguments.push(dst.to_string_lossy().into_owned());
    arguments
}

/// Builds the `qemu-img create` arguments for a CoW overlay at `dst` whose
/// backing image is `backing`: `create -f qcow2 -b <backing> -F qcow2
/// [-o <options>] <dst>`.
///
/// Paths go in as native `OsString`s, never lossy-decoded, so a backing or
/// destination path with non-UTF-8 characters reaches the tool
/// byte-for-byte (the same rule as `build_import_args`).
pub(crate) fn build_overlay_args(
    backing: &Path,
    dst: &Path,
    options: &Qcow2CreateOptions,
) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = ["create", "-f", "qcow2", "-b"]
        .iter()
        .map(|part| OsString::from(*part))
        .collect();
    arguments.push(backing.as_os_str().to_os_string());
    arguments.push(OsString::from("-F"));
    arguments.push(OsString::from("qcow2"));
    let option_string = options.option_string();
    if !option_string.is_empty() {
        arguments.push(OsString::from("-o"));
        arguments.push(OsString::from(option_string));
    }
    arguments.push(dst.as_os_str().to_os_string());
    arguments
}

/// Refuses images that cannot be the backing image of a clone overlay.
///
/// # Errors
///
/// Returns the refusal reason: the image is not qcow2, or it reports a zero
/// virtual size (an overlay would inherit that empty size).
pub(crate) fn ensure_cloneable(info: &Qcow2Info) -> Result<(), String> {
    if info.format != "qcow2" {
        let format = if info.format.is_empty() {
            "unknown"
        } else {
            info.format.as_str()
        };
        return Err(format!(
            "only qcow2 disks can be cloned (this disk is {format})"
        ));
    }
    if info.virtual_bytes == 0 {
        return Err(String::from(
            "only qcow2 disks with a nonzero size can be cloned (this disk reports zero size)",
        ));
    }
    Ok(())
}

/// The portable root above a VM disk path (`<root>/vms/<name>/disk.qcow2`):
/// the disk's parent is the VM folder, its parent the `vms` folder, and its
/// parent the root. `None` when the path is too shallow to name a root.
pub(crate) fn root_from_disk_path(disk: &Path) -> Option<PathBuf> {
    disk.parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .filter(|root| !root.as_os_str().is_empty())
        .map(Path::to_path_buf)
}

/// Creates a verified CoW overlay at `dst` backed by `backing`.
///
/// A destination that already exists is refused before the tool runs:
/// `qemu-img create` silently overwrites an existing image (spike-probed on
/// the bundled build), which would destroy the file there. A failed create
/// removes the partial destination, and the new image is verified with
/// `qemu-img info` (qcow2, backing resolves to `backing`, virtual size equal
/// to the backing image's); a mismatch also removes it.
///
/// # Errors
///
/// Returns the refusal (existing destination, missing tool/backing,
/// uncloneable backing) or the `qemu-img` create/verify failure.
pub(crate) fn create_overlay(
    img: &Path,
    backing: &Path,
    dst: &Path,
    locale: crate::i18n::Locale,
) -> AppResult<Qcow2Info> {
    let tr = crate::i18n::Translator::new(locale);
    if dst.exists() {
        return Err(AppError::Invalid(format!(
            "overlay destination {} already exists; refusing to overwrite it",
            dst.display()
        )));
    }
    if !img.is_file() {
        return Err(AppError::Invalid(tr.format("img-no-binary")));
    }
    // The backing spelling is recorded exactly as passed (clones pass the
    // absolute sibling disk — see `vm_clone::backing_reference` for why a
    // relative `../` spelling cannot be opened through the verbatim paths
    // reims-ctl builds on Windows); a relative spelling resolves against
    // the overlay's own folder, exactly as qemu-img resolves it later.
    let backing_abs = if backing.is_absolute() {
        backing.to_path_buf()
    } else {
        match dst.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(backing),
            _ => backing.to_path_buf(),
        }
    };
    if !backing_abs.is_file() {
        return Err(AppError::Invalid(format!(
            "backing disk {} does not exist",
            backing_abs.display()
        )));
    }
    let base = crate::qimg::info(img, &backing_abs, &tr)?;
    ensure_cloneable(&base).map_err(AppError::Invalid)?;

    let mut command = Command::new(img);
    output::no_console_window(&mut command);
    let output = command
        .args(build_overlay_args(backing, dst, &base.options))
        .output()
        .map_err(|error| tr.task_error("disk-img-run", error.to_string()))?;
    if !output.status.success() {
        let _ = std::fs::remove_file(dst);
        let combined_text = output::combined(&output);
        let detail = output::detail_text(&combined_text, &output.status);
        return Err(AppError::Task(format!(
            "qemu-img create overlay failed: {detail}"
        )));
    }

    let verified = match crate::qimg::info(img, dst, &tr) {
        Ok(info) => info,
        Err(error) => {
            let _ = std::fs::remove_file(dst);
            return Err(error);
        }
    };
    let backing_matches = verified.backing_file.as_deref().is_some_and(|recorded| {
        let recorded_path = crate::vm_clone::resolve_backing(dst, recorded);
        crate::vm_clone::normalize_path_for_compare(&recorded_path)
            == crate::vm_clone::normalize_path_for_compare(&backing_abs)
    });
    if verified.format != "qcow2"
        || !backing_matches
        || verified.virtual_bytes != base.virtual_bytes
    {
        let _ = std::fs::remove_file(dst);
        return Err(AppError::Task(format!(
            "overlay verification failed for {} (format {}, virtual {} bytes, backing {:?}; \
             expected qcow2 backed by {} with virtual {} bytes)",
            dst.display(),
            verified.format,
            verified.virtual_bytes,
            verified.backing_file,
            backing_abs.display(),
            base.virtual_bytes,
        )));
    }
    Ok(verified)
}

pub(super) fn gib_tenths(bytes: u64) -> String {
    // Integer tenths of a GiB: avoids float formatting just for a message.
    let tenths = bytes.saturating_mul(10) / (1024 * 1024 * 1024);
    format!("{}.{} GiB", tenths / 10, tenths % 10)
}

/// Refuses images that compaction would damage or cannot rewrite safely.
///
/// # Errors
///
/// Returns the reason the image must not be compacted: not qcow2, a linked
/// overlay, internal snapshots present, or too little free volume space.
pub(crate) fn ensure_compactable(
    info: &Qcow2Info,
    free_bytes: Option<u64>,
    tr: &crate::i18n::Translator,
) -> Result<(), String> {
    let arg = |key: &str, name: &str, value: String| {
        tr.format_args(
            key,
            Some(&crate::i18n::make_args([(
                name,
                crate::i18n::owned_arg(value),
            )])),
        )
    };
    if info.format != "qcow2" {
        let format = if info.format.is_empty() {
            tr.format("disk-unknown-format")
        } else {
            info.format.clone()
        };
        return Err(arg("disk-only-qcow2", "format", format));
    }
    if info.backing_file.is_some() {
        return Err(tr.format("disk-overlay"));
    }
    if !info.snapshots.is_empty() {
        return Err(tr.format_count(
            "disk-snapshots-first",
            u64::try_from(info.snapshots.len()).unwrap_or(u64::MAX),
        ));
    }
    if let Some(free) = free_bytes {
        let need = info.actual_bytes.saturating_add(SAFETY_MARGIN_BYTES);
        if free < need {
            return Err(tr.format_args(
                "disk-space",
                Some(&crate::i18n::make_args([
                    ("need", crate::i18n::owned_arg(gib_tenths(need))),
                    ("free", crate::i18n::owned_arg(gib_tenths(free))),
                ])),
            ));
        }
    }
    Ok(())
}

/// Rewrites `disk` without its freed clusters, preserving the source
/// image's creation options exactly (no extended-L2 override; the clone
/// and Machines-page callers compact through this entry).
///
/// # Errors
///
/// See [`compact_disk_with_l2_in`].
#[cfg(test)]
pub(crate) fn compact_disk(
    img: &Path,
    disk: &Path,
    progress: &AtomicU64,
    locale: crate::i18n::Locale,
) -> AppResult<CompactResult> {
    compact_disk_with_l2_root(None, img, disk, progress, false, locale)
}

/// Compacts with every source image option preserved, against an
/// explicitly known portable root, so the clone-backing guard scans the
/// real root even when the disk lives in a custom storage folder.
///
/// # Errors
///
/// See [`compact_disk_with_l2_in`].
pub(crate) fn compact_disk_in(
    root: &Path,
    img: &Path,
    disk: &Path,
    progress: &AtomicU64,
    locale: crate::i18n::Locale,
) -> AppResult<CompactResult> {
    compact_disk_with_l2_root(Some(root), img, disk, progress, false, locale)
}

/// Rewrites `disk` without its freed clusters and steps the original aside
/// only after the new image passes `qemu-img check`.
///
/// With `enable_extended_l2` the rewritten image's creation options
/// resolve through [`crate::qimg::resolve_extended_l2`] over the source
/// options (a v2 source is upgraded to compat 1.1 so the choice is not
/// silently dropped); without it the source options pass through.
///
/// # Errors
///
/// Returns the refusal reason, or the `qemu-img` failure. A failed swap rolls
/// the backup rename back, so the original disk is never left missing.
///
/// [`compact_disk_with_l2_in`] passes the portable root explicitly so the
/// clone-backing guard scans the real root even for custom storage.
pub(crate) fn compact_disk_with_l2_in(
    root: &Path,
    img: &Path,
    disk: &Path,
    progress: &AtomicU64,
    enable_extended_l2: bool,
    locale: crate::i18n::Locale,
) -> AppResult<CompactResult> {
    compact_disk_with_options_in(
        root,
        img,
        disk,
        progress,
        CompactOptions {
            extended_l2: enable_extended_l2,
            compress: false,
        },
        locale,
    )
}

/// Compacts `disk` with explicit per-run choices (extended L2 and/or zstd
/// cluster compression). The host free-space preflight, `qemu-img check`,
/// journaled swap and rollback are the same as [`compact_disk_with_l2_in`].
///
/// # Errors
///
/// See [`compact_disk_with_l2_in`].
pub(crate) fn compact_disk_with_options_in(
    root: &Path,
    img: &Path,
    disk: &Path,
    progress: &AtomicU64,
    options: CompactOptions,
    locale: crate::i18n::Locale,
) -> AppResult<CompactResult> {
    compact_disk_with_options_root(Some(root), img, disk, progress, options, locale, None)
}

/// Test seam: [`compact_disk_with_options_in`] with the host free-space
/// measurement injected so the low-space refusal can be exercised with
/// compression requested.
#[cfg(test)]
pub(crate) fn compact_disk_with_options_and_free_in(
    root: &Path,
    img: &Path,
    disk: &Path,
    progress: &AtomicU64,
    options: CompactOptions,
    locale: crate::i18n::Locale,
    free_bytes: Option<u64>,
) -> AppResult<CompactResult> {
    compact_disk_with_options_root(
        Some(root),
        img,
        disk,
        progress,
        options,
        locale,
        Some(free_bytes),
    )
}

fn compact_disk_with_l2_root(
    root: Option<&Path>,
    img: &Path,
    disk: &Path,
    progress: &AtomicU64,
    enable_extended_l2: bool,
    locale: crate::i18n::Locale,
) -> AppResult<CompactResult> {
    compact_disk_with_options_root(
        root,
        img,
        disk,
        progress,
        CompactOptions {
            extended_l2: enable_extended_l2,
            compress: false,
        },
        locale,
        None,
    )
}

fn compact_disk_with_options_root(
    root: Option<&Path>,
    img: &Path,
    disk: &Path,
    progress: &AtomicU64,
    compact_options: CompactOptions,
    locale: crate::i18n::Locale,
    free_override: Option<Option<u64>>,
) -> AppResult<CompactResult> {
    let tr = crate::i18n::Translator::new(locale);
    // A raw host device has no image clusters to reclaim.
    if is_raw_device_path(disk) {
        return Err(AppError::Invalid(tr.format("disk-raw-unsupported")));
    }
    // Finish or roll back a swap a previous run left half-done before any
    // preflight reads (or deletes) the image it may have moved aside.
    recover_interrupted_compact(disk);
    ensure_tools(img, disk, &tr)?;
    let before = crate::qimg::info(img, disk, &tr)?;
    let free = free_override.unwrap_or_else(|| {
        reims_platform::free_bytes_at(
            disk.parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(disk),
        )
    });
    ensure_compactable(&before, free, &tr).map_err(AppError::Invalid)?;
    // Compaction rewrites the image in place; a disk that clone overlays
    // still back must stay byte-identical for them.
    if let Some(root) = root
        .map(Path::to_path_buf)
        .or_else(|| root_from_disk_path(disk))
    {
        crate::vm_clone::ensure_not_backing_parent(&root, disk, img).map_err(AppError::Invalid)?;
    }

    let tmp = crate::fsutil::sibling_path(disk, "compact.tmp");
    let bak = crate::fsutil::sibling_path(disk, "compact.bak");
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&bak);

    let image_options =
        crate::qimg::resolve_extended_l2(&before.options, compact_options.extended_l2);
    let image_options = crate::qimg::resolve_compression(&image_options, compact_options.compress);
    let convert_args = if compact_options.compress {
        build_compact_convert_args(disk, &tmp, &image_options, true)
    } else {
        build_compact_args(disk, &tmp, &image_options)
    };
    crate::qimg::convert_checked(
        img,
        &convert_args,
        &tmp,
        progress,
        None,
        &tr,
        "disk-convert-failed",
        "disk-check-failed",
        None,
    )?;

    // Journal the two-rename swap before touching the disk: a crash between
    // them leaves no `disk.qcow2` at all, and the journal is what tells the
    // next run (or a person) that the original sits at the backup path.
    write_pending_compact(
        disk,
        &PendingCompact {
            state: COMPACT_STATE_PREPARED.to_owned(),
            created_unix: unix_now(),
        },
    )?;
    if let Err(error) = std::fs::rename(disk, &bak) {
        let _ = std::fs::remove_file(pending_compact_path(disk));
        return Err(tr.task_error("disk-aside", error.to_string()));
    }
    if let Err(error) = std::fs::rename(&tmp, disk) {
        // Roll the original back so the VM is never left without its disk.
        // A failed rollback must not be swallowed: the original is then only
        // at the `.compact.bak` path, so surface both failures (and that
        // path) in the returned error. The journal stays in that case, so
        // the next run restores the backup.
        if let Err(rollback_error) = std::fs::rename(&bak, disk) {
            return Err(tr.task_error(
                "disk-install",
                format!(
                    "{error}; rollback of the original disk also failed: {rollback_error} \
                     (original disk backup kept at {})",
                    bak.display()
                ),
            ));
        }
        let _ = std::fs::remove_file(pending_compact_path(disk));
        return Err(tr.task_error("disk-install", error.to_string()));
    }
    // The swap is complete: the journal first, then the now-redundant
    // backup (leaving it behind would waste exactly the space compaction
    // just reclaimed, but a failed removal must not fail a successful
    // compaction).
    let _ = std::fs::remove_file(pending_compact_path(disk));
    let _ = std::fs::remove_file(&bak);

    let after_bytes =
        crate::qimg::info(img, disk, &tr).map_or(before.actual_bytes, |after| after.actual_bytes);
    Ok(CompactResult {
        before_bytes: before.actual_bytes,
        after_bytes,
        reclaimed_bytes: before.actual_bytes.saturating_sub(after_bytes),
        extended_l2_enabled: image_options.extended_l2.unwrap_or(false),
        compressed: compact_options.compress,
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        COMPACT_STATE_PREPARED, PendingCompact, pending_compact_path, recover_interrupted_compact,
        write_pending_compact,
    };

    fn journal(disk: &Path) {
        write_pending_compact(
            disk,
            &PendingCompact {
                state: COMPACT_STATE_PREPARED.to_owned(),
                created_unix: 0,
            },
        )
        .expect("write journal");
    }

    /// A crash between the two renames leaves the disk only at the backup
    /// path; opening the journal restores it instead of discarding it.
    #[test]
    fn recovery_restores_the_backup_when_the_primary_is_missing() {
        let directory = tempfile::tempdir().expect("temp dir");
        let disk = directory.path().join("disk.qcow2");
        let backup = crate::fsutil::sibling_path(&disk, "compact.bak");
        let staged = crate::fsutil::sibling_path(&disk, "compact.tmp");
        std::fs::write(&backup, b"original").expect("backup");
        std::fs::write(&staged, b"rewritten").expect("staged");
        journal(&disk);

        recover_interrupted_compact(&disk);

        assert_eq!(std::fs::read(&disk).expect("restored disk"), b"original");
        assert!(!backup.exists(), "the backup was consumed");
        assert!(!staged.exists(), "the uninstalled copy is dropped");
        assert!(!pending_compact_path(&disk).exists(), "journal cleared");
    }

    /// A crash after the new image landed leaves a complete disk plus the
    /// old backup; recovery keeps the disk and reclaims the backup.
    #[test]
    fn recovery_keeps_the_installed_disk_and_drops_the_backup() {
        let directory = tempfile::tempdir().expect("temp dir");
        let disk = directory.path().join("disk.qcow2");
        let backup = crate::fsutil::sibling_path(&disk, "compact.bak");
        std::fs::write(&disk, b"compacted").expect("disk");
        std::fs::write(&backup, b"original").expect("backup");
        journal(&disk);

        recover_interrupted_compact(&disk);

        assert_eq!(std::fs::read(&disk).expect("disk"), b"compacted");
        assert!(!backup.exists(), "the redundant backup is removed");
        assert!(!pending_compact_path(&disk).exists(), "journal cleared");
    }

    #[test]
    fn recovery_without_a_journal_touches_nothing() {
        let directory = tempfile::tempdir().expect("temp dir");
        let disk = directory.path().join("disk.qcow2");
        let backup = crate::fsutil::sibling_path(&disk, "compact.bak");
        std::fs::write(&backup, b"original").expect("backup");

        recover_interrupted_compact(&disk);

        assert!(backup.exists(), "no journal means no swap to recover");
    }
}
