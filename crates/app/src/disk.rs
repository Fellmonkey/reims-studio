//! QCOW2 disk compaction through the bundled `qemu-img`.
//!
//! Compaction rewrites the image without the clusters freed inside the guest,
//! which returns their host space. It refuses linked (CoW overlay) images and
//! images with internal snapshots — compaction would discard those restore
//! points — and checks that the volume can hold a second copy plus a 2 GiB
//! safety margin before writing anything. The rewrite goes to a temporary
//! image, is verified with `qemu-img check`, and is swapped in with a backup
//! rename so a failed swap rolls the original back into place.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::error::{AppError, AppResult};
use crate::output;
use crate::qimg::ensure_tools;

pub(crate) use crate::qimg::{Qcow2CreateOptions, Qcow2Info};

/// Safety headroom required on top of the compacted copy, in bytes.
const SAFETY_MARGIN_BYTES: u64 = 2 * 1024 * 1024 * 1024;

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

/// Result of a successful compaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompactResult {
    /// Host bytes before compaction.
    pub before_bytes: u64,
    /// Host bytes after compaction.
    pub after_bytes: u64,
    /// Bytes returned to the host volume.
    pub reclaimed_bytes: u64,
}

/// Builds `qemu-img convert -p -f qcow2 -O qcow2` arguments preserving the
/// explicit qcow2 creation options of the source image.
pub(crate) fn build_compact_args(
    src: &Path,
    dst: &Path,
    options: &Qcow2CreateOptions,
) -> Vec<String> {
    let mut arguments: Vec<String> = ["convert", "-p", "-f", "qcow2", "-O", "qcow2"]
        .iter()
        .map(|part| (*part).to_owned())
        .collect();
    let option_string = options.option_string();
    if !option_string.is_empty() {
        arguments.push("-o".to_owned());
        arguments.push(option_string);
    }
    arguments.push(src.to_string_lossy().into_owned());
    arguments.push(dst.to_string_lossy().into_owned());
    arguments
}

