//! `qemu-img` primitives shared by disk compaction and internal snapshots.
//!
//! Both features read `qemu-img info --output=json` and need the same tool
//! presence check, so the parsing lives below both: `disk` (compaction) and
//! `snapshot` (list/apply) depend on this module, never on each other.

use std::path::Path;
use std::process::Command;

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

/// Runs `qemu-img info --force-share --output=json` on `disk` and parses the
/// result, shared by disk compaction and snapshot listing.
///
/// Callers run [`ensure_tools`] first; this helper only spawns the tool and
/// parses its output. The error keys are the ones both callers already
/// surfaced (`disk-img-run` for a spawn failure, `disk-img-info` for a tool
/// or parse failure), so the user-facing messages are unchanged.
///
/// # Errors
///
/// Returns [`AppError::Task`] with `disk-img-run` when `qemu-img` cannot be
/// started, or `disk-img-info` when it fails or its output is not valid JSON.
pub(crate) fn info(img: &Path, disk: &Path, tr: &Translator) -> AppResult<Qcow2Info> {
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
    fn import_default_options_spell_the_fresh_disk_set() {
        assert_eq!(
            crate::qimg::Qcow2CreateOptions::import_defaults().option_string(),
            "compat=1.1,cluster_size=65536,lazy_refcounts=off,extended_l2=off,refcount_bits=16"
        );
    }
}
