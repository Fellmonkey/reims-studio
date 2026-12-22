//! Typed model of the per-VM `vm.toml` the bundled `reims-ctl` writes.
//!
//! The launcher only ever *reads* this file (the tool owns it; the
//! launcher's own contract lives in `vms/<name>/vm.toml`), so the model is
//! a reading contract: known keys are typed fields, everything else is
//! kept in [`CtlVmConfig::extra`] (and in each section's `extra`) so a
//! re-serialization writes unknown fields back untouched. Every field is
//! `#[serde(default)]`, so an older tool's file with missing keys parses
//! instead of failing, and a field rename shows up as an absent known
//! field (whose staleness policy is explicit per fact) rather than as a
//! substring that happens to match somewhere else in the text.
//!
//! Parsing replaces the line/substring scans the staleness check used to
//! do: a reordered key or a same-named key in another table can no longer
//! be mis-read, because the TOML parser assigns values to their real
//! tables before any check runs.

use std::collections::BTreeSet;
use std::path::Path;

use reims_core::contracts::UsbDevice;
use serde::{Deserialize, Serialize};

/// One TOML scalar as `reims-ctl` writes it: a string, an integer or a
/// boolean. A known key holding any other TOML type makes the file
/// unparsable, which the staleness check treats as stale (re-register)
/// rather than mis-reading the value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum CtlScalar {
    /// Quoted TOML string.
    Text(String),
    /// Integer.
    Integer(i64),
    /// Boolean.
    Boolean(bool),
}

impl CtlScalar {
    /// The scalar's text spelling, quote-free (the line scanners used to
    /// trim quotes; a parsed value never carries them).
    pub(crate) fn as_text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Integer(value) => value.to_string(),
            Self::Boolean(value) => value.to_string(),
        }
    }

    /// The scalar as a signed integer, when its spelling parses as one.
    pub(crate) fn as_i64(&self) -> Option<i64> {
        self.as_text().trim().parse().ok()
    }

    /// The scalar as a boolean, when its spelling is `true`/`false`.
    pub(crate) fn as_bool(&self) -> Option<bool> {
        match self.as_text().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }
}

/// One known key whose value `reims-ctl` has written both as a scalar
/// (older shape: `audio = true`, `gpu = "gpu0"`) and as a table (the
/// current shape: `[audio] enabled = true`, an empty `[gpu]`). A file
/// with the table shape must still parse: an unparsable file reads as
/// stale on every start, and its `extra_args` read back empty, which the
/// provision merge then replaces wholesale.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum CtlField {
    /// Scalar spelling.
    Scalar(CtlScalar),
    /// Table spelling; known facts are read from it, unknown keys kept.
    Table(toml::Table),
}

impl CtlField {
    /// The scalar's text spelling; a table has none.
    fn as_text(&self) -> Option<String> {
        match self {
            Self::Scalar(scalar) => Some(scalar.as_text()),
            Self::Table(_) => None,
        }
    }

    /// The boolean fact: a scalar's spelling, or a table's `enabled` key
    /// (the shape the tool writes for `[audio]`).
    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Scalar(scalar) => scalar.as_bool(),
            Self::Table(table) => table.get("enabled").and_then(toml::Value::as_bool),
        }
    }
}

/// `extra_args` in either shape `reims-ctl` has written: the current
/// array of tokens, or the older single shell string.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum CtlExtraArgs {
    /// Current shape: one array item per QEMU token.
    List(Vec<CtlScalar>),
    /// Older shape: one shell-quoted string.
    Text(String),
}

impl CtlExtraArgs {
    /// The QEMU tokens this value carries. An array item keeps its own
    /// token (a path with spaces stays one token); the older string was
    /// shell-quoted by `args::join_args`, so it is split by the matching
    /// shell splitter - not the tool's grammar, which would read the
    /// escaping literally.
    pub(crate) fn tokens(&self) -> Vec<String> {
        match self {
            Self::List(items) => items.iter().map(CtlScalar::as_text).collect(),
            Self::Text(text) => crate::args::split_args(text),
        }
    }
}