fn gib_tenths(bytes: u64) -> String {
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
        let _ = write_pending_resize(disk, &promoted);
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
pub(crate) fn resize_disk(
    img: &Path,
    disk: &Path,
    spec: &str,
    locale: crate::i18n::Locale,
) -> AppResult<ResizeResult> {
    let tr = crate::i18n::Translator::new(locale);
    ensure_tools(img, disk, &tr)?;
    let before = crate::qimg::info(img, disk, &tr)?;
    let (target_bytes, qemu_arg) =
        parse_resize_target(before.virtual_bytes, spec, &tr).map_err(AppError::Invalid)?;
    ensure_resizable(&before, target_bytes, &tr).map_err(AppError::Invalid)?;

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
        let detail = output::combined(&output);
        let detail = detail.trim();
        let detail = if detail.is_empty() {
            format!("exit status {}", output.status)
        } else {
            detail.to_owned()
        };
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

/// Builds `qemu-img convert -p -f <fmt> -O qcow2` arguments importing
/// `src` (whose detected format is `fmt`) into a fresh qcow2 at `dst`,
/// with the given creation options (the source's own for a qcow2 source,
/// [`Qcow2CreateOptions::import_defaults`] for vmdk/raw).
///
/// Paths go in as native `OsString`s, never lossy-decoded, so a source or
/// destination with non-UTF-8 characters reaches the tool byte-for-byte.
pub(crate) fn build_import_args(
    src: &Path,
    fmt: &str,
    dst: &Path,
    options: &Qcow2CreateOptions,
) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = ["convert", "-p", "-f"]
        .iter()
        .map(|part| OsString::from(*part))
        .collect();
    arguments.push(OsString::from(fmt));
    arguments.push(OsString::from("-O"));
    arguments.push(OsString::from("qcow2"));
    let option_string = options.option_string();
    if !option_string.is_empty() {
        arguments.push(OsString::from("-o"));
        arguments.push(OsString::from(option_string));
    }
    arguments.push(src.as_os_str().to_os_string());
    arguments.push(dst.as_os_str().to_os_string());
    arguments
}

/// Whether `path` names a whole host device rather than a disk image file:
/// a Windows physical-drive or volume device path (`\\.\PhysicalDrive0`,
/// `\\?\Volume{…}\`). Import refuses these outright — a raw device is never
/// passed through; only an image file is converted. Both separators count
/// (a picked path may spell either), and the match is case-insensitive.
pub(crate) fn is_raw_device_path(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('/', "\\");
    let lower = text.to_ascii_lowercase();
    lower.starts_with(r"\\.\physicaldrive")
        || lower.starts_with(r"\\?\volume{")
        || lower.starts_with(r"\\.\volume{")
}

/// Refuses sources that importing would damage, could not convert safely,
/// or that belong to this VM/another running VM.
///
/// # Errors
///
/// Returns the localized refusal: unsupported format, a linked overlay,
/// internal snapshots present, the source being this VM's own disk (or
/// inside its folder), the source belonging to a running donor VM, or too
/// little free volume space. An unknown free-space probe (`None`) never
/// refuses: the import proceeds, exactly as compaction does.
pub(crate) fn ensure_importable(
    info: &Qcow2Info,
    free_bytes: Option<u64>,
    source_is_destination: bool,
    donor_running: bool,
    tr: &crate::i18n::Translator,
) -> Result<(), String> {
    if !matches!(info.format.as_str(), "vmdk" | "raw" | "qcow2") {
        let format = if info.format.is_empty() {
            tr.format("disk-unknown-format")
        } else {
            info.format.clone()
        };
        return Err(tr.format_args(
            "disk-import-format",
            Some(&crate::i18n::make_args([(
                "format",
                crate::i18n::owned_arg(format),
            )])),
        ));
    }
    if info.backing_file.is_some() {
        return Err(tr.format("disk-import-backing"));
    }
    if !info.snapshots.is_empty() {
        return Err(tr.format("disk-import-snapshots"));
    }
    if source_is_destination {
        return Err(tr.format("disk-import-source-is-destination"));
    }
    if donor_running {
        return Err(tr.format("disk-import-donor-running"));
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

fn canonical_or_self(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Whether `src` is this VM's destination disk itself or any file inside
/// its folder (the folder holds `disk.qcow2`, firmware and the import
/// staging file, so no source may live there).
fn import_source_is_destination(src: &Path, dst_dir: &Path) -> bool {
    let dst_dir = canonical_or_self(dst_dir);
    let src = canonical_or_self(src);
    src == dst_dir.join("disk.qcow2") || src.starts_with(&dst_dir)
}

/// The name of the other VM whose folder (`<root>/vms/<other>/…`) holds
/// `src`, when it is not this VM's own folder.
fn import_donor_name(src: &Path, dst_dir: &Path) -> Option<String> {
    let vms_root = canonical_or_self(dst_dir).parent()?.to_path_buf();
    let src = canonical_or_self(src);
    let rest = src.strip_prefix(&vms_root).ok()?;
    let first = rest.components().next()?;
    let std::path::Component::Normal(name) = first else {
        return None;
    };
    let name = name.to_string_lossy().into_owned();
    let own = dst_dir.file_name()?.to_string_lossy().into_owned();
    (!name.is_empty() && name != own).then_some(name)
}

/// Whether the VM whose folder holds `src` is running right now: its
/// `qemu.pid` (the launcher's copy or reims-ctl's) names a live process.
fn import_donor_running(src: &Path, dst_dir: &Path) -> bool {
    import_donor_running_with(src, dst_dir, reims_platform::qemu_process_is_alive)
}

/// [`import_donor_running`] with the liveness probe injected, so the
/// pidfile reading is testable without a real QEMU process (the platform
/// probe also matches the process name, which no test process can be).
fn import_donor_running_with(src: &Path, dst_dir: &Path, alive: impl Fn(u32) -> bool) -> bool {
    let Some(other) = import_donor_name(src, dst_dir) else {
        return false;
    };
    let Some(vms_root) = dst_dir.parent() else {
        return false;
    };
    let mut candidates = vec![vms_root.join(&other).join("qemu.pid")];
    if let Some(root) = vms_root.parent() {
        candidates.push(
            root.join("reims-ctl")
                .join("vms")
                .join(&other)
                .join("qemu.pid"),
        );
    }
    candidates.iter().any(|pidfile| {
        std::fs::read_to_string(pidfile)
            .is_ok_and(|raw| raw.trim().parse::<u32>().is_ok_and(&alive))
    })
}

/// Converts the existing disk image at `src` (vmdk, raw or qcow2, detected
/// by `qemu-img info`, never by extension) into `dst_dir/disk.qcow2`.
///
/// The conversion writes `disk.qcow2.import.part` beside the destination
/// and only renames it into place after `qemu-img check` passes and the
/// imported image reports the source's virtual size, so a failed or
/// cancelled import never leaves a `disk.qcow2` behind. The source file is
/// never modified. `progress` receives convert permille; setting `cancel`
/// kills the convert child and removes the staging file.
///
/// # Errors
///
/// Returns the preflight refusal (raw device, unsupported format, overlay,
/// internal snapshots, source-is-destination, running donor, low space),
/// or the `qemu-img` conversion/check/verify failure.
pub(crate) fn import_disk(
    img: &Path,
    src: &Path,
    dst_dir: &Path,
    progress: &AtomicU64,
    cancel: &AtomicBool,
    locale: crate::i18n::Locale,
) -> AppResult<PathBuf> {
    let tr = crate::i18n::Translator::new(locale);
    // A device path names no file to convert (and is not one either):
    // refuse it before any existence probe could misreport it as missing.
    if is_raw_device_path(src) {
        return Err(AppError::Invalid(tr.format("disk-import-raw-device")));
    }
    if !img.is_file() {
        return Err(AppError::Invalid(tr.format("img-no-binary")));
    }
    if !src.is_file() {
        return Err(AppError::Invalid(tr.format_args(
            "disk-import-missing",
            Some(&crate::i18n::make_args([(
                "path",
                crate::i18n::owned_arg(src.display().to_string()),
            )])),
        )));
    }
    let before = crate::qimg::info(img, src, &tr)?;
    let free = reims_platform::free_bytes_at(dst_dir);
    ensure_importable(
        &before,
        free,
        import_source_is_destination(src, dst_dir),
        import_donor_running(src, dst_dir),
        &tr,
    )
    .map_err(AppError::Invalid)?;

    let dst = dst_dir.join("disk.qcow2");
    if dst.exists() {
        return Err(AppError::Invalid(
            tr.format("disk-import-destination-exists"),
        ));
    }
    let part = dst_dir.join("disk.qcow2.import.part");
    let _ = std::fs::remove_file(&part);
    let options = if before.format == "qcow2" {
        before.options.clone()
    } else {
        Qcow2CreateOptions::import_defaults()
    };

    let mut convert = Command::new(img);
    output::no_console_window(&mut convert);
    convert
        .args(build_import_args(src, &before.format, &part, &options))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = convert
        .spawn()
        .map_err(|error| tr.task_error("disk-convert-run", error.to_string()))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::Task(tr.format("disk-convert-no-pipe")))?;
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = std::fs::remove_file(&part);
            return Err(AppError::Task(tr.format("disk-import-cancelled")));
        }
        match stdout.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if let Some(permille) =
                    crate::qimg::progress_permille(&String::from_utf8_lossy(&buffer))
                {
                    progress.store(permille, Ordering::Relaxed);
                }
            }
            Err(error) => {
                let _ = child.kill();
                let _ = std::fs::remove_file(&part);
                return Err(tr.task_error("disk-convert-output", error.to_string()));
            }
        }
    }
    let mut stderr_text = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut stderr_text);
    }
    let status = child
        .wait()
        .map_err(|error| tr.task_error("disk-convert-wait", error.to_string()))?;
    if !status.success() {
        let _ = std::fs::remove_file(&part);
        let detail = stderr_text.trim();
        let detail = if detail.is_empty() {
            format!("exit status {status}")
        } else {
            detail.to_owned()
        };
        return Err(AppError::Task(tr.format_args(
            "disk-import-convert-failed",
            Some(&crate::i18n::make_args([(
                "detail",
                crate::i18n::owned_arg(detail),
            )])),
        )));
    }
    if cancel.load(Ordering::Relaxed) {
        let _ = std::fs::remove_file(&part);
        return Err(AppError::Task(tr.format("disk-import-cancelled")));
    }
    progress.store(1000, Ordering::Relaxed);

    let mut check = Command::new(img);
    output::no_console_window(&mut check);
    let checked = check
        .args(["check", "-q"])
        .arg(&part)
        .output()
        .map_err(|error| tr.task_error("disk-check-run", error.to_string()))?;
    if !checked.status.success() {
        let _ = std::fs::remove_file(&part);
        return Err(AppError::Task(tr.format_args(
            "disk-import-check-failed",
            Some(&crate::i18n::make_args([(
                "detail",
                crate::i18n::owned_arg(output::combined(&checked).trim().to_owned()),
            )])),
        )));
    }

    let after = crate::qimg::info(img, &part, &tr)?;
    if after.virtual_bytes != before.virtual_bytes {
        let _ = std::fs::remove_file(&part);
        return Err(AppError::Task(tr.format_args(
            "disk-import-verify",
            Some(&crate::i18n::make_args([
                (
                    "expected",
                    crate::i18n::owned_arg(gib_tenths(before.virtual_bytes)),
                ),
                (
                    "actual",
                    crate::i18n::owned_arg(gib_tenths(after.virtual_bytes)),
                ),
            ])),
        )));
    }

    std::fs::rename(&part, &dst)
        .map_err(|error| tr.task_error("disk-import-install", error.to_string()))?;
    Ok(dst)
}

