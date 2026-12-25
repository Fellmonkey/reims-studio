use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{AppError, AppResult};
use crate::output;
use crate::qimg::{Qcow2Info, ensure_tools};

use super::compact::{gib_tenths, root_from_disk_path};
use super::import::is_raw_device_path;

/// Largest size a disk may be resized to: 16 TiB.
const MAX_RESIZE_BYTES: u64 = 16 * 1024 * 1024 * 1024 * 1024;

/// One gibibyte in bytes.
const GIB: u64 = 1024 * 1024 * 1024;

/// Pending-resize marker state written before `qemu-img resize` runs.
pub(crate) const RESIZE_STATE_PREPARED: &str = "prepared";
/// Pending-resize marker state after the host size already grew; the guest
/// APFS volume still has to be expanded to fill it.
pub(crate) const RESIZE_STATE_HOST_DONE: &str = "host_done";

/// File name of the pending-resize marker kept beside the disk image.
const PENDING_RESIZE_FILE: &str = "disk-resize.json";

/// POSIX shell one-liner the user pastes into the guest Terminal to grow the
/// APFS container into the enlarged virtual disk. It finds the container of
/// `/`, its physical store and the whole-disk device behind the store, then
/// repairs the disk and expands the container to the full size (`0` means
/// "all available space"), finishing with the APFS listing and `df -h /` so
/// a manual run shows its own result. No `bash`-only syntax: the guest
/// default shell is zsh, which accepts every construct used here.
pub(crate) const GUEST_APFS_EXPAND_COMMAND: &str = "P=$(diskutil info / | awk '/APFS Container:/{print $NF}'); S=$(diskutil apfs list \"$P\" | awk '/APFS Physical Store Disk:/{print $NF}'); D=$(printf '%s' \"$S\" | sed 's/s[0-9]*$//'); echo \"P=$P S=$S D=$D\"; sudo diskutil repairDisk \"$D\" && sudo diskutil apfs resizeContainer \"$S\" 0; diskutil apfs list \"$P\"; df -h /";

/// The same guest expansion for the Recovery Terminal, which already runs
/// as root, so no `sudo` prefix is needed (or wanted) there.
pub(crate) const GUEST_APFS_EXPAND_COMMAND_RECOVERY: &str = "P=$(diskutil info / | awk '/APFS Container:/{print $NF}'); S=$(diskutil apfs list \"$P\" | awk '/APFS Physical Store Disk:/{print $NF}'); D=$(printf '%s' \"$S\" | sed 's/s[0-9]*$//'); echo \"P=$P S=$S D=$D\"; diskutil repairDisk \"$D\" && diskutil apfs resizeContainer \"$S\" 0; diskutil apfs list \"$P\"; df -h /";

/// Result of a successful resize.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResizeResult {
    /// The resized disk image.
    pub path: PathBuf,
    /// Guest-visible size before the resize.
    pub old_virtual_bytes: u64,
    /// Guest-visible size after the resize.
    pub new_virtual_bytes: u64,
    /// Command to expand the guest APFS volume into the new size.
    pub guest_expand_cmd: String,
}

/// The pending-resize journal kept beside the disk (`disk-resize.json`).
///
/// Written as `prepared` before `qemu-img resize` runs and flipped to
/// `host_done` once the host size grew; `host_done` means the guest APFS
/// volume still has to be expanded (Phase 1: by hand, from the command in
/// [`ResizeResult::guest_expand_cmd`]).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PendingResize {
    /// Guest-visible size before the resize.
    pub old_virtual_bytes: u64,
    /// Guest-visible size the resize targeted.
    pub new_virtual_bytes: u64,
    /// [`RESIZE_STATE_PREPARED`] or [`RESIZE_STATE_HOST_DONE`].
    pub state: String,
    /// When the marker was first written, as Unix seconds.
    pub created_unix: i64,
}

