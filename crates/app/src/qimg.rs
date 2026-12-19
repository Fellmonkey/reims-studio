//! `qemu-img` primitives shared by disk compaction and internal snapshots.
//!
//! Both features read `qemu-img info --output=json` and need the same tool
//! presence check, so the parsing lives below both: `disk` (compaction) and
//! `snapshot` (list/apply) depend on this module, never on each other.

use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::error::{AppError, AppResult};
use crate::i18n::Translator;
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

/// Resolves the creation options a rewrite (compaction or import convert)
/// of a source image runs with, given the caller's extended-L2 choice.
///
/// With `enable` on, extended L2 entries are forced on — and the source
/// options are upgraded so the choice survives: a `compat=0.10` (v2) or
/// compat-less source has no v3 extensions, and [`Qcow2CreateOptions::
/// option_string`] silently drops every v3 option for it, so compat is
/// raised to `1.1` and a zero cluster size becomes the fresh-disk
/// `65536`. With `enable` off the source options pass through unchanged
/// (an image that already carries extended L2 keeps it across a rewrite).
#[must_use]
pub(crate) fn resolve_extended_l2(source: &Qcow2CreateOptions, enable: bool) -> Qcow2CreateOptions {
    if !enable {
        return source.clone();
    }
    let mut resolved = source.clone();
    resolved.extended_l2 = Some(true);
    let compat = resolved.compat.trim();
    if compat.is_empty() || compat == "0.10" {
        resolved.compat = String::from("1.1");
    }
    if resolved.cluster_size == 0 {
        resolved.cluster_size = 65_536;
    }
    resolved
}

impl Qcow2CreateOptions {
    /// The creation options an imported non-qcow2 image (vmdk/raw) is
    /// converted with: the same explicit set a fresh launcher disk uses
    /// (`compat=1.1,cluster_size=65536,lazy_refcounts=off,extended_l2=off,refcount_bits=16`),
    /// with no compression type named (the `qemu-img` default applies).
    #[must_use]
    pub(crate) fn import_defaults() -> Self {
        Self {
            compat: String::from("1.1"),
            cluster_size: 65_536,
            lazy_refcounts: Some(false),
            extended_l2: Some(false),
            refcount_bits: 16,
            compression_type: String::new(),
        }
    }
}

/// Extracts the last percentage from `qemu-img convert -p` output as permille.
///
/// qemu-img writes updates like `(1024/2048) 50.00%` separated by carriage
/// returns; the last percentage in the accumulated output is the freshest.
/// Shared by compaction (`disk`) and disk import, which both drive a
/// `convert -p` child the same way.
pub(crate) fn progress_permille(text: &str) -> Option<u64> {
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
    let tenths: u64 = u64::from(fraction.chars().next()?.to_digit(10)?);
    Some((whole.saturating_mul(10) + tenths).min(1000))
}

/// Bytes of the most recent `qemu-img -p` output kept between reads: one
/// progress update is a short line, so a KiB holds the freshest percentage
/// even when the tool writes a separator-free run.
const PROGRESS_TAIL_BYTES: usize = 1024;