/// Rewrites `disk` without its freed clusters and steps the original aside
/// only after the new image passes `qemu-img check`.
///
/// # Errors
///
/// Returns the refusal reason, or the `qemu-img` failure. A failed swap rolls
/// the backup rename back, so the original disk is never left missing.
pub(crate) fn compact_disk(
    img: &Path,
    disk: &Path,
    progress: &AtomicU64,
    locale: crate::i18n::Locale,
) -> AppResult<CompactResult> {
    let tr = crate::i18n::Translator::new(locale);
    ensure_tools(img, disk, &tr)?;
    let before = crate::qimg::info(img, disk, &tr)?;
    let free = reims_platform::free_bytes_at(
        disk.parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(disk),
    );
    ensure_compactable(&before, free, &tr).map_err(AppError::Invalid)?;

    let tmp = crate::fsutil::sibling_path(disk, "compact.tmp");
    let bak = crate::fsutil::sibling_path(disk, "compact.bak");
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&bak);

    let mut convert = Command::new(img);
    output::no_console_window(&mut convert);
    convert
        .args(build_compact_args(disk, &tmp, &before.options))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = convert
        .spawn()
        .map_err(|error| tr.task_error("disk-convert-run", error.to_string()))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::Task(tr.format("disk-convert-no-pipe")))?;
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        match stdout.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if let Some(permille) =
                    crate::qimg::progress_permille(&String::from_utf8_lossy(&buffer))
                {
                    progress.store(permille, Ordering::Relaxed);
                }
            }
            Err(error) => {
                let _ = child.kill();
                let _ = std::fs::remove_file(&tmp);
                return Err(tr.task_error("disk-convert-output", error.to_string()));
            }
        }
    }
    let mut stderr_text = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut stderr_text);
    }
    let status = child
        .wait()
        .map_err(|error| tr.task_error("disk-convert-wait", error.to_string()))?;
    if !status.success() {
        let _ = std::fs::remove_file(&tmp);
        let detail = stderr_text.trim();
        let detail = if detail.is_empty() {
            format!("exit status {status}")
        } else {
            detail.to_owned()
        };
        return Err(AppError::Task(tr.format_args(
            "disk-convert-failed",
            Some(&crate::i18n::make_args([(
                "detail",
                crate::i18n::owned_arg(detail),
            )])),
        )));
    }
    progress.store(1000, Ordering::Relaxed);

    let mut check = Command::new(img);
    output::no_console_window(&mut check);
    let checked = check
        .args(["check", "-q"])
        .arg(&tmp)
        .output()
        .map_err(|error| tr.task_error("disk-check-run", error.to_string()))?;
    if !checked.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(AppError::Task(tr.format_args(
            "disk-check-failed",
            Some(&crate::i18n::make_args([(
                "detail",
                crate::i18n::owned_arg(output::combined(&checked).trim().to_owned()),
            )])),
        )));
    }

    std::fs::rename(disk, &bak).map_err(|error| tr.task_error("disk-aside", error.to_string()))?;
    if let Err(error) = std::fs::rename(&tmp, disk) {
        // Roll the original back so the VM is never left without its disk.
        // A failed rollback must not be swallowed: the original is then only
        // at the `.compact.bak` path, so surface both failures (and that
        // path) in the returned error instead of silently discarding it.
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
        return Err(tr.task_error("disk-install", error.to_string()));
    }
    // The backup is redundant once the new image is in place; leaving it
    // behind would waste exactly the space compaction just reclaimed, but a
    // failed removal must not fail a successful compaction.
    let _ = std::fs::remove_file(&bak);

    let after_bytes =
        crate::qimg::info(img, disk, &tr).map_or(before.actual_bytes, |after| after.actual_bytes);
    Ok(CompactResult {
        before_bytes: before.actual_bytes,
        after_bytes,
        reclaimed_bytes: before.actual_bytes.saturating_sub(after_bytes),
    })
}