/// Parses a resize target into `(new_le_bytes, qemu_arg)`.
///
/// Accepts an absolute size (`256G`) or a delta (`+64G`); the unit is `M` or
/// `G`, case-insensitive. The result must be strictly larger than
/// `current_bytes` and at most 16 TiB; overflows are refused unsigned
/// rather than wrapping.
///
/// # Errors
///
/// Returns the localized refusal reason: malformed input, a target that
/// does not grow the disk, or a target past the cap.
pub(crate) fn parse_resize_target(
    current_bytes: u64,
    raw: &str,
    tr: &crate::i18n::Translator,
) -> Result<(u64, String), String> {
    let invalid = |value: &str| {
        tr.format_args(
            "disk-resize-invalid",
            Some(&crate::i18n::make_args([(
                "value",
                crate::i18n::owned_arg(value.to_owned()),
            )])),
        )
    };
    let text = raw.trim();
    let (delta, body) = match text.strip_prefix('+') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let Some(last) = body.chars().last() else {
        return Err(invalid(text));
    };
    let digits = &body[..body.len() - last.len_utf8()];
    let unit = match last {
        'M' | 'm' => 1024_u64 * 1024,
        'G' | 'g' => GIB,
        _ => return Err(invalid(text)),
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid(text));
    }
    let Ok(amount_number) = digits.parse::<u64>() else {
        return Err(invalid(text));
    };
    let Some(amount) = amount_number.checked_mul(unit) else {
        return Err(tr.format("disk-resize-too-large"));
    };
    let new_bytes = if delta {
        match current_bytes.checked_add(amount) {
            Some(total) => total,
            None => return Err(tr.format("disk-resize-too-large")),
        }
    } else {
        amount
    };
    if new_bytes > MAX_RESIZE_BYTES {
        return Err(tr.format("disk-resize-too-large"));
    }
    if new_bytes <= current_bytes {
        return Err(tr.format_args(
            "disk-resize-shrink",
            Some(&crate::i18n::make_args([
                ("new", crate::i18n::owned_arg(gib_tenths(new_bytes))),
                ("current", crate::i18n::owned_arg(gib_tenths(current_bytes))),
            ])),
        ));
    }
    let unit_name = if unit == GIB { "G" } else { "M" };
    let qemu_arg = if delta {
        format!("+{amount_number}{unit_name}")
    } else {
        format!("{amount_number}{unit_name}")
    };
    Ok((new_bytes, qemu_arg))
}

/// Builds the `qemu-img resize` arguments for `disk` and a parsed size arg.
pub(crate) fn build_resize_args(disk: &Path, arg: &str) -> Vec<String> {
    vec![
        String::from("resize"),
        disk.to_string_lossy().into_owned(),
        arg.to_owned(),
    ]
}

/// Refuses images that resizing would damage or cannot grow.
///
/// Unlike compaction, internal snapshots are fine: resizing only extends
/// the image, and a restore point keeps the size it was taken at.
///
/// # Errors
///
/// Returns the reason the image must not be resized: not qcow2, a linked
/// overlay, a zero reported size, or a target that does not grow it.
pub(crate) fn ensure_resizable(
    info: &Qcow2Info,
    target_bytes: u64,
    tr: &crate::i18n::Translator,
) -> Result<(), String> {
    if info.format != "qcow2" {
        let format = if info.format.is_empty() {
            tr.format("disk-unknown-format")
        } else {
            info.format.clone()
        };
        return Err(tr.format_args(
            "disk-resize-only-qcow2",
            Some(&crate::i18n::make_args([(
                "format",
                crate::i18n::owned_arg(format),
            )])),
        ));
    }
    if info.backing_file.is_some() {
        return Err(tr.format("disk-resize-overlay"));
    }
    if info.virtual_bytes == 0 {
        return Err(tr.format("disk-resize-zero"));
    }
    if target_bytes <= info.virtual_bytes {
        return Err(tr.format_args(
            "disk-resize-shrink",
            Some(&crate::i18n::make_args([
                ("new", crate::i18n::owned_arg(gib_tenths(target_bytes))),
                (
                    "current",
                    crate::i18n::owned_arg(gib_tenths(info.virtual_bytes)),
                ),
            ])),
        ));
    }
    Ok(())
}