/// One `[[usb]]` row of a `reims-ctl` settings file: a ready-made `id`,
/// a `vid`/`pid` pair (or their long spellings), or any of them as a
/// string/number. Unknown row keys stay in `extra`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct CtlUsbRow {
    /// Ready-made `vid:pid` id.
    #[serde(default)]
    pub(crate) id: Option<CtlScalar>,
    /// Vendor id (short spelling).
    #[serde(default)]
    pub(crate) vid: Option<CtlScalar>,
    /// Product id (short spelling).
    #[serde(default)]
    pub(crate) pid: Option<CtlScalar>,
    /// Vendor id (long spelling).
    #[serde(default)]
    pub(crate) vendor_id: Option<CtlScalar>,
    /// Product id (long spelling).
    #[serde(default)]
    pub(crate) product_id: Option<CtlScalar>,
    /// Vendor id (bare spelling).
    #[serde(default)]
    pub(crate) vendor: Option<CtlScalar>,
    /// Product id (bare spelling).
    #[serde(default)]
    pub(crate) product: Option<CtlScalar>,
    /// Unknown row keys, kept for a faithful re-serialization.
    #[serde(default, flatten)]
    pub(crate) extra: toml::Table,
}

impl CtlUsbRow {
    /// The `vid:pid` id this row names, canonicalized to lowercase.
    pub(crate) fn canonical_id(&self) -> Option<String> {
        // One half of the id: a string spelling as-is, an integer as the
        // 16-bit hex value `reims-ctl` stores.
        fn part(value: &CtlScalar) -> String {
            match value {
                CtlScalar::Integer(number) => format!("{number:04x}"),
                other => other.as_text().trim().to_owned(),
            }
        }
        if let Some(id) = self.id.as_ref() {
            return Some(part(id).to_lowercase());
        }
        let first =
            |keys: &[&Option<CtlScalar>]| keys.iter().find_map(|value| value.as_ref().map(part));
        let vid = first(&[&self.vid, &self.vendor_id, &self.vendor])?;
        let pid = first(&[&self.pid, &self.product_id, &self.product])?;
        Some(UsbDevice { vid, pid }.canonical_id())
    }
}

/// One `usb` entry in any shape `reims-ctl` has written: a `[[usb]]`
/// table row or a plain `vid:pid` id string, mixed freely in one array.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum CtlUsbEntry {
    /// One `[[usb]]` row.
    Row(CtlUsbRow),
    /// One plain id (`"1234:5678"`).
    Id(CtlScalar),
}

impl CtlUsbEntry {
    /// The `vid:pid` id this entry names, lowercase.
    fn canonical_id(&self) -> Option<String> {
        match self {
            Self::Row(row) => row.canonical_id(),
            Self::Id(id) => Some(id.as_text().trim().to_lowercase()),
        }
    }
}

/// The `usb` key in any shape `reims-ctl` has written: an array of
/// rows and/or plain ids (they may mix), or one table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum CtlUsbSection {
    /// `[[usb]]` rows and/or plain id strings.
    Entries(Vec<CtlUsbEntry>),
    /// One `[usb]` table.
    Row(Box<CtlUsbRow>),
}

impl CtlUsbSection {
    /// Every `vid:pid` id the section holds, lowercase.
    pub(crate) fn ids(&self) -> BTreeSet<String> {
        match self {
            Self::Entries(entries) => entries
                .iter()
                .filter_map(CtlUsbEntry::canonical_id)
                .collect(),
            Self::Row(row) => row.canonical_id().into_iter().collect(),
        }
    }
}

/// One `[[network.forwards]]` row.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct CtlForwardRow {
    /// `tcp`/`udp`.
    #[serde(default)]
    pub(crate) protocol: Option<CtlScalar>,
    /// `loopback`/`all`.
    #[serde(default)]
    pub(crate) bind: Option<CtlScalar>,
    /// Host port.
    #[serde(default)]
    pub(crate) host_port: Option<CtlScalar>,
    /// Optional guest address.
    #[serde(default)]
    pub(crate) guest_addr: Option<CtlScalar>,
    /// Guest port.
    #[serde(default)]
    pub(crate) guest_port: Option<CtlScalar>,
    /// Unknown row keys, kept for a faithful re-serialization.
    #[serde(default, flatten)]
    pub(crate) extra: toml::Table,
}