/// Feeds one stdout chunk into `buffer` and answers the freshest progress
/// permille it spells.
///
/// `qemu-img convert -p` separates updates with carriage returns, so only
/// the tail after the last `\r`/`\n` can still change: the rest is parsed
/// once and dropped. A long convert therefore stays linear in its output
/// (instead of rescanning every byte written so far on each read) and the
/// buffer holds a few KiB instead of the whole stream. The tail is capped
/// at [`PROGRESS_TAIL_BYTES`] in case a chunk arrives without a separator.
pub(crate) fn progress_from_chunk(buffer: &mut Vec<u8>, chunk: &[u8]) -> Option<u64> {
    buffer.extend_from_slice(chunk);
    let permille = progress_permille(&String::from_utf8_lossy(buffer));
    if let Some(cut) = buffer
        .iter()
        .rposition(|byte| matches!(byte, b'\r' | b'\n'))
    {
        buffer.drain(..=cut);
    }
    if let Some(excess) = buffer.len().checked_sub(PROGRESS_TAIL_BYTES) {
        buffer.drain(..excess);
    }
    permille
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
                    .or_else(|| field.as_i64().map(|v| u64::try_from(v.max(0)).unwrap_or(0)))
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

/// Checks the bundled `qemu-img` and the disk image both exist.
///
/// # Errors
///
/// Returns [`AppError::Invalid`] naming whichever piece is missing.
pub(crate) fn ensure_tools(img: &Path, disk: &Path, tr: &Translator) -> AppResult<()> {
    if !img.is_file() {
        return Err(AppError::Invalid(tr.format("img-no-binary")));
    }
    if !disk.is_file() {
        return Err(AppError::Invalid(tr.format("img-no-disk")));
    }
    Ok(())
}

/// Bound for one `qemu-img info` probe: a healthy tool answers in
/// well under a second, so 60 s only fires on a wedged tool or a
/// frozen filesystem share.
const INFO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Runs one `qemu-img convert -p ... <part>` rewrite plus the verifying
/// `qemu-img check -q <part>`, driving the convert child's progress
/// permille into `progress` — the loop disk import and disk compaction
/// both performed inline (identical spawn/read/wait/check shapes, with
/// only the failure message keys differing, which stay the callers').
///
/// `part` is the staging image the convert writes: it is removed on a
/// cancel, a convert/read failure and a failed check, exactly as both
/// callers did. When `cancel` is present and set (checked before each
/// stdout read and once more after a successful convert), the child is
/// killed and the error is keyed by `cancelled_key`; compaction passes
/// no cancel flag at all.
/// A successful convert steps `progress` to 1000 before the check runs.
///
/// # Errors
///
/// Returns [`AppError::Task`] keyed by `convert_key` (convert failure,
/// detail from stderr or the exit status), `check_key` (integrity-check
/// failure, detail from the combined check output), `cancelled_key`
/// (cancelled), or the shared spawn/read/wait keys (`disk-convert-run`,
/// `disk-convert-output`, `disk-convert-wait`, `disk-check-run`).
#[allow(
    clippy::too_many_arguments,
    reason = "the convert worker's inputs (tool, args, staging path, progress, cancel, keys) mirror the import/compact call sites"
)]
pub(crate) fn convert_checked(
    img: &Path,
    args: &[impl AsRef<OsStr>],
    part: &Path,
    progress: &AtomicU64,
    cancel: Option<&AtomicBool>,
    tr: &Translator,
    convert_key: &str,
    check_key: &str,
    cancelled_key: Option<&str>,
) -> AppResult<()> {
    let cancelled =
        |tr: &Translator| AppError::Task(tr.format(cancelled_key.unwrap_or(convert_key)));
    let mut convert = Command::new(img);
    output::no_console_window(&mut convert);
    convert
        .args(args)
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
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            let _ = child.kill();
            let _ = std::fs::remove_file(part);
            return Err(cancelled(tr));
        }
        match stdout.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                if let Some(permille) = progress_from_chunk(&mut buffer, &chunk[..read]) {
                    progress.store(permille, Ordering::Relaxed);
                }
            }
            Err(error) => {
                let _ = child.kill();
                let _ = std::fs::remove_file(part);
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
        let _ = std::fs::remove_file(part);
        let detail = output::detail_text(&stderr_text, &status);
        return Err(AppError::Task(tr.format_args(
            convert_key,
            Some(&crate::i18n::make_args([(
                "detail",
                crate::i18n::owned_arg(detail),
            )])),
        )));
    }
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        let _ = std::fs::remove_file(part);
        return Err(cancelled(tr));
    }
    progress.store(1000, Ordering::Relaxed);

    let mut check = Command::new(img);
    output::no_console_window(&mut check);
    let checked = check
        .args(["check", "-q"])
        .arg(part)
        .output()
        .map_err(|error| tr.task_error("disk-check-run", error.to_string()))?;
    if !checked.status.success() {
        let _ = std::fs::remove_file(part);
        let combined_text = output::combined(&checked);
        return Err(AppError::Task(tr.format_args(
            check_key,
            Some(&crate::i18n::make_args([(
                "detail",
                crate::i18n::owned_arg(combined_text.trim().to_owned()),
            )])),
        )));
    }
    Ok(())
}

