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
use crate::snapshot::{SnapshotInfo, ensure_tools, parse_snapshots_json};

/// Safety headroom required on top of the compacted copy, in bytes.
const SAFETY_MARGIN_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// qcow2 creation options preserved across a compaction rewrite.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Qcow2CreateOptions {
    /// Image format version, e.g. `1.1`.
    pub compat: String,
    /// Cluster size in bytes.
    pub cluster_size: u64,
    /// Whether lazy refcounts are enabled.
    pub lazy_refcounts: Option<bool>,
    /// Whether extended L2 entries are enabled.
    pub extended_l2: Option<bool>,
    /// Refcount order.
    pub refcount_bits: i64,
    /// Compression type, e.g. `zlib` or `zstd`.
    pub compression_type: String,
}

impl Qcow2CreateOptions {
    /// Deterministic `qemu-img -o` option string for the non-default fields.
    pub(crate) fn option_string(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.compat.trim().is_empty() {
            parts.push(format!("compat={}", self.compat.trim()));
        }
        if self.cluster_size > 0 {
            parts.push(format!("cluster_size={}", self.cluster_size));
        }
        // compat=0.10 (v2) images have no v3 format extensions to preserve.
        if self.compat.trim() != "0.10" {
            if let Some(enabled) = self.lazy_refcounts {
                parts.push(format!("lazy_refcounts={}", on_off(enabled)));
            }
            if let Some(enabled) = self.extended_l2 {
                parts.push(format!("extended_l2={}", on_off(enabled)));
            }
            if self.refcount_bits > 0 {
                parts.push(format!("refcount_bits={}", self.refcount_bits));
            }
            if !self.compression_type.trim().is_empty() {
                parts.push(format!("compression_type={}", self.compression_type.trim()));
            }
        }
        parts.join(",")
    }
}

const fn on_off(enabled: bool) -> &'static str {
    if enabled { "on" } else { "off" }
}

/// What `qemu-img info --output=json` reported about one disk image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Qcow2Info {
    /// Image format as reported, lower-cased.
    pub format: String,
    /// Host bytes the image occupies.
    pub actual_bytes: u64,
    /// Guest-visible size.
    pub virtual_bytes: u64,
    /// Backing image path for linked images.
    pub backing_file: Option<String>,
    /// Internal snapshots of the image.
    pub snapshots: Vec<SnapshotInfo>,
    /// Creation options to preserve across a rewrite.
    pub options: Qcow2CreateOptions,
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