impl CtlForwardRow {
    /// The row as the launcher compares forwards: `(protocol, bind,
    /// host port, guest address, guest port)`, when every required field
    /// is present. A row missing one is ignored, as the old parser did.
    pub(crate) fn tuple(&self) -> Option<(String, String, i64, Option<String>, i64)> {
        Some((
            self.protocol.as_ref()?.as_text(),
            self.bind.as_ref()?.as_text(),
            self.host_port.as_ref()?.as_i64()?,
            self.guest_addr.as_ref().map(CtlScalar::as_text),
            self.guest_port.as_ref()?.as_i64()?,
        ))
    }
}

/// `[network]` table: the MAC the tool registered and the forwarded
/// ports, plus unknown keys.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct CtlNetwork {
    /// Registered MAC.
    #[serde(default)]
    pub(crate) mac: Option<CtlScalar>,
    /// Forwarded host ports.
    #[serde(default)]
    pub(crate) forwards: Vec<CtlForwardRow>,
    /// Unknown keys, kept for a faithful re-serialization.
    #[serde(default, flatten)]
    pub(crate) extra: toml::Table,
}

/// `[display]` table.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct CtlDisplay {
    /// Static display count (upstream saves it only above one).
    #[serde(default)]
    pub(crate) count: Option<CtlScalar>,
    /// Unknown keys, kept for a faithful re-serialization.
    #[serde(default, flatten)]
    pub(crate) extra: toml::Table,
}

/// The per-VM `vm.toml` `reims-ctl` owns, as the launcher reads it.
///
/// Every field the launcher judges is named; everything else lands in
/// [`Self::extra`] (or a section's `extra`) and survives a round trip.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct CtlVmConfig {
    /// VM name the tool recorded.
    #[serde(default)]
    pub(crate) name: Option<CtlScalar>,
    /// Registered system disk.
    #[serde(default)]
    pub(crate) disk: Option<CtlScalar>,
    /// OpenCore image.
    #[serde(default)]
    pub(crate) opencore: Option<CtlScalar>,
    /// Attached installer image (absent/empty when ejected).
    #[serde(default)]
    pub(crate) installer: Option<CtlScalar>,
    /// QEMU arguments the tool runs.
    #[serde(default)]
    pub(crate) extra_args: Option<CtlExtraArgs>,
    /// Registered window resolution or shape.
    #[serde(default)]
    pub(crate) resolution: Option<CtlScalar>,
    /// Graphics device spelling.
    #[serde(default)]
    pub(crate) graphics: Option<CtlScalar>,
    /// Guest CPU count.
    #[serde(default)]
    pub(crate) cpus: Option<CtlScalar>,
    /// Guest memory (`8G`, `8192M` or a plain MiB count).
    #[serde(default)]
    pub(crate) memory: Option<CtlScalar>,
    /// Audio devices enabled.
    #[serde(default)]
    pub(crate) audio: Option<CtlField>,
    /// Selected GPU.
    #[serde(default)]
    pub(crate) gpu: Option<CtlField>,
    /// Disk controller spelling.
    #[serde(default)]
    pub(crate) disk_controller: Option<CtlScalar>,
    /// Disk cache spelling.
    #[serde(default)]
    pub(crate) disk_cache: Option<CtlScalar>,
    /// Network table.
    #[serde(default)]
    pub(crate) network: Option<CtlNetwork>,
    /// Display table.
    #[serde(default)]
    pub(crate) display: Option<CtlDisplay>,
    /// USB passthrough section.
    #[serde(default)]
    pub(crate) usb: Option<CtlUsbSection>,
    /// Unknown top-level keys, kept for a faithful re-serialization.
    #[serde(default, flatten)]
    pub(crate) extra: toml::Table,
}