/// Runs `qemu-img info --force-share --output=json` on `disk` and parses the
/// result, shared by disk compaction and snapshot listing.
///
/// Callers run [`ensure_tools`] first; this helper only spawns the tool and
/// parses its output. The run is bounded ([`INFO_TIMEOUT`]) through the
/// shared bounded runner, so a wedged `qemu-img` cannot hang the caller
/// forever; a spawn failure and a timeout both answer `None` there and
/// surface here as the `disk-img-info` refusal (the spawn-failure key
/// `disk-img-run` the unbounded spawn used is gone with the distinction).
///
/// # Errors
///
/// Returns [`AppError::Task`] with `disk-img-info` when the tool cannot
/// be started or does not answer within the bound, when it fails, or
/// when its output is not valid JSON.
pub(crate) fn info(img: &Path, disk: &Path, tr: &Translator) -> AppResult<Qcow2Info> {
    let args: Vec<std::ffi::OsString> = [
        std::ffi::OsString::from("info"),
        std::ffi::OsString::from("--force-share"),
        std::ffi::OsString::from("--output=json"),
        disk.as_os_str().to_os_string(),
    ]
    .into_iter()
    .collect();
    let output =
        reims_platform::run_bounded_output_path(img, &args, INFO_TIMEOUT).ok_or_else(|| {
            AppError::Task(tr.format_args(
                "disk-img-info",
                Some(&crate::i18n::make_args([(
                    "error",
                    crate::i18n::owned_arg(format!(
                        "qemu-img info did not answer within {} seconds or could not be started",
                        INFO_TIMEOUT.as_secs()
                    )),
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

#[cfg(test)]
mod tests {
    use crate::qimg::parse_qcow2_info;
    use crate::qimg::parse_snapshots_json;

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

    /// Import sources may be vmdk or raw images: `info` must report their
    /// format and sizes (never snapshots or a backing file), and a qcow2
    /// source keeps its format-specific creation options for the convert.
    #[test]
    fn parses_vmdk_raw_and_qcow2_info_for_import() {
        let vmdk = parse_qcow2_info(
            br#"{"format":"vmdk","actual-size":2147483648,"virtual-size":137438953472}"#,
        )
        .expect("parse vmdk");
        assert_eq!(vmdk.format, "vmdk");
        assert_eq!(vmdk.actual_bytes, 2_147_483_648);
        assert_eq!(vmdk.virtual_bytes, 137_438_953_472);
        assert_eq!(vmdk.backing_file, None);
        assert!(vmdk.snapshots.is_empty());

        let raw = parse_qcow2_info(
            br#"{"format":"raw","actual-size":137438953472,"virtual-size":137438953472}"#,
        )
        .expect("parse raw");
        assert_eq!(raw.format, "raw");
        assert_eq!(raw.actual_bytes, raw.virtual_bytes);
        assert!(raw.snapshots.is_empty());

        let qcow2 = parse_qcow2_info(
            br#"{
            "format": "qcow2", "actual-size": 10737418240, "virtual-size": 137438953472,
            "cluster-size": 65536,
            "format-specific": {"type": "qcow2", "data": {
                "compat": "1.1", "lazy-refcounts": false, "extended-l2": false,
                "refcount-bits": 16, "compression-type": "zlib"
            }}
        }"#,
        )
        .expect("parse qcow2");
        assert_eq!(qcow2.format, "qcow2");
        assert_eq!(
            qcow2.options.option_string(),
            "compat=1.1,cluster_size=65536,lazy_refcounts=off,extended_l2=off,refcount_bits=16,compression_type=zlib"
        );
    }

    #[test]
    fn resolve_extended_l2_upgrades_v2_and_zero_cluster_sources() {
        use crate::qimg::{Qcow2CreateOptions, resolve_extended_l2};

        // A v2 (compat=0.10) source would silently drop extended_l2=on
        // through option_string; the resolver raises compat to 1.1 first.
        let v2 = Qcow2CreateOptions {
            compat: String::from("0.10"),
            cluster_size: 512,
            lazy_refcounts: Some(true),
            extended_l2: None,
            refcount_bits: 0,
            compression_type: String::new(),
        };
        let resolved = resolve_extended_l2(&v2, true);
        assert_eq!(resolved.compat, "1.1");
        assert_eq!(resolved.extended_l2, Some(true));
        assert!(
            resolved.option_string().contains("extended_l2=on"),
            "{}",
            resolved.option_string()
        );
        // The untouched v2 source still spells without v3 options.
        assert!(!v2.option_string().contains("extended_l2"));

        // An empty compat with no recorded cluster size gets both defaults.
        let bare = Qcow2CreateOptions::default();
        let resolved = resolve_extended_l2(&bare, true);
        assert_eq!(resolved.compat, "1.1");
        assert_eq!(resolved.cluster_size, 65_536);
        assert_eq!(resolved.extended_l2, Some(true));

        // Off preserves the source byte-for-byte, on-set or not.
        assert_eq!(resolve_extended_l2(&v2, false), v2);
        let on = Qcow2CreateOptions {
            extended_l2: Some(true),
            ..v2.clone()
        };
        assert_eq!(resolve_extended_l2(&on, false), on);
        // On over an already-1.1 source only flips the L2 bit.
        let modern = Qcow2CreateOptions {
            compat: String::from("1.1"),
            cluster_size: 65_536,
            extended_l2: Some(false),
            ..Qcow2CreateOptions::default()
        };
        let resolved = resolve_extended_l2(&modern, true);
        assert_eq!(resolved.compat, "1.1");
        assert_eq!(resolved.cluster_size, 65_536);
        assert_eq!(resolved.extended_l2, Some(true));
    }

    #[test]
    fn import_default_options_spell_the_fresh_disk_set() {
        assert_eq!(
            crate::qimg::Qcow2CreateOptions::import_defaults().option_string(),
            "compat=1.1,cluster_size=65536,lazy_refcounts=off,extended_l2=off,refcount_bits=16"
        );
    }

    /// A long convert streams thousands of `-p` updates through the same
    /// buffer; keeping the whole output made every read rescan it and the
    /// buffer grow with the image. The tail parse must stay at one read's
    /// worth and still report the freshest permille.
    #[test]
    fn progress_chunks_keep_a_bounded_tail_and_the_last_permille() {
        use crate::qimg::progress_from_chunk;

        let mut buffer = Vec::new();
        let mut last = None;
        for index in 0..10_000_u32 {
            // qemu-img shape: `(done/total) xx.xx%` terminated by `\r`.
            let line = format!("({index}/10000) {}.{:02}%\r", index / 100, index % 100);
            last = progress_from_chunk(&mut buffer, line.as_bytes());
        }
        assert_eq!(last, Some(999));
        // The pre-fix buffer held every update (~240 KB) and never shrank;
        // one bounded tail fits in a few KiB.
        assert!(
            buffer.capacity() <= 8192,
            "retained capacity {} bytes",
            buffer.capacity()
        );
        assert!(buffer.len() <= 1024, "retained {} bytes", buffer.len());
    }

    /// A chunk without a separator must not grow the tail past its cap.
    #[test]
    fn progress_chunks_cap_a_separator_free_run() {
        use crate::qimg::progress_from_chunk;

        let mut buffer = Vec::new();
        for _ in 0..10_000 {
            let _ = progress_from_chunk(&mut buffer, &[b'x'; 4096]);
        }
        assert!(
            buffer.capacity() <= 8192,
            "retained capacity {} bytes",
            buffer.capacity()
        );
        assert!(buffer.len() <= 1024, "retained {} bytes", buffer.len());
    }

    /// An update split across two reads still parses once completed.
    #[test]
    fn progress_parsing_survives_a_split_update() {
        use crate::qimg::progress_from_chunk;

        let mut buffer = Vec::new();
        assert_eq!(progress_from_chunk(&mut buffer, b"(1024/2048) 5"), None);
        assert_eq!(progress_from_chunk(&mut buffer, b"0.00%\r"), Some(500));
        assert_eq!(
            progress_from_chunk(&mut buffer, b"(2048/2048) 100.00%"),
            Some(1000)
        );
    }
}
