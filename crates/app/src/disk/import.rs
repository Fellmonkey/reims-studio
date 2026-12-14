use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};

use crate::error::{AppError, AppResult};
use crate::qimg::{Qcow2CreateOptions, Qcow2Info};

use super::compact::{SAFETY_MARGIN_BYTES, gib_tenths};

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
/// a Windows physical-drive, volume or harddisk-partition device path
/// (`\\.\PhysicalDrive0`, `\\?\Volume{…}\`, `\\.\HarddiskVolume1`,
/// `\\.\Harddisk0Partition2`) or a Linux device node (`/dev/sdb`). The
/// spelling rules live in the contract
/// ([`reims_core::contracts::is_raw_device_path`]) so validation and this
/// check can never disagree. Import refuses these outright — a raw device
/// is never converted; only an image file is.
pub(crate) fn is_raw_device_path(path: &Path) -> bool {
    reims_core::contracts::is_raw_device_path(&path.to_string_lossy())
}

/// The system-disk path a VM boots from: its launcher-owned
/// `disk.qcow2`, or — for a raw-passthrough VM — the stored host device
/// path verbatim (the folder may move; the device does not).
#[must_use]
pub(crate) fn vm_disk_path(
    root: &Path,
    name: &str,
    config: &reims_core::prelude::VmConfig,
) -> PathBuf {
    if config.disk_kind == reims_core::prelude::DiskKind::Raw
        && let Some(device) = config
            .raw_disk_path
            .as_deref()
            .map(str::trim)
            .filter(|device| !device.is_empty())
    {
        return PathBuf::from(device);
    }
    root.join("vms").join(name).join("disk.qcow2")
}

/// Refuses qcow2 image operations (snapshot, compaction, resize) on a
/// raw-passthrough VM: those tools rewrite a `disk.qcow2` file, and a
/// host device has no image to rewrite.
///
/// # Errors
///
/// Returns `reason` (already localized by the caller) for a raw VM.
pub(crate) fn ensure_image_disk(
    config: &reims_core::prelude::VmConfig,
    reason: &str,
) -> Result<(), String> {
    if config.disk_kind == reims_core::prelude::DiskKind::Raw {
        return Err(reason.to_owned());
    }
    Ok(())
}

/// Probes that the host will let this process open `device` read-write —
/// what QEMU's `format=host_device` needs at first boot. A refused open
/// (no privilege for a physical drive, a vanished device) is reported
/// here, at creation, instead of as a QEMU exit at first start.
///
/// # Errors
///
/// Returns why the device could not be opened.
pub(crate) fn ensure_raw_device_accessible(device: &Path) -> Result<(), String> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(device)
        .map_err(|error| {
            format!(
                "raw disk {} cannot be opened read-write ({error}); \
                 passthrough needs a device this process may open",
                device.display()
            )
        })?;
    Ok(())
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

pub(super) fn canonical_or_self(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Whether `src` is this VM's destination disk itself or any file inside
/// its folder (the folder holds `disk.qcow2`, firmware and the import
/// staging file, so no source may live there).
pub(super) fn import_source_is_destination(src: &Path, dst_dir: &Path) -> bool {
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
pub(super) fn import_donor_running_with(
    src: &Path,
    dst_dir: &Path,
    alive: impl Fn(u32) -> bool,
) -> bool {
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

/// Converts the existing disk image at `src` into `dst_dir/disk.qcow2`,
/// preserving the source image's creation options (no extended-L2
/// override). The wizard's extended-L2 toggle goes through
/// [`import_disk_with_l2`].
///
/// # Errors
///
/// See [`import_disk_with_l2`].
pub(crate) fn import_disk(
    img: &Path,
    src: &Path,
    dst_dir: &Path,
    progress: &AtomicU64,
    cancel: &AtomicBool,
    locale: crate::i18n::Locale,
) -> AppResult<PathBuf> {
    import_disk_with_l2(img, src, dst_dir, progress, cancel, false, locale)
}

/// Converts the existing disk image at `src` (vmdk, raw or qcow2, detected
/// by `qemu-img info`, never by extension) into `dst_dir/disk.qcow2`.
///
/// The conversion writes `disk.qcow2.import.part` beside the destination
/// and only renames it into place after `qemu-img check` passes and the
/// imported image reports the source's virtual size, so a failed or
/// cancelled import never leaves a `disk.qcow2` behind. The source file is
/// never modified. `progress` receives convert permille; setting `cancel`
/// kills the convert child and removes the staging file. With
/// `enable_extended_l2` the converted image's creation options resolve
/// through [`crate::qimg::resolve_extended_l2`] over the source options
/// (or the import defaults for a non-qcow2 source).
///
/// # Errors
///
/// Returns the preflight refusal (raw device, unsupported format, overlay,
/// internal snapshots, source-is-destination, running donor, low space),
/// or the `qemu-img` conversion/check/verify failure.
#[allow(
    clippy::too_many_arguments,
    reason = "the convert worker's inputs (paths, progress, cancel, locale) mirror import_disk's; allow not expect: exactly at the lint threshold on some toolchains"
)]
pub(crate) fn import_disk_with_l2(
    img: &Path,
    src: &Path,
    dst_dir: &Path,
    progress: &AtomicU64,
    cancel: &AtomicBool,
    enable_extended_l2: bool,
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
    let base_options = if before.format == "qcow2" {
        before.options.clone()
    } else {
        Qcow2CreateOptions::import_defaults()
    };
    let options = crate::qimg::resolve_extended_l2(&base_options, enable_extended_l2);

    crate::qimg::convert_checked(
        img,
        &build_import_args(src, &before.format, &part, &options),
        &part,
        progress,
        Some(cancel),
        &tr,
        "disk-import-convert-failed",
        "disk-import-check-failed",
        Some("disk-import-cancelled"),
    )?;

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