impl CtlVmConfig {
    /// Parses a `vm.toml` text. The caller decides what an unparsable file
    /// means for its check (the staleness check treats it as stale).
    pub(crate) fn parse(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    /// Loads `path`, or `None` when it is missing or unparsable.
    pub(crate) fn load(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        Self::parse(&text).ok()
    }

    /// Serializes the model back to TOML, unknown fields included.
    ///
    /// The launcher never writes this file in production (`reims-ctl`
    /// owns it); the round-trip exists so the preservation contract is
    /// testable: [`Self::parse`] of this output equals `self`.
    #[cfg(test)]
    pub(crate) fn to_toml_string(&self) -> Result<String, toml::ser::Error> {
        toml::to_string(self)
    }

    /// The `extra_args` tokens in one flat list.
    #[cfg(test)]
    pub(crate) fn extra_arg_tokens(&self) -> Vec<String> {
        self.extra_args
            .as_ref()
            .map(CtlExtraArgs::tokens)
            .unwrap_or_default()
    }

    /// The `extra_args` tokens joined by single spaces, `None` when the
    /// key is absent: the haystack the fragment markers are checked
    /// against.
    pub(crate) fn extra_args_text(&self) -> Option<String> {
        self.extra_args.as_ref().map(|args| args.tokens().join(" "))
    }

    /// The `[network] mac` value.
    pub(crate) fn network_mac(&self) -> Option<String> {
        self.network.as_ref()?.mac.as_ref().map(CtlScalar::as_text)
    }

    /// The registered resolution/shape spelling.
    pub(crate) fn resolution(&self) -> Option<String> {
        self.resolution.as_ref().map(CtlScalar::as_text)
    }

    /// The registered graphics spelling, lowercased like the old line
    /// reader.
    pub(crate) fn graphics(&self) -> Option<String> {
        self.graphics
            .as_ref()
            .map(|value| value.as_text().to_ascii_lowercase())
    }

    /// The registered static display count; a missing (or unparseable)
    /// `[display] count` reads as one, as upstream's absent default.
    pub(crate) fn displays(&self) -> u32 {
        self.display
            .as_ref()
            .and_then(|display| display.count.as_ref())
            .and_then(CtlScalar::as_i64)
            .and_then(|count| u32::try_from(count).ok())
            .unwrap_or(1)
    }

    /// The registered CPU count.
    pub(crate) fn cpus(&self) -> Option<i64> {
        self.cpus.as_ref().and_then(CtlScalar::as_i64)
    }

    /// The registered memory in MiB: `8G`/`8192M`/plain count spellings.
    pub(crate) fn memory_mib(&self) -> Option<u64> {
        let raw = self.memory.as_ref()?.as_text();
        let (digits, multiplier) = if let Some(number) = raw.strip_suffix(['G', 'g']) {
            (number, 1024)
        } else if let Some(number) = raw.strip_suffix(['M', 'm']) {
            (number, 1)
        } else {
            (raw.as_str(), 1)
        };
        digits
            .trim()
            .parse::<u64>()
            .ok()
            .map(|mib| mib.saturating_mul(multiplier))
    }

    /// The registered audio choice.
    pub(crate) fn audio(&self) -> Option<bool> {
        self.audio.as_ref().and_then(CtlField::as_bool)
    }

    /// The registered GPU selection.
    pub(crate) fn gpu(&self) -> Option<String> {
        self.gpu.as_ref().and_then(CtlField::as_text)
    }

    /// The registered disk controller.
    pub(crate) fn disk_controller(&self) -> Option<String> {
        self.disk_controller.as_ref().map(CtlScalar::as_text)
    }

    /// The registered disk cache.
    pub(crate) fn disk_cache(&self) -> Option<String> {
        self.disk_cache.as_ref().map(CtlScalar::as_text)
    }

    /// The registered USB device ids as a set.
    pub(crate) fn usb_ids(&self) -> BTreeSet<String> {
        self.usb
            .as_ref()
            .map(CtlUsbSection::ids)
            .unwrap_or_default()
    }

    /// The registered forward rows, complete rows only, in file order.
    pub(crate) fn forwards(&self) -> Vec<(String, String, i64, Option<String>, i64)> {
        self.network
            .as_ref()
            .map(|network| {
                network
                    .forwards
                    .iter()
                    .filter_map(CtlForwardRow::tuple)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether the tool has an installer attached: an `installer` key is
    /// present, or any stored string still names `installer.img` (the
    /// older registration shape put it inside `extra_args`).
    pub(crate) fn installer_attached(&self) -> bool {
        self.installer.is_some()
            || self
                .string_values()
                .iter()
                .any(|value| value.to_ascii_lowercase().contains("installer.img"))
    }

    /// Whether any stored string value mentions `expected` (separators
    /// normalized; case folded only on a case-insensitive host). The
    /// search covers unknown fields too, so a path recorded under a key
    /// this model does not know still counts - exactly like the old
    /// whole-text scan, but over parsed string values instead of raw
    /// lines.
    pub(crate) fn mentions_path(&self, expected: &str, case_insensitive: bool) -> bool {
        let expected = expected.replace('\\', "/");
        self.string_values().iter().any(|value| {
            let value = value.replace('\\', "/");
            if case_insensitive {
                value.to_lowercase().contains(&expected.to_lowercase())
            } else {
                value.contains(&expected)
            }
        })
    }

    /// Every string stored anywhere in the file (known fields and
    /// unknown ones alike), via the model's own serialization.
    fn string_values(&self) -> Vec<String> {
        fn walk(value: &toml::Value, out: &mut Vec<String>) {
            match value {
                toml::Value::String(text) => out.push(text.clone()),
                toml::Value::Array(items) => items.iter().for_each(|item| walk(item, out)),
                toml::Value::Table(table) => table.values().for_each(|item| walk(item, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        if let Ok(value) = toml::Value::try_from(self) {
            walk(&value, &mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{CtlExtraArgs, CtlScalar, CtlUsbRow, CtlVmConfig};

    const FIXTURE: &str = "\
name = \"vm1\"
disk = 'C:/Reims Studio/vms/vm1/disk.qcow2'
opencore = 'C:/Reims Studio/vms/vm1/OpenCore.qcow2'
installer = 'C:/Reims Studio/vms/vm1/installer.img'
resolution = \"1920x1080\"
graphics = \"reims-vgpu\"
cpus = 4
memory = \"8G\"
audio = true
gpu = \"gpu0\"
disk_controller = \"nvme\"
disk_cache = \"writeback\"
extra_args = [\"-L\", \"C:/Reims Studio/engines/win64/share/qemu\"]
future_key = \"kept\"
[network]
mac = \"52:54:00:aa:bb:cc\"
mode = \"nat\"
[[network.forwards]]
protocol = \"tcp\"
bind = \"all\"
host_port = 1445
guest_port = 445
guest_addr = \"10.0.2.15\"
[display]
count = 2
vendor_key = \"kept too\"
[[usb]]
vid = \"1234\"
pid = \"5678\"
";

    #[test]
    fn parses_the_per_vm_shape_and_reads_each_fact() {
        let config = CtlVmConfig::parse(FIXTURE).expect("fixture parses");
        assert_eq!(config.resolution().as_deref(), Some("1920x1080"));
        assert_eq!(config.graphics().as_deref(), Some("reims-vgpu"));
        assert_eq!(config.cpus(), Some(4));
        assert_eq!(config.memory_mib(), Some(8192));
        assert_eq!(config.audio(), Some(true));
        assert_eq!(config.gpu().as_deref(), Some("gpu0"));
        assert_eq!(config.disk_controller().as_deref(), Some("nvme"));
        assert_eq!(config.disk_cache().as_deref(), Some("writeback"));
        assert_eq!(config.displays(), 2);
        assert_eq!(config.network_mac().as_deref(), Some("52:54:00:aa:bb:cc"));
        assert_eq!(
            config.forwards(),
            [(
                String::from("tcp"),
                String::from("all"),
                1445,
                Some(String::from("10.0.2.15")),
                445
            )]
        );
        assert_eq!(
            config.usb_ids(),
            [String::from("1234:5678")].into_iter().collect()
        );
        assert!(config.installer_attached());
        assert!(config.mentions_path("C:/Reims Studio/engines/win64", true));
        assert!(config.mentions_path("C:/Reims Studio/vms/vm1/disk.qcow2", true));
        assert!(!config.mentions_path("D:/elsewhere", true));
        assert_eq!(
            config.extra_args_text().as_deref(),
            Some("-L C:/Reims Studio/engines/win64/share/qemu")
        );
    }

    /// The shape the bundled `reims-ctl` writes today for keys the launcher
    /// also reads: `[audio]` and `[gpu]` are tables, not scalars. Failing to
    /// parse this shape made every start read as stale and handed the
    /// provision merge an empty `extra_args`, which it replaced wholesale
    /// (dropping `-L` and leaving QEMU without its ROM files).
    #[test]
    fn parses_the_table_shapes_reims_ctl_writes_today() {
        const REAL_SHAPE: &str = "\
name = \"vm1\"
disk = 'C:/vms/vm1/disk.qcow2'
extra_args = [\"-L\", \"C:/engines/e/share/qemu\"]
[display]
resolution = \"1920x1080\"
borderless = false
[gpu]
[audio]
enabled = true
[network]
enabled = true
mac = \"52:54:00:aa:bb:cc\"
[logs]
enabled = false
[q35]
cpu_model = \"Skylake-Client-noTSX-IBRS\"
";
        let config = CtlVmConfig::parse(REAL_SHAPE).expect("the tool's real shape parses");
        assert_eq!(config.audio(), Some(true));
        assert_eq!(config.gpu(), None, "an empty [gpu] table selects nothing");
        assert_eq!(
            config.extra_args_text().as_deref(),
            Some("-L C:/engines/e/share/qemu")
        );
        // The table shapes survive a write round trip like every other key.
        let written = config.to_toml_string().expect("model serializes");
        assert_eq!(CtlVmConfig::parse(&written).expect("reparses"), config);
    }

    #[test]
    fn unknown_fields_survive_a_write_round_trip() {
        let config = CtlVmConfig::parse(FIXTURE).expect("fixture parses");
        assert_eq!(
            config.extra.get("future_key"),
            Some(&toml::Value::String(String::from("kept")))
        );
        let written = config.to_toml_string().expect("model serializes");
        assert!(written.contains("future_key = \"kept\""), "{written}");
        assert!(written.contains("vendor_key = \"kept too\""), "{written}");
        let reparsed = CtlVmConfig::parse(&written).expect("round trip parses");
        assert_eq!(reparsed, config);
    }

    #[test]
    fn reordering_keys_never_changes_what_a_fact_reads() {
        let reordered = "\
[display]
count = 2
resolution = \"1920x1080\"
cpus = 8
[network]
mac = \"52:54:00:aa:bb:cc\"
count = 99
";
        let config = CtlVmConfig::parse(reordered).expect("parses");
        // `count` under [network] is not the display count.
        assert_eq!(config.displays(), 2);
        // `cpus` under [display] is not the sizing fact.
        assert_eq!(config.cpus(), None);
    }

    #[test]
    fn extra_args_reads_both_the_array_and_the_legacy_string() {
        let array = CtlVmConfig::parse("extra_args = [\"-L\", \"C:/x y/qemu\"]\n").expect("array");
        assert_eq!(array.extra_arg_tokens(), ["-L", "C:/x y/qemu"]);
        let text = CtlVmConfig::parse("extra_args = \"-L \\\"C:/x y/qemu\\\"\"\n").expect("string");
        assert_eq!(text.extra_arg_tokens(), ["-L", "C:/x y/qemu"]);
    }

    #[test]
    fn legacy_extra_args_string_is_split_with_shell_escaping() {
        // The older string shape was written by `args::join_args`, which
        // escapes backslashes and quotes; the tool grammar read those
        // escapes literally and doubled every backslash.
        let config = CtlVmConfig::parse(
            r#"extra_args = '-L "C:\\Reims Studio\\engines\\win64\\share\\qemu" -incoming defer'"#,
        )
        .expect("legacy string");
        assert_eq!(
            config.extra_arg_tokens(),
            [
                "-L",
                r"C:\Reims Studio\engines\win64\share\qemu",
                "-incoming",
                "defer"
            ]
        );
    }

    #[test]
    fn usb_section_reads_rows_ids_mixed_arrays_and_one_table() {
        let rows = CtlVmConfig::parse("[[usb]]\nvid = \"1234\"\npid = \"5678\"\n").expect("rows");
        assert_eq!(
            rows.usb_ids(),
            [String::from("1234:5678")].into_iter().collect()
        );
        let ids = CtlVmConfig::parse("usb = [\"ABCD:EF01\"]\n").expect("ids");
        assert_eq!(
            ids.usb_ids(),
            [String::from("abcd:ef01")].into_iter().collect()
        );
        // A mixed array used to fail the whole document: the rows-only and
        // ids-only variants both rejected it, so the file read as
        // unparsable and every start re-registered.
        let mixed =
            CtlVmConfig::parse("usb = [{ vid = \"1234\", pid = \"5678\" }, \"abcd:ef01\"]\n")
                .expect("mixed array");
        assert_eq!(
            mixed.usb_ids(),
            [String::from("1234:5678"), String::from("abcd:ef01")]
                .into_iter()
                .collect()
        );
        let table = CtlVmConfig::parse("[usb]\nid = \"9999:8888\"\n").expect("one table");
        assert_eq!(
            table.usb_ids(),
            [String::from("9999:8888")].into_iter().collect()
        );
    }

    #[test]
    fn usb_rows_read_every_recognized_spelling() {
        let mut row = CtlUsbRow {
            id: Some(CtlScalar::Text(String::from("ABCD:EF01"))),
            ..CtlUsbRow::default()
        };
        assert_eq!(row.canonical_id().as_deref(), Some("abcd:ef01"));
        row.id = None;
        row.vendor_id = Some(CtlScalar::Integer(0x1234));
        row.product_id = Some(CtlScalar::Text(String::from("5678")));
        assert_eq!(row.canonical_id().as_deref(), Some("1234:5678"));
    }

    #[test]
    fn path_mentions_follow_the_host_case_rules() {
        // Windows paths are case-insensitive, Linux paths are not: a
        // registration with the wrong case is the same path only on a
        // case-insensitive host, while separator differences are
        // normalized on both.
        let registered =
            CtlVmConfig::parse(r"disk = 'C:\Users\Alice\ReimsStudio\vms\vm1\disk.qcow2'")
                .expect("registration text parses");
        let actual = "C:/Users/Alice/ReimsStudio/vms/vm1/disk.qcow2";
        assert!(registered.mentions_path(actual, false));
        assert!(registered.mentions_path(actual, true));
        assert!(registered.mentions_path(&actual.to_lowercase(), true));
        assert!(!registered.mentions_path(&actual.to_lowercase(), false));
        assert!(!registered.mentions_path("C:/Other/vm1/disk.qcow2", true));
        assert!(!registered.mentions_path("C:/Other/vm1/disk.qcow2", false));
    }

    #[test]
    fn malformed_text_is_an_error_and_missing_keys_still_parse() {
        assert!(CtlVmConfig::parse("name = [").is_err());
        let empty = CtlVmConfig::parse("").expect("empty document parses");
        assert_eq!(empty.displays(), 1);
        assert_eq!(empty.memory_mib(), None);
        assert_eq!(empty.extra_args_text(), None);
        assert!(!empty.installer_attached());
        let legacy = CtlVmConfig::parse("extra_args = [\"-L\", \"C:/x\"]\n").expect("legacy");
        assert!(matches!(legacy.extra_args, Some(CtlExtraArgs::List(_))));
    }
}