#[cfg(test)]
mod tests {
    use crate::disk::build_compact_args;
    use crate::disk::ensure_compactable;
    use crate::qimg::Qcow2CreateOptions;
    use crate::qimg::Qcow2Info;
    use crate::qimg::SnapshotInfo;
    use crate::qimg::progress_permille;
    use std::path::Path;

    fn info(format: &str, backing: Option<&str>, snapshots: usize) -> Qcow2Info {
        Qcow2Info {
            format: format.to_owned(),
            actual_bytes: 10 * 1024 * 1024 * 1024,
            virtual_bytes: 128 * 1024 * 1024 * 1024,
            backing_file: backing.map(str::to_owned),
            snapshots: (0..snapshots)
                .map(|index| SnapshotInfo {
                    id: index.to_string(),
                    name: format!("studio-{index}"),
                    created_at_unix: 0,
                    created_label: String::new(),
                    vm_state_bytes: 0,
                    icount: 0,
                })
                .collect(),
            options: Qcow2CreateOptions {
                compat: String::from("1.1"),
                cluster_size: 65_536,
                lazy_refcounts: Some(false),
                extended_l2: Some(false),
                refcount_bits: 16,
                compression_type: String::from("zlib"),
            },
        }
    }

    #[test]
    fn compact_progress_parses_qemu_img_percent() {
        assert_eq!(progress_permille("(1/2048) 0.05%"), Some(0));
        assert_eq!(progress_permille("(1024/2048) 50.00%"), Some(500));
        assert_eq!(progress_permille("(2048/2048) 100.00%"), Some(1000));
        assert_eq!(progress_permille("no progress yet"), None);
        assert_eq!(progress_permille("10.00%\r(2048/2048) 99.90%"), Some(999));
    }

    #[test]
    fn compact_args_preserve_the_source_options() {
        let arguments = build_compact_args(
            Path::new("disk.qcow2"),
            Path::new("disk.qcow2.compact.tmp"),
            &info("qcow2", None, 0).options,
        );
        assert_eq!(
            arguments,
            [
                "convert",
                "-p",
                "-f",
                "qcow2",
                "-O",
                "qcow2",
                "-o",
                "compat=1.1,cluster_size=65536,lazy_refcounts=off,extended_l2=off,refcount_bits=16,compression_type=zlib",
                "disk.qcow2",
                "disk.qcow2.compact.tmp",
            ]
        );
    }

    #[test]
    fn v2_images_skip_v3_only_options() {
        let mut options = Qcow2CreateOptions {
            compat: String::from("0.10"),
            cluster_size: 512,
            lazy_refcounts: Some(true),
            extended_l2: Some(true),
            refcount_bits: 16,
            compression_type: String::from("zlib"),
        };
        assert_eq!(options.option_string(), "compat=0.10,cluster_size=512");
        options.compat = String::from("1.1");
        assert!(options.option_string().contains("extended_l2=on"));
    }

