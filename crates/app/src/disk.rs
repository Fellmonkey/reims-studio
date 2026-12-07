//! QCOW2 disk compaction through the bundled `qemu-img`.
//!
//! Compaction rewrites the image without the clusters freed inside the guest,
//! which returns their host space. It refuses linked (CoW overlay) images and
//! images with internal snapshots — compaction would discard those restore
//! points — and checks that the volume can hold a second copy plus a 2 GiB
//! safety margin before writing anything. The rewrite goes to a temporary
//! image, is verified with `qemu-img check`, and is swapped in with a backup
//! rename so a failed swap rolls the original back into place.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{AppError, AppResult};
use crate::output;
use crate::qimg::ensure_tools;

pub(crate) use crate::qimg::{Qcow2CreateOptions, Qcow2Info, parse_qcow2_info};

/// Safety headroom required on top of the compacted copy, in bytes.
const SAFETY_MARGIN_BYTES: u64 = 2 * 1024 * 1024 * 1024;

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
        return Err(tr.format_args(
            "disk-snapshots-first",
            Some(&crate::i18n::make_args([(
                "count",
                crate::i18n::num_arg(u64::try_from(info.snapshots.len()).unwrap_or(u64::MAX)),
            )])),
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

fn run_info(img: &Path, disk: &Path, tr: &crate::i18n::Translator) -> AppResult<Qcow2Info> {
    let mut command = Command::new(img);
    output::no_console_window(&mut command);
    let output = command
        .args(["info", "--force-share", "--output=json"])
        .arg(disk)
        .output()
        .map_err(|error| {
            AppError::Task(tr.format_args(
                "disk-img-run",
                Some(&crate::i18n::make_args([(
                    "error",
                    crate::i18n::owned_arg(error.to_string()),
                )])),
            ))
        })?;
    if !output.status.success() {
        return Err(AppError::Task(tr.format_args(
            "disk-img-info",
            Some(&crate::i18n::make_args([(
                "error",
                crate::i18n::owned_arg(output::detail(&output)),
            )])),
        )));
    }
    parse_qcow2_info(&output.stdout).map_err(|error| {
        AppError::Task(tr.format_args(
            "disk-img-info",
            Some(&crate::i18n::make_args([(
                "error",
                crate::i18n::owned_arg(error.to_string()),
            )])),
        ))
    })
}

fn sibling(disk: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}.{}", disk.to_string_lossy(), suffix))
}

/// Extracts the last percentage from `qemu-img convert -p` output as permille.
///
/// qemu-img writes updates like `(1024/2048) 50.00%` separated by carriage
/// returns; the last percentage in the accumulated output is the freshest.
fn progress_permille(text: &str) -> Option<u64> {
    let end = text.rfind('%')?;
    let before = &text[..end];
    let start =
        before.rfind(|character: char| !(character.is_ascii_digit() || character == '.'))? + 1;
    let number = &before[start..];
    let (whole, fraction) = match number.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (number, ""),
    };
    let whole: u64 = whole.parse().ok()?;
    let tenths: u64 = fraction.chars().next()?.to_digit(10)? as u64;
    Some((whole.saturating_mul(10) + tenths).min(1000))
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
    let task_err = |key: &str, value: String| {
        AppError::Task(tr.format_args(
            key,
            Some(&crate::i18n::make_args([(
                "error",
                crate::i18n::owned_arg(value),
            )])),
        ))
    };
    ensure_tools(img, disk, &tr)?;
    let before = run_info(img, disk, &tr)?;
    let free = reims_platform::free_bytes_at(
        disk.parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(disk),
    );
    ensure_compactable(&before, free, &tr).map_err(AppError::Invalid)?;

    let tmp = sibling(disk, "compact.tmp");
    let bak = sibling(disk, "compact.bak");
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
        .map_err(|error| task_err("disk-convert-run", error.to_string()))?;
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
                if let Some(permille) = progress_permille(&String::from_utf8_lossy(&buffer)) {
                    progress.store(permille, Ordering::Relaxed);
                }
            }
            Err(error) => {
                let _ = child.kill();
                let _ = std::fs::remove_file(&tmp);
                return Err(task_err("disk-convert-output", error.to_string()));
            }
        }
    }
    let mut stderr_text = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut stderr_text);
    }
    let status = child
        .wait()
        .map_err(|error| task_err("disk-convert-wait", error.to_string()))?;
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
        .map_err(|error| task_err("disk-check-run", error.to_string()))?;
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

    std::fs::rename(disk, &bak).map_err(|error| task_err("disk-aside", error.to_string()))?;
    if let Err(error) = std::fs::rename(&tmp, disk) {
        // Roll the original back so the VM is never left without its disk.
        let _ = std::fs::rename(&bak, disk);
        return Err(task_err("disk-install", error.to_string()));
    }
    // The backup is redundant once the new image is in place; leaving it
    // behind would waste exactly the space compaction just reclaimed, but a
    // failed removal must not fail a successful compaction.
    let _ = std::fs::remove_file(&bak);

    let after_bytes =
        run_info(img, disk, &tr).map_or(before.actual_bytes, |after| after.actual_bytes);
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
    use crate::disk::progress_permille;
    use crate::qimg::Qcow2CreateOptions;
    use crate::qimg::Qcow2Info;
    use crate::qimg::SnapshotInfo;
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
}