/// Parses `qemu-img info --output=json` into format, sizes and options.
///
/// # Errors
///
/// Returns a message when the output is not valid JSON.
pub(crate) fn parse_qcow2_info(raw: &[u8]) -> Result<Qcow2Info, String> {
    let value: serde_json::Value = serde_json::from_slice(raw)
        .map_err(|error| format!("parse qemu-img info json: {error}"))?;
    let format = value
        .get("format")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let actual_bytes = value
        .get("actual-size")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let virtual_bytes = value
        .get("virtual-size")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let backing_file = value
        .get("backing-filename")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    let cluster_size = value
        .get("cluster-size")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let mut options = Qcow2CreateOptions {
        cluster_size,
        ..Qcow2CreateOptions::default()
    };
    if let Some(data) = value
        .get("format-specific")
        .and_then(|specific| specific.get("data"))
    {
        options.compat = data
            .get("compat")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        options.lazy_refcounts = data
            .get("lazy-refcounts")
            .and_then(serde_json::Value::as_bool);
        options.extended_l2 = data.get("extended-l2").and_then(serde_json::Value::as_bool);
        options.refcount_bits = data
            .get("refcount-bits")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);
        options.compression_type = data
            .get("compression-type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
    }
    Ok(Qcow2Info {
        format,
        actual_bytes,
        virtual_bytes,
        backing_file,
        snapshots: parse_snapshots_json(raw)?,
        options,
    })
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
pub(crate) fn ensure_compactable(info: &Qcow2Info, free_bytes: Option<u64>) -> Result<(), String> {
    if info.format != "qcow2" {
        return Err(format!(
            "only qcow2 disks can be compacted (found {})",
            if info.format.is_empty() {
                "unknown format"
            } else {
                &info.format
            }
        ));
    }
    if info.backing_file.is_some() {
        return Err(String::from(
            "cannot compact a linked overlay disk; compact the base VM instead",
        ));
    }
    if !info.snapshots.is_empty() {
        return Err(format!(
            "delete the {} snapshot(s) first; compaction would discard them",
            info.snapshots.len()
        ));
    }
    if let Some(free) = free_bytes {
        let need = info.actual_bytes.saturating_add(SAFETY_MARGIN_BYTES);
        if free < need {
            return Err(format!(
                "not enough free space to compact safely: need about {} free, only {} available",
                gib_tenths(need),
                gib_tenths(free)
            ));
        }
    }
    Ok(())
}

fn run_info(img: &Path, disk: &Path) -> AppResult<Qcow2Info> {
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
    parse_qcow2_info(&output.stdout)
        .map_err(|error| AppError::Task(format!("qemu-img info failed: {error}")))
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
) -> AppResult<CompactResult> {
    ensure_tools(img, disk)?;
    let before = run_info(img, disk)?;
    let free = reims_platform::free_bytes_at(
        disk.parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(disk),
    );
    ensure_compactable(&before, free).map_err(AppError::Invalid)?;

    let tmp = sibling(disk, "compact.tmp");
    let bak = sibling(disk, "compact.bak");
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&bak);

    let mut convert = Command::new(img);
    convert
        .args(build_compact_args(disk, &tmp, &before.options))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = convert
        .spawn()
        .map_err(|error| AppError::Task(format!("cannot run qemu-img convert: {error}")))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::Task(String::from("qemu-img convert gave no stdout pipe")))?;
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
                return Err(AppError::Task(format!(
                    "qemu-img convert output failed: {error}"
                )));
            }
        }
    }
    let mut stderr_text = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut stderr_text);
    }
    let status = child
        .wait()
        .map_err(|error| AppError::Task(format!("qemu-img convert failed: {error}")))?;
    if !status.success() {
        let _ = std::fs::remove_file(&tmp);
        let detail = stderr_text.trim();
        return Err(AppError::Task(format!(
            "qemu-img convert (compact) failed: {}",
            if detail.is_empty() {
                format!("exit status {status}")
            } else {
                detail.to_owned()
            }
        )));
    }
    progress.store(1000, Ordering::Relaxed);

    let mut check = Command::new(img);
    let checked = check
        .args(["check", "-q"])
        .arg(&tmp)
        .output()
        .map_err(|error| AppError::Task(format!("cannot run qemu-img check: {error}")))?;
    if !checked.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(AppError::Task(format!(
            "compacted image failed its integrity check: {}",
            output::combined(&checked).trim()
        )));
    }

    std::fs::rename(disk, &bak)
        .map_err(|error| AppError::Task(format!("cannot set the original disk aside: {error}")))?;
    if let Err(error) = std::fs::rename(&tmp, disk) {
        // Roll the original back so the VM is never left without its disk.
        let _ = std::fs::rename(&bak, disk);
        return Err(AppError::Task(format!(
            "cannot install the compacted disk: {error}"
        )));
    }
    // The backup is redundant once the new image is in place; leaving it
    // behind would waste exactly the space compaction just reclaimed, but a
    // failed removal must not fail a successful compaction.
    let _ = std::fs::remove_file(&bak);

    let after_bytes = run_info(img, disk).map_or(before.actual_bytes, |after| after.actual_bytes);
    Ok(CompactResult {
        before_bytes: before.actual_bytes,
        after_bytes,
        reclaimed_bytes: before.actual_bytes.saturating_sub(after_bytes),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn parses_info_with_backing_snapshots_and_options() {
        let raw = br#"{
            "format": "qcow2",
            "actual-size": 10737418240,
            "virtual-size": 137438953472,
            "cluster-size": 65536,
            "backing-filename": "base.qcow2",
            "format-specific": {"type": "qcow2", "data": {
                "compat": "1.1", "lazy-refcounts": false, "extended-l2": true,
                "refcount-bits": 16, "compression-type": "zstd"
            }},
            "snapshots": [{"id": 1, "name": "studio-1", "date": "2026-12-05 02:55:31", "vm-state-size": 0}]
        }"#;
        let parsed = parse_qcow2_info(raw).expect("parse");
        assert_eq!(parsed.actual_bytes, 10_737_418_240);
        assert_eq!(parsed.backing_file.as_deref(), Some("base.qcow2"));
        assert_eq!(parsed.snapshots.len(), 1);
        assert_eq!(parsed.options.extended_l2, Some(true));
        assert_eq!(parsed.options.compression_type, "zstd");
    }

    #[test]
    fn compaction_refuses_overlays_snapshots_and_low_space() {
        assert!(ensure_compactable(&info("raw", None, 0), None).is_err());
        assert!(ensure_compactable(&info("qcow2", Some("base"), 0), None).is_err());
        assert!(ensure_compactable(&info("qcow2", None, 2), None).is_err());
        assert!(ensure_compactable(&info("qcow2", None, 0), Some(1024)).is_err());
        assert!(ensure_compactable(&info("qcow2", None, 0), None).is_ok());
        assert!(ensure_compactable(&info("qcow2", None, 0), Some(64 * 1024 * 1024 * 1024)).is_ok());
    }
}