    #[test]
    fn compaction_refuses_overlays_snapshots_and_low_space() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        assert!(ensure_compactable(&info("raw", None, 0), None, &tr).is_err());
        assert!(ensure_compactable(&info("qcow2", Some("base"), 0), None, &tr).is_err());
        assert!(ensure_compactable(&info("qcow2", None, 2), None, &tr).is_err());
        assert!(ensure_compactable(&info("qcow2", None, 0), Some(1024), &tr).is_err());
        assert!(ensure_compactable(&info("qcow2", None, 0), None, &tr).is_ok());
        assert!(
            ensure_compactable(&info("qcow2", None, 0), Some(64 * 1024 * 1024 * 1024), &tr).is_ok()
        );
    }

    #[test]
    fn import_args_convert_with_source_format_and_options() {
        use std::ffi::OsString;
        let rendered = |args: Vec<OsString>| {
            args.iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        // A qcow2 source keeps its format-specific creation options.
        let qcow2 = crate::disk::build_import_args(
            Path::new("old.qcow2"),
            "qcow2",
            Path::new("disk.qcow2.import.part"),
            &info("qcow2", None, 0).options,
        );
        assert_eq!(
            rendered(qcow2),
            [
                "convert",
                "-p",
                "-f",
                "qcow2",
                "-O",
                "qcow2",
                "-o",
                "compat=1.1,cluster_size=65536,lazy_refcounts=off,extended_l2=off,refcount_bits=16,compression_type=zlib",
                "old.qcow2",
                "disk.qcow2.import.part",
            ]
        );
        // A vmdk/raw source converts with the fresh-disk defaults.
        for format in ["vmdk", "raw"] {
            let args = crate::disk::build_import_args(
                Path::new("old.img"),
                format,
                Path::new("disk.qcow2.import.part"),
                &crate::qimg::Qcow2CreateOptions::import_defaults(),
            );
            assert_eq!(
                rendered(args),
                [
                    "convert",
                    "-p",
                    "-f",
                    format,
                    "-O",
                    "qcow2",
                    "-o",
                    "compat=1.1,cluster_size=65536,lazy_refcounts=off,extended_l2=off,refcount_bits=16",
                    "old.img",
                    "disk.qcow2.import.part",
                ],
                "format={format}"
            );
        }
    }

    #[test]
    fn raw_device_paths_are_physical_drives_and_volumes_only() {
        use crate::disk::is_raw_device_path;
        assert!(is_raw_device_path(Path::new(r"\\.\PhysicalDrive0")));
        assert!(is_raw_device_path(Path::new(r"\\.\physicaldrive3")));
        assert!(is_raw_device_path(Path::new(
            r"\\?\Volume{12345678-1234-1234-1234-1234567890ab}\"
        )));
        assert!(is_raw_device_path(Path::new("//./PhysicalDrive1")));
        // Ordinary image files are never devices.
        assert!(!is_raw_device_path(Path::new(
            r"C:\Users\me\disks\old.vmdk"
        )));
        assert!(!is_raw_device_path(Path::new("disk.qcow2")));
        assert!(!is_raw_device_path(Path::new(
            r"C:\PhysicalDrive0-backup\disk.raw"
        )));
    }

    #[test]
    fn import_preflight_refuses_each_unsafe_source_once() {
        use crate::disk::ensure_importable;
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        // Every supported format passes with space to spare...
        for format in ["vmdk", "raw", "qcow2"] {
            assert!(
                ensure_importable(&info(format, None, 0), None, false, false, &tr).is_ok(),
                "{format}"
            );
            assert!(
                ensure_importable(
                    &info(format, None, 0),
                    Some(64 * 1024 * 1024 * 1024),
                    false,
                    false,
                    &tr
                )
                .is_ok(),
                "{format} with measured space"
            );
        }
        // ...anything else (detection is by qemu-img format, not extension).
        for format in ["vhd", "vhdx", "dmg", ""] {
            assert!(
                ensure_importable(&info(format, None, 0), None, false, false, &tr).is_err(),
                "format {format:?}"
            );
        }
        // Linked overlays and internal snapshots would lose their base or
        // their restore points; the safety rules refuse both.
        assert!(
            ensure_importable(
                &info("qcow2", Some("base.qcow2"), 0),
                None,
                false,
                false,
                &tr
            )
            .is_err()
        );
        assert!(ensure_importable(&info("qcow2", None, 1), None, false, false, &tr).is_err());
        // The destination's own disk and a running donor VM are refused.
        assert!(ensure_importable(&info("qcow2", None, 0), None, true, false, &tr).is_err());
        assert!(ensure_importable(&info("qcow2", None, 0), None, false, true, &tr).is_err());
        // Measured free space must hold the copy plus the 2 GiB margin; an
        // unmeasured volume (`None`) proceeds, as in compaction.
        assert!(ensure_importable(&info("vmdk", None, 0), Some(1024), false, false, &tr).is_err());
        assert!(ensure_importable(&info("vmdk", None, 0), None, false, false, &tr).is_ok());
    }

    #[test]
    fn donor_detection_reads_the_other_vms_live_pidfile() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let donor = root.join("vms").join("donorvm");
        let mine = root.join("vms").join("mine");
        std::fs::create_dir_all(&donor).expect("donor dir");
        std::fs::create_dir_all(&mine).expect("my dir");
        let src = donor.join("disk.qcow2");
        std::fs::write(&src, b"qcow2").expect("src");

        // No pidfile yet: the donor is not running.
        let alive = |pid: u32| pid == std::process::id();
        assert!(!crate::disk::import_donor_running_with(&src, &mine, alive));
        // A pidfile naming this (live) test process: the donor runs.
        std::fs::write(donor.join("qemu.pid"), std::process::id().to_string()).expect("pidfile");
        assert!(crate::disk::import_donor_running_with(&src, &mine, alive));
        // A pidfile naming a pid the probe calls dead: not running.
        std::fs::write(donor.join("qemu.pid"), "4294967295").expect("pidfile");
        assert!(!crate::disk::import_donor_running_with(&src, &mine, alive));
        // A source inside this VM's own folder is never a donor.
        let own = mine.join("disk.qcow2");
        std::fs::write(&own, b"qcow2").expect("own");
        std::fs::write(mine.join("qemu.pid"), std::process::id().to_string()).expect("own pid");
        assert!(crate::disk::import_source_is_destination(&own, &mine));
        assert!(!crate::disk::import_donor_running_with(&own, &mine, alive));
    }

    fn tr() -> crate::i18n::Translator {
        crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH)
    }

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn resize_target_parses_absolute_and_delta_sizes() {
        let tr = tr();
        assert_eq!(
            crate::disk::parse_resize_target(128 * GIB, "256G", &tr),
            Ok((256 * GIB, String::from("256G")))
        );
        assert_eq!(
            crate::disk::parse_resize_target(128 * GIB, "+64g", &tr),
            Ok((192 * GIB, String::from("+64G")))
        );
        // An MiB delta grows the disk by MiB, not whole GiB.
        assert_eq!(
            crate::disk::parse_resize_target(128 * GIB, "+512M", &tr),
            Ok((128 * GIB + 512 * 1024 * 1024, String::from("+512M")))
        );
        // The 16 TiB cap itself is allowed.
        assert_eq!(
            crate::disk::parse_resize_target(128 * GIB, "16384G", &tr),
            Ok((16 * 1024 * GIB, String::from("16384G")))
        );
    }

    #[test]
    fn resize_target_refuses_shrink_equal_garbage_and_overflow() {
        let tr = tr();
        for raw in [
            "128G",                     // equal
            "64G",                      // smaller
            "+0G",                      // zero delta
            "0G",                       // zero absolute
            "abc",                      // no unit, no digits
            "",                         // empty
            "G",                        // unit only
            "+",                        // sign only
            "+G",                       // delta without digits
            "256",                      // missing unit
            "12.5G",                    // fractional
            "-256G",                    // negative absolute
            "256T",                     // unsupported unit
            "256€",                     // non-ASCII tail must not panic the parser
            "16385G",                   // one GiB past the cap
            "99999999999999999999999G", // digit overflow
            "18446744073709551615G",    // checked_mul overflow
        ] {
            assert!(
                crate::disk::parse_resize_target(128 * GIB, raw, &tr).is_err(),
                "{raw:?} must be refused"
            );
        }
        // A delta that overflows u64, and one landing past the cap.
        assert!(
            crate::disk::parse_resize_target(u64::MAX - GIB, "+64G", &tr).is_err(),
            "delta overflow must be refused"
        );
        assert!(
            crate::disk::parse_resize_target(16 * 1024 * GIB - GIB, "+64G", &tr).is_err(),
            "delta past the cap must be refused"
        );
        // Zero current is parseable here; ensure_resizable owns that refusal.
        assert!(
            crate::disk::parse_resize_target(0, "256G", &tr).is_ok(),
            "zero current parses; the zero-size guard lives in ensure_resizable"
        );
    }

    #[test]
    fn resize_args_are_resize_disk_arg() {
        assert_eq!(
            crate::disk::build_resize_args(Path::new("disk.qcow2"), "256G"),
            ["resize", "disk.qcow2", "256G"]
        );
        assert_eq!(
            crate::disk::build_resize_args(Path::new("disk.qcow2"), "+64G"),
            ["resize", "disk.qcow2", "+64G"]
        );
    }

    #[test]
    fn resizable_allows_snapshots_but_refuses_raw_overlay_and_zero() {
        let tr = tr();
        // Internal snapshots are allowed for resize (unlike compaction).
        assert!(crate::disk::ensure_resizable(&info("qcow2", None, 2), 256 * GIB, &tr).is_ok());
        assert!(crate::disk::ensure_resizable(&info("raw", None, 0), 256 * GIB, &tr).is_err());
        assert!(
            crate::disk::ensure_resizable(&info("qcow2", Some("base.qcow2"), 0), 256 * GIB, &tr)
                .is_err()
        );
        let mut zero = info("qcow2", None, 0);
        zero.virtual_bytes = 0;
        assert!(crate::disk::ensure_resizable(&zero, 256 * GIB, &tr).is_err());
        // A non-growing target is refused even when parse was bypassed.
        assert!(crate::disk::ensure_resizable(&info("qcow2", None, 0), 128 * GIB, &tr).is_err());
        assert!(crate::disk::ensure_resizable(&info("qcow2", None, 0), 64 * GIB, &tr).is_err());
    }

    #[test]
    fn guest_expand_commands_are_posix_and_expand_the_container() {
        for command in [
            crate::disk::GUEST_APFS_EXPAND_COMMAND,
            crate::disk::GUEST_APFS_EXPAND_COMMAND_RECOVERY,
        ] {
            assert!(!command.contains("[["), "bashism in: {command}");
            assert!(
                command.contains("diskutil info /"),
                "missing container lookup: {command}"
            );
            assert!(
                command.contains("resizeContainer \"$S\" 0"),
                "missing full-size container resize: {command}"
            );
            assert!(
                command.contains("df -h /"),
                "missing self-check output: {command}"
            );
        }
        assert!(crate::disk::GUEST_APFS_EXPAND_COMMAND.contains("sudo diskutil repairDisk"));
        assert!(
            !crate::disk::GUEST_APFS_EXPAND_COMMAND_RECOVERY.contains("sudo"),
            "Recovery runs as root; sudo must not be in the recovery variant"
        );
    }

    fn marker(old: u64, new: u64, state: &str) -> crate::disk::PendingResize {
        crate::disk::PendingResize {
            old_virtual_bytes: old,
            new_virtual_bytes: new,
            state: state.to_owned(),
            created_unix: 1_700_000_000,
        }
    }

    #[test]
    fn pending_resize_marker_round_trips_and_clears() {
        let directory = tempfile::tempdir().expect("temp dir");
        let disk = directory.path().join("disk.qcow2");
        std::fs::write(&disk, b"qcow2").expect("disk");
        assert_eq!(crate::disk::read_pending_resize(&disk), None);

        let prepared = marker(128 * GIB, 256 * GIB, crate::disk::RESIZE_STATE_PREPARED);
        crate::disk::write_pending_resize(&disk, &prepared).expect("write prepared");
        let path = directory.path().join("disk-resize.json");
        let raw = std::fs::read_to_string(&path).expect("marker file");
        let parsed: crate::disk::PendingResize = serde_json::from_str(&raw).expect("marker json");
        assert_eq!(parsed, prepared);
        assert_eq!(crate::disk::read_pending_resize(&disk), Some(prepared));

        let done = marker(128 * GIB, 256 * GIB, crate::disk::RESIZE_STATE_HOST_DONE);
        crate::disk::write_pending_resize(&disk, &done).expect("write host_done");
        assert_eq!(crate::disk::read_pending_resize(&disk), Some(done));

        crate::disk::clear_pending_resize(&disk);
        assert_eq!(crate::disk::read_pending_resize(&disk), None);
        assert!(!path.exists());
    }

    #[test]
    fn pending_resize_goes_stale_below_the_old_size_and_promotes_at_target() {
        let directory = tempfile::tempdir().expect("temp dir");
        let disk = directory.path().join("disk.qcow2");
        std::fs::write(&disk, b"qcow2").expect("disk");

        // Rolled back below the pre-resize size: the marker clears itself.
        crate::disk::write_pending_resize(
            &disk,
            &marker(128 * GIB, 256 * GIB, crate::disk::RESIZE_STATE_HOST_DONE),
        )
        .expect("write");
        assert_eq!(
            crate::disk::pending_resize_for_virtual(&disk, 64 * GIB),
            None,
            "virtual < old is a stale marker"
        );
        assert_eq!(crate::disk::read_pending_resize(&disk), None);

        // Exactly at the old size (restore to the pre-resize snapshot) or at
        // the new size (host resize done): the marker still applies.
        crate::disk::write_pending_resize(
            &disk,
            &marker(128 * GIB, 256 * GIB, crate::disk::RESIZE_STATE_HOST_DONE),
        )
        .expect("write");
        assert!(
            crate::disk::pending_resize_for_virtual(&disk, 128 * GIB).is_some(),
            "virtual == old is not stale"
        );
        assert!(crate::disk::pending_resize_for_virtual(&disk, 256 * GIB).is_some());

        // A prepared marker at the target size means the process died after
        // qemu-img resize but before the host_done update: promote it.
        crate::disk::write_pending_resize(
            &disk,
            &marker(128 * GIB, 256 * GIB, crate::disk::RESIZE_STATE_PREPARED),
        )
        .expect("write");
        let promoted =
            crate::disk::pending_resize_for_virtual(&disk, 256 * GIB).expect("promoted marker");
        assert_eq!(promoted.state, crate::disk::RESIZE_STATE_HOST_DONE);
        assert_eq!(
            crate::disk::read_pending_resize(&disk),
            Some(promoted),
            "promotion must be persisted"
        );

        // A prepared marker still at the old size (resize never ran) stays
        // prepared: no guest expansion is pending yet.
        crate::disk::write_pending_resize(
            &disk,
            &marker(128 * GIB, 256 * GIB, crate::disk::RESIZE_STATE_PREPARED),
        )
        .expect("write");
        let pending =
            crate::disk::pending_resize_for_virtual(&disk, 128 * GIB).expect("prepared marker");
        assert_eq!(pending.state, crate::disk::RESIZE_STATE_PREPARED);
    }

    #[test]
    fn corrupt_pending_resize_marker_reads_as_none() {
        let directory = tempfile::tempdir().expect("temp dir");
        let disk = directory.path().join("disk.qcow2");
        std::fs::write(&disk, b"qcow2").expect("disk");
        std::fs::write(directory.path().join("disk-resize.json"), b"not json").expect("corrupt");
        assert_eq!(crate::disk::read_pending_resize(&disk), None);
        assert_eq!(
            crate::disk::pending_resize_for_virtual(&disk, 128 * GIB),
            None
        );
    }

    /// Writes a fake `qemu-img`: `info` reports 128 GiB until `resize` stores
    /// `resized_virtual` in a `<disk>.resize-size` sidecar, and every call is
    /// appended to `argv.log` beside the shim.
    #[cfg(windows)]
    fn write_qemu_img_shim(dir: &Path, resized_virtual: u64) -> std::path::PathBuf {
        let shim = dir.join("qemu-img.cmd");
        let body = format!(
            "@echo off\r\necho %*>>\"%~dp0argv.log\"\r\nif \"%1\"==\"resize\" goto resize\r\nset V=137438953472\r\nif exist \"%4.resize-size\" set /p V=<%4.resize-size\r\necho {{\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":%V%,\"snapshots\":[]}}\r\nexit /b 0\r\n:resize\r\necho {resized_virtual}>\"%2.resize-size\"\r\necho resized\r\nexit /b 0\r\n"
        );
        std::fs::write(&shim, body).expect("shim");
        shim
    }

    #[cfg(unix)]
    fn write_qemu_img_shim(dir: &Path, resized_virtual: u64) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let shim = dir.join("qemu-img");
        let body = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/argv.log\"\nif [ \"$1\" = \"resize\" ]; then printf '%s' \"{resized_virtual}\" > \"$2.resize-size\"; echo resized; exit 0; fi\nV=137438953472\nif [ -f \"$4.resize-size\" ]; then V=$(cat \"$4.resize-size\"); fi\nprintf '{{\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":%s,\"snapshots\":[]}}\\n' \"$V\"\n"
        );
        std::fs::write(&shim, body).expect("shim");
        let mut permissions = std::fs::metadata(&shim).expect("shim meta").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&shim, permissions).expect("shim mode");
        shim
    }

    #[test]
    fn resize_disk_grows_the_image_and_marks_host_done() {
        let directory = tempfile::tempdir().expect("temp dir");
        let disk = directory.path().join("disk.qcow2");
        std::fs::write(&disk, b"qcow2").expect("disk");
        let img = write_qemu_img_shim(directory.path(), 256 * GIB);

        let result = crate::disk::resize_disk(&img, &disk, "256G", crate::i18n::Locale::ENGLISH)
            .expect("resize through the shim");
        assert_eq!(result.path, disk);
        assert_eq!(result.old_virtual_bytes, 128 * GIB);
        assert_eq!(result.new_virtual_bytes, 256 * GIB);
        assert_eq!(
            result.guest_expand_cmd,
            crate::disk::GUEST_APFS_EXPAND_COMMAND
        );

        let marker = crate::disk::read_pending_resize(&disk).expect("marker after resize");
        assert_eq!(marker.old_virtual_bytes, 128 * GIB);
        assert_eq!(marker.new_virtual_bytes, 256 * GIB);
        assert_eq!(marker.state, crate::disk::RESIZE_STATE_HOST_DONE);

        let argv = std::fs::read_to_string(directory.path().join("argv.log")).expect("argv log");
        let argv_plain = argv.replace('"', "");
        assert!(
            argv_plain.contains(&format!("resize {}", disk.to_string_lossy())),
            "resize must be invoked on the disk path: {argv}"
        );
        assert!(argv.contains("256G"), "resize arg missing: {argv}");
    }

    #[test]
    fn resize_disk_verify_mismatch_keeps_the_prepared_marker() {
        let directory = tempfile::tempdir().expect("temp dir");
        let disk = directory.path().join("disk.qcow2");
        std::fs::write(&disk, b"qcow2").expect("disk");
        // The shim reports a different size than the target after resizing.
        let img = write_qemu_img_shim(directory.path(), 999);

        let error = crate::disk::resize_disk(&img, &disk, "256G", crate::i18n::Locale::ENGLISH)
            .expect_err("mismatched re-info must fail verification");
        assert!(
            error.to_string().contains("256.0 GiB"),
            "verify error names the expected size: {error}"
        );
        let marker = crate::disk::read_pending_resize(&disk).expect("marker stays");
        assert_eq!(marker.state, crate::disk::RESIZE_STATE_PREPARED);
        assert_eq!(marker.new_virtual_bytes, 256 * GIB);
    }

    /// Writes a fake `qemu-img` for import: `info` always reports a 128 GiB
    /// vmdk, `convert` writes progress and creates its destination (the
    /// last argument), `check` passes; every call lands in `argv.log`.
    #[cfg(windows)]
    fn write_import_img_shim(dir: &Path) -> std::path::PathBuf {
        let shim = dir.join("qemu-img.cmd");
        let body = "@echo off\r\necho %*>>\"%~dp0argv.log\"\r\nif \"%1\"==\"convert\" goto convert\r\nif \"%1\"==\"check\" exit /b 0\r\necho {\"format\":\"vmdk\",\"actual-size\":1024,\"virtual-size\":137438953472}\r\nexit /b 0\r\n:convert\r\nfor %%a in (%*) do set \"DST=%%a\"\r\necho (512/1024) 50.00%%\r\necho x>\"%DST%\"\r\nexit /b 0\r\n";
        std::fs::write(&shim, body).expect("shim");
        shim
    }

    #[cfg(unix)]
    fn write_import_img_shim(dir: &Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let shim = dir.join("qemu-img");
        let body = "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/argv.log\"\nif [ \"$1\" = \"convert\" ]; then echo \"(512/1024) 50.00%\"; for last; do :; done; printf 'x' > \"$last\"; exit 0; fi\nif [ \"$1\" = \"check\" ]; then exit 0; fi\nprintf '{\"format\":\"vmdk\",\"actual-size\":1024,\"virtual-size\":137438953472}\\n'\n";
        std::fs::write(&shim, body).expect("shim");
        let mut permissions = std::fs::metadata(&shim).expect("shim meta").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&shim, permissions).expect("shim mode");
        shim
    }

    #[test]
    fn import_disk_converts_beside_the_destination_then_renames() {
        use std::sync::atomic::{AtomicBool, AtomicU64};
        let directory = tempfile::tempdir().expect("temp dir");
        let src = directory.path().join("old-disk.vmdk");
        std::fs::write(&src, b"vmdk").expect("src");
        let dst_dir = directory.path().join("vms").join("newvm");
        std::fs::create_dir_all(&dst_dir).expect("dst dir");
        let img = write_import_img_shim(directory.path());
        let progress = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        let dst = crate::disk::import_disk(
            &img,
            &src,
            &dst_dir,
            &progress,
            &cancel,
            crate::i18n::Locale::ENGLISH,
        )
        .expect("import through the shim");
        assert_eq!(dst, dst_dir.join("disk.qcow2"));
        assert!(dst.exists(), "the renamed disk is in place");
        assert!(
            !dst_dir.join("disk.qcow2.import.part").exists(),
            "no staging file survives a successful import"
        );
        assert_eq!(progress.load(std::sync::atomic::Ordering::Relaxed), 1000);

        let argv = std::fs::read_to_string(directory.path().join("argv.log")).expect("argv log");
        assert!(
            argv.contains("convert -p -f vmdk -O qcow2"),
            "convert must name the detected format: {argv}"
        );
        assert!(
            argv.contains("compat=1.1,cluster_size=65536"),
            "vmdk imports use the default options: {argv}"
        );
        assert!(argv.contains("check -q"), "the import is checked: {argv}");
    }

    #[test]
    fn import_disk_cancel_leaves_no_disk_behind() {
        use std::sync::atomic::{AtomicBool, AtomicU64};
        let directory = tempfile::tempdir().expect("temp dir");
        let src = directory.path().join("old-disk.vmdk");
        std::fs::write(&src, b"vmdk").expect("src");
        let dst_dir = directory.path().join("vms").join("newvm");
        std::fs::create_dir_all(&dst_dir).expect("dst dir");
        let img = write_import_img_shim(directory.path());
        let progress = AtomicU64::new(0);
        let cancel = AtomicBool::new(true);

        let error = crate::disk::import_disk(
            &img,
            &src,
            &dst_dir,
            &progress,
            &cancel,
            crate::i18n::Locale::ENGLISH,
        )
        .expect_err("a cancelled import must fail");
        assert!(
            error.to_string().contains("cancelled"),
            "cancel wording: {error}"
        );
        assert!(!dst_dir.join("disk.qcow2").exists(), "no disk after cancel");
        assert!(
            !dst_dir.join("disk.qcow2.import.part").exists(),
            "no staging file after cancel"
        );
    }
}