fn pending_resize_path(disk: &Path) -> PathBuf {
    match disk
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => parent.join(PENDING_RESIZE_FILE),
        None => PathBuf::from(PENDING_RESIZE_FILE),
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

/// Writes the pending-resize marker beside `disk`, atomically replacing any
/// previous one.
///
/// # Errors
///
/// Returns the marker write failure.
pub(crate) fn write_pending_resize(disk: &Path, marker: &PendingResize) -> AppResult<()> {
    let path = pending_resize_path(disk);
    let raw = serde_json::to_vec_pretty(marker)
        .map_err(|error| AppError::io_at(path.clone(), std::io::Error::other(error)))?;
    crate::fsutil::write_atomic(&path, &raw).map_err(|error| AppError::io_at(path.clone(), error))
}

/// Reads the pending-resize marker beside `disk`: `None` when there is none
/// or it cannot be parsed (a corrupt journal must never block the disk UI).
pub(crate) fn read_pending_resize(disk: &Path) -> Option<PendingResize> {
    let raw = std::fs::read(pending_resize_path(disk)).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// Deletes the pending-resize marker beside `disk` (and its staging sibling).
pub(crate) fn clear_pending_resize(disk: &Path) {
    let path = pending_resize_path(disk);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(crate::fsutil::sibling_path(&path, "tmp"));
    if let Some(name) = path.file_name() {
        let tmp = path.with_file_name(format!(".{}.tmp", name.to_string_lossy()));
        let _ = std::fs::remove_file(tmp);
    }
}

/// The marker that still applies to a disk now reporting `virtual_bytes`.
///
/// A marker whose `old_virtual_bytes` is larger than the current size is
/// stale — the disk was rolled back past the resize (snapshot restore) —
/// and is cleared. A `prepared` marker whose target is already reached
/// means the process died between `qemu-img resize` and the `host_done`
/// update; it is promoted so the guest expansion stays visible.
pub(crate) fn pending_resize_for_virtual(disk: &Path, virtual_bytes: u64) -> Option<PendingResize> {
    let marker = read_pending_resize(disk)?;
    if virtual_bytes < marker.old_virtual_bytes {
        clear_pending_resize(disk);
        return None;
    }
    if marker.state == RESIZE_STATE_PREPARED
        && marker.new_virtual_bytes > marker.old_virtual_bytes
        && virtual_bytes >= marker.new_virtual_bytes
    {
        let mut promoted = marker.clone();
        promoted.state = RESIZE_STATE_HOST_DONE.to_owned();
        // Promotion is best-effort within this listing: if persisting the
        // host_done marker fails, report the on-disk prepared marker
        // honestly instead of claiming a promotion that did not stick;
        // the next listing retries the promotion (the disk still reports
        // the target size beside a prepared marker).
        if write_pending_resize(disk, &promoted).is_err() {
            return Some(marker);
        }
        return Some(promoted);
    }
    Some(marker)
}

/// Grows `disk` to the parsed `spec` (`256G` absolute or `+64G` delta) with
/// `qemu-img resize`, journalling the pending marker before and after.
///
/// The guest APFS volume is *not* touched (Phase 1): the returned command
/// expands it by hand. Internal snapshots are allowed.
///
/// # Errors
///
/// Returns the refusal reason for an unresizable image or size, or the
/// `qemu-img` failure. A verification mismatch after a successful resize
/// command is reported as an error and the marker stays `prepared` (the
/// host size may already have grown; the next listing promotes it).
#[cfg(test)]
pub(crate) fn resize_disk(
    img: &Path,
    disk: &Path,
    spec: &str,
    locale: crate::i18n::Locale,
) -> AppResult<ResizeResult> {
    resize_disk_with_root(None, img, disk, spec, locale)
}

/// [`resize_disk`] against an explicitly known portable root, so the
/// clone-backing guard scans the real root even when the disk lives in a
/// custom storage folder.
///
/// # Errors
///
/// See [`resize_disk`].
pub(crate) fn resize_disk_in(
    root: &Path,
    img: &Path,
    disk: &Path,
    spec: &str,
    locale: crate::i18n::Locale,
) -> AppResult<ResizeResult> {
    resize_disk_with_root(Some(root), img, disk, spec, locale)
}

fn resize_disk_with_root(
    root: Option<&Path>,
    img: &Path,
    disk: &Path,
    spec: &str,
    locale: crate::i18n::Locale,
) -> AppResult<ResizeResult> {
    let tr = crate::i18n::Translator::new(locale);
    // A raw host device is not a qcow2 image to grow.
    if is_raw_device_path(disk) {
        return Err(AppError::Invalid(tr.format("disk-raw-unsupported")));
    }
    ensure_tools(img, disk, &tr)?;
    let before = crate::qimg::info(img, disk, &tr)?;
    let (target_bytes, qemu_arg) =
        parse_resize_target(before.virtual_bytes, spec, &tr).map_err(AppError::Invalid)?;
    ensure_resizable(&before, target_bytes, &tr).map_err(AppError::Invalid)?;
    // A backing disk with clone overlays on it must not grow underneath
    // them: the clones would keep the old virtual size and diverge.
    if let Some(root) = root
        .map(Path::to_path_buf)
        .or_else(|| root_from_disk_path(disk))
    {
        crate::vm_clone::ensure_not_backing_parent(&root, disk, img).map_err(AppError::Invalid)?;
    }

    // A stale marker from a rolled-back disk must not survive into this run.
    if let Some(stale) = read_pending_resize(disk)
        && before.virtual_bytes < stale.old_virtual_bytes
    {
        clear_pending_resize(disk);
    }

    let marker = PendingResize {
        old_virtual_bytes: before.virtual_bytes,
        new_virtual_bytes: target_bytes,
        state: RESIZE_STATE_PREPARED.to_owned(),
        created_unix: unix_now(),
    };
    write_pending_resize(disk, &marker)?;

    let mut resize_command = Command::new(img);
    output::no_console_window(&mut resize_command);
    let output = resize_command
        .args(build_resize_args(disk, &qemu_arg))
        .output()
        .map_err(|error| tr.task_error("disk-resize-run", error.to_string()))?;
    if !output.status.success() {
        let combined_text = output::combined(&output);
        let detail = output::detail_text(&combined_text, &output.status);
        return Err(AppError::Task(tr.format_args(
            "disk-resize-failed",
            Some(&crate::i18n::make_args([(
                "detail",
                crate::i18n::owned_arg(detail),
            )])),
        )));
    }

    // Prefer the size qemu-img now reports; a mismatch is an error, while a
    // failed re-read falls back to the target the resize command accepted.
    let new_virtual_bytes = match crate::qimg::info(img, disk, &tr) {
        Ok(after) => {
            if after.virtual_bytes != target_bytes {
                return Err(AppError::Task(tr.format_args(
                    "disk-resize-verify",
                    Some(&crate::i18n::make_args([
                        ("expected", crate::i18n::owned_arg(gib_tenths(target_bytes))),
                        (
                            "actual",
                            crate::i18n::owned_arg(gib_tenths(after.virtual_bytes)),
                        ),
                    ])),
                )));
            }
            after.virtual_bytes
        }
        Err(_) => target_bytes,
    };

    let done = PendingResize {
        state: RESIZE_STATE_HOST_DONE.to_owned(),
        ..marker
    };
    write_pending_resize(disk, &done)?;

    Ok(ResizeResult {
        path: disk.to_path_buf(),
        old_virtual_bytes: before.virtual_bytes,
        new_virtual_bytes,
        guest_expand_cmd: GUEST_APFS_EXPAND_COMMAND.to_owned(),
    })
}
