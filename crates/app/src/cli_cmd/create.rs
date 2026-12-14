//! `vm create` / `vm import`: headless VM creation reusing the wizard's
//! creation job, installer preparation and `reims-ctl` registration.
//!
//! The parsers are pure (tokens in, typed args or a usage error out); the
//! outcome functions then run the shared chain — engine preflight, config
//! validation, `create_vm`, host settings, installer/disk import and
//! registration — with the creation step injected so tests can drive the
//! chain without the embedded guest binaries a release build carries.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};

use reims_core::prelude::{DiskBus, GraphicsMode, Resolution, Validate, VmConfig};
use reims_engine_mgr::{Tool, engine_dir, tool};
use serde_json::{Value, json};

use super::{CmdOutcome, Flags, settings};

pub(crate) const CREATE_USAGE: &str = "\
usage: vm create <name> [--cpus N] [--memory SIZE] [--disk-size SIZE] \
[--resolution WxH] [--displays 1..4] [--graphics reims|svga-safe] \
[--disk-controller nvme|ahci] [--audio|--no-audio] [--macos-version X.Y] \
[--installer-kind online|offline] [--installer <path>] [--skip-installer] \
[--forward-ssh] [--forward-smb] [--forward-screen-sharing] [--gpu VID:DID] [--start]";

pub(crate) const IMPORT_USAGE: &str = "\
usage: vm import <name> --disk <path> [--cpus N] [--memory SIZE] \
[--resolution WxH] [--displays 1..4] [--graphics reims|svga-safe] \
[--disk-controller nvme|ahci] [--audio|--no-audio] \
[--forward-ssh] [--forward-smb] [--forward-screen-sharing] [--gpu VID:DID] [--start]";

pub(crate) const SET_USAGE: &str = "\
usage: vm set [--vm <name>] [--cpus N] [--memory SIZE] [--resolution WxH] \
[--displays 1..4] [--graphics reims|svga-safe] [--disk-controller nvme|ahci] \
[--audio|--no-audio]  (at least one field is required)";

const GIB_BYTES: u64 = 1024 * 1024 * 1024;
/// macOS version the wizard seeds; the CLI default for `--macos-version`.
const DEFAULT_MACOS_VERSION: &str = "26.4";

// ---------------------------------------------------------------------
// Pure flag scanning shared by create/import/set
// ---------------------------------------------------------------------

/// One token sweep over a command's trailing arguments: valued flags
/// (`--flag value` or `--flag=value`), boolean flags, and positionals,
/// each accepted anywhere in the list. Unknown flags, a flag spelling
/// that takes no value but got one, and a missing value are usage
/// errors; duplicate valued flags keep every occurrence so the caller
/// applies last-wins.
#[derive(Debug, Default)]
struct Scan {
    positionals: Vec<String>,
    valued: Vec<(&'static str, String)>,
    booleans: Vec<&'static str>,
}

impl Scan {
    fn last(&self, flag: &str) -> Option<&str> {
        self.valued
            .iter()
            .rev()
            .find(|(name, _)| *name == flag)
            .map(|(_, value)| value.as_str())
    }

    fn has_bool(&self, flag: &str) -> bool {
        self.booleans.contains(&flag)
    }
}

fn scan_flags(
    args: &[String],
    valued: &[&'static str],
    booleans: &[&'static str],
) -> Result<Scan, String> {
    let mut scan = Scan::default();
    let mut index = 0;
    while index < args.len() {
        let token = args[index].as_str();
        index += 1;
        if token == "--" {
            scan.positionals.extend(args[index..].iter().cloned());
            break;
        }
        let Some(rest) = token.strip_prefix("--") else {
            if token.starts_with('-') && token.len() > 1 {
                return Err(format!("unknown flag '{token}'"));
            }
            scan.positionals.push(token.to_owned());
            continue;
        };
        let (name, inline) = match rest.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (rest, None),
        };
        let flag = format!("--{name}");
        if booleans.contains(&flag.as_str()) {
            if inline.is_some() {
                return Err(format!("{flag} takes no value"));
            }
            scan.booleans.push(leak_flag(&flag, booleans));
        } else if valued.contains(&flag.as_str()) {
            let value = match inline {
                Some(value) if !value.is_empty() => value.to_owned(),
                Some(_) => return Err(format!("missing value for {flag}")),
                None => {
                    let next = args.get(index);
                    match next {
                        Some(next) if !next.starts_with("--") => {
                            index += 1;
                            next.clone()
                        }
                        _ => return Err(format!("missing value for {flag}")),
                    }
                }
            };
            scan.valued.push((leak_flag(&flag, valued), value));
        } else {
            return Err(format!("unknown flag '{flag}'"));
        }
    }
    Ok(scan)
}

/// The canonical static spelling of a matched flag from the caller's
/// allow-list (the scanned string is a fresh `String`, the list entry
/// is the `'static` one).
fn leak_flag<'a>(flag: &str, allowed: &[&'a str]) -> &'a str {
    allowed
        .iter()
        .find(|candidate| **candidate == flag)
        .copied()
        .unwrap_or_default()
}

/// `--audio` together with `--no-audio` is a conflict, not last-wins:
/// the pair names two opposite states in one invocation.
fn scan_audio(scan: &Scan) -> Result<Option<bool>, String> {
    match (scan.has_bool("--audio"), scan.has_bool("--no-audio")) {
        (true, true) => Err(String::from("--audio conflicts with --no-audio")),
        (true, false) => Ok(Some(true)),
        (false, true) => Ok(Some(false)),
        (false, false) => Ok(None),
    }
}

/// The single VM name for a command: the positional when given, else the
/// `--vm` flag; both together must agree. The result is a safe folder
/// name (a `--vm` value was already validated by `parse_cli`; a
/// positional is validated here).
pub(crate) fn resolve_name(
    positional: Option<String>,
    flag_vm: Option<&str>,
    usage: &str,
) -> Result<String, String> {
    let name = match (positional, flag_vm) {
        (Some(positional), Some(flag)) if positional != flag => {
            return Err(format!(
                "conflicting VM names '{positional}' and --vm '{flag}'\n{usage}"
            ));
        }
        (Some(name), _) => name,
        (None, Some(flag)) => flag.to_owned(),
        (None, None) => return Err(format!("missing VM name\n{usage}")),
    };
    if !reims_core::contracts::is_safe_name(&name) {
        return Err(format!(
            "unsafe VM name '{name}': must be a safe single folder name\n{usage}"
        ));
    }
    Ok(name)
}

fn scan_name(scan: &Scan, usage: &str) -> Result<Option<String>, String> {
    match scan.positionals.len() {
        0 => Ok(None),
        1 => {
            let name = scan.positionals[0].trim().to_owned();
            if !reims_core::contracts::is_safe_name(&name) {
                return Err(format!(
                    "unsafe VM name '{name}': must be a safe single folder name\n{usage}"
                ));
            }
            Ok(Some(name))
        }
        _ => Err(format!(
            "unexpected argument '{}'\n{usage}",
            scan.positionals[1]
        )),
    }
}

// ---------------------------------------------------------------------
// Value parsers (pure)
// ---------------------------------------------------------------------

/// Splits a size token into its digits and upper-cased suffix.
fn split_size(value: &str) -> Result<(u64, String), String> {
    let trimmed = value.trim();
    let digit_len = trimmed.chars().take_while(char::is_ascii_digit).count();
    if digit_len == 0 {
        return Err(format!("invalid size '{value}'"));
    }
    let digits: u64 = trimmed[..digit_len]
        .parse()
        .map_err(|_| format!("size '{value}' is out of range"))?;
    Ok((digits, trimmed[digit_len..].trim().to_ascii_uppercase()))
}

/// Memory size to MiB: a plain number is MiB, `M`/`MB`/`MiB` likewise,
/// `G`/`GB`/`GiB` and `T`/… scale up. Overflow and fractional suffixes
/// (`K`) are errors, never truncations.
pub(crate) fn parse_memory_mib(value: &str) -> Result<u64, String> {
    let (digits, suffix) = split_size(value)?;
    let multiplier = match suffix.as_str() {
        "" | "M" | "MB" | "MIB" => 1_u64,
        "G" | "GB" | "GIB" => 1024,
        "T" | "TB" | "TIB" => 1024 * 1024,
        _ => {
            return Err(format!(
                "invalid memory size '{value}' (expected e.g. 8G, 8192M or 8192)"
            ));
        }
    };
    digits
        .checked_mul(multiplier)
        .ok_or_else(|| format!("memory size '{value}' is out of range"))
}

/// Disk size to GiB: a plain number and `G`… are GiB, `M`… is MiB
/// (rounded up to whole GiB), `T`… scales up.
pub(crate) fn parse_disk_size_gib(value: &str) -> Result<u64, String> {
    let (digits, suffix) = split_size(value)?;
    match suffix.as_str() {
        "" | "G" | "GB" | "GIB" => Ok(digits),
        "M" | "MB" | "MIB" => Ok(digits.div_ceil(1024)),
        "T" | "TB" | "TIB" => digits
            .checked_mul(1024)
            .ok_or_else(|| format!("disk size '{value}' is out of range")),
        _ => Err(format!(
            "invalid disk size '{value}' (expected e.g. 128G or 131072M)"
        )),
    }
}

pub(crate) fn parse_cpus(value: &str) -> Result<u32, String> {
    value
        .trim()
        .parse()
        .map_err(|_| format!("invalid --cpus value '{value}'"))
}

pub(crate) fn parse_displays(value: &str) -> Result<u32, String> {
    value
        .trim()
        .parse()
        .map_err(|_| format!("invalid --displays value '{value}'"))
}

/// `WIDTHxHEIGHT` (either `x` case); range checks belong to the
/// contract validation, which also judges the Safe-Mode cap.
pub(crate) fn parse_resolution(value: &str) -> Result<Resolution, String> {
    let invalid = || format!("invalid resolution '{value}' (expected WxH, e.g. 1920x1080)");
    let (width, height) = value.trim().split_once(['x', 'X']).ok_or_else(invalid)?;
    Ok(Resolution {
        width: width.trim().parse().map_err(|_| invalid())?,
        height: height.trim().parse().map_err(|_| invalid())?,
    })
}

/// Graphics spellings: the launcher words (`reims`, `svga-safe`) and the
/// `reims-ctl` values (`reims-vgpu`, `vmware-svga`) name the same modes.
pub(crate) fn parse_graphics(value: &str) -> Result<GraphicsMode, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "reims" | "reims-vgpu" | "vgpu" => Ok(GraphicsMode::Reims),
        "svga-safe" | "svga_safe" | "svga" | "vmware-svga" => Ok(GraphicsMode::SvgaSafe),
        _ => Err(format!(
            "invalid --graphics value '{value}' (expected reims or svga-safe)"
        )),
    }
}

/// Disk-controller spellings: `nvme` and the ctl word `ahci` (the stored
/// `sata_legacy` spelling is accepted too).
pub(crate) fn parse_disk_bus(value: &str) -> Result<DiskBus, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "nvme" => Ok(DiskBus::Nvme),
        "ahci" | "sata_legacy" | "sata-legacy" | "sata" => Ok(DiskBus::SataLegacy),
        _ => Err(format!(
            "invalid --disk-controller value '{value}' (expected nvme or ahci)"
        )),
    }
}

/// A `VID:DID` GPU selection: four hex digits per half (settings'
/// `gpu_select` spelling), normalized to lowercase.
pub(crate) fn parse_gpu(value: &str) -> Result<String, String> {
    let invalid = || format!("invalid --gpu value '{value}' (expected VID:DID, e.g. 10de:2204)");
    let (vid, did) = value.trim().split_once(':').ok_or_else(invalid)?;
    let hex4 = |part: &str| part.len() == 4 && part.chars().all(|c| c.is_ascii_hexdigit());
    if !hex4(vid) || !hex4(did) {
        return Err(invalid());
    }
    Ok(format!(
        "{}:{}",
        vid.to_ascii_lowercase(),
        did.to_ascii_lowercase()
    ))
}

/// A `X.Y` macOS version (an optional `macos` prefix is forgiven).
pub(crate) fn parse_macos_version(value: &str) -> Result<String, String> {
    let invalid = || format!("invalid --macos-version '{value}' (expected X.Y, e.g. 26.4)");
    let trimmed = value.trim();
    let version = trimmed
        .strip_prefix("macOS")
        .or_else(|| trimmed.strip_prefix("macos"))
        .unwrap_or(trimmed)
        .trim();
    let mut parts = version.split('.');
    let major = parts.next().ok_or_else(invalid)?;
    let minor = parts.next();
    if parts.next().is_some() {
        return Err(invalid());
    }
    let numeric = |part: &str| !part.is_empty() && part.parse::<u32>().is_ok();
    if !numeric(major) || minor.is_some_and(|part| !numeric(part)) {
        return Err(invalid());
    }
    Ok(version.to_owned())
}

// ---------------------------------------------------------------------
// Argument sets
// ---------------------------------------------------------------------

/// How the installer image for a fresh VM is obtained.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InstallerPlan {
    /// No installer attached (existing installations only).
    Skip,
    /// Apple's newest recovery image, downloaded by `reims-util`.
    Online,
    /// One exact release, downloaded by `reims-util`.
    Offline,
    /// An image the user already has, at this path.
    Custom(PathBuf),
}

impl InstallerPlan {
    fn kind_label(&self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::Online => "online",
            Self::Offline => "offline",
            Self::Custom(_) => "custom",
        }
    }

    fn is_offline(&self) -> bool {
        matches!(self, Self::Offline)
    }
}

/// Parsed `vm create` arguments (name still to be merged with `--vm`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CreateArgs {
    pub(crate) name: Option<String>,
    pub(crate) cpus: Option<u32>,
    pub(crate) memory_mib: Option<u64>,
    pub(crate) disk_size_gib: Option<u64>,
    pub(crate) resolution: Option<Resolution>,
    pub(crate) displays: Option<u32>,
    pub(crate) graphics: Option<GraphicsMode>,
    pub(crate) disk_bus: Option<DiskBus>,
    pub(crate) audio: Option<bool>,
    pub(crate) macos_version: Option<String>,
    pub(crate) installer_plan: InstallerPlan,
    pub(crate) forward_ssh: bool,
    pub(crate) forward_smb: bool,
    pub(crate) forward_screen_sharing: bool,
    pub(crate) gpu: Option<String>,
    pub(crate) start: bool,
}

/// Parsed `vm import` arguments (no disk sizing, no installer source).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ImportArgs {
    pub(crate) name: Option<String>,
    pub(crate) disk: Option<PathBuf>,
    pub(crate) cpus: Option<u32>,
    pub(crate) memory_mib: Option<u64>,
    pub(crate) resolution: Option<Resolution>,
    pub(crate) displays: Option<u32>,
    pub(crate) graphics: Option<GraphicsMode>,
    pub(crate) disk_bus: Option<DiskBus>,
    pub(crate) audio: Option<bool>,
    pub(crate) forward_ssh: bool,
    pub(crate) forward_smb: bool,
    pub(crate) forward_screen_sharing: bool,
    pub(crate) gpu: Option<String>,
    pub(crate) start: bool,
}

/// Parsed `vm set` arguments: every present field is a change request.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SetArgs {
    pub(crate) name: Option<String>,
    pub(crate) cpus: Option<u32>,
    pub(crate) memory_mib: Option<u64>,
    pub(crate) resolution: Option<Resolution>,
    pub(crate) displays: Option<u32>,
    pub(crate) graphics: Option<GraphicsMode>,
    pub(crate) disk_bus: Option<DiskBus>,
    pub(crate) audio: Option<bool>,
}

impl SetArgs {
    /// Whether any settable field was named (a bare `vm set` is usage).
    pub(crate) fn has_any_field(&self) -> bool {
        self.cpus.is_some()
            || self.memory_mib.is_some()
            || self.resolution.is_some()
            || self.displays.is_some()
            || self.graphics.is_some()
            || self.disk_bus.is_some()
            || self.audio.is_some()
    }

    /// Whether the request changes anything beside the resolution (the
    /// one field a suspended VM may take, on resume).
    pub(crate) fn has_non_resolution_field(&self) -> bool {
        self.cpus.is_some()
            || self.memory_mib.is_some()
            || self.displays.is_some()
            || self.graphics.is_some()
            || self.disk_bus.is_some()
            || self.audio.is_some()
    }
}

impl CreateArgs {
    fn sizing_flags(&self) -> SizingFlags {
        SizingFlags {
            cpus: self.cpus,
            memory_mib: self.memory_mib,
            resolution: self.resolution,
            displays: self.displays,
            graphics: self.graphics,
            disk_bus: self.disk_bus,
            audio: self.audio,
            gpu: None,
        }
    }
}

impl ImportArgs {
    fn sizing_flags(&self) -> SizingFlags {
        SizingFlags {
            cpus: self.cpus,
            memory_mib: self.memory_mib,
            resolution: self.resolution,
            displays: self.displays,
            graphics: self.graphics,
            disk_bus: self.disk_bus,
            audio: self.audio,
            gpu: None,
        }
    }
}

const SIZING_VALUED: &[&str] = &[
    "--cpus",
    "--memory",
    "--resolution",
    "--displays",
    "--graphics",
    "--disk-controller",
    "--gpu",
];
const FORWARD_BOOLS: &[&str] = &["--forward-ssh", "--forward-smb", "--forward-screen-sharing"];

/// The sizing fields shared by create/import/set, as explicitly given
/// (`None` = not named on the command line).
#[derive(Debug, Clone, Default, PartialEq)]
struct SizingFlags {
    cpus: Option<u32>,
    memory_mib: Option<u64>,
    resolution: Option<Resolution>,
    displays: Option<u32>,
    graphics: Option<GraphicsMode>,
    disk_bus: Option<DiskBus>,
    audio: Option<bool>,
    gpu: Option<String>,
}

fn parse_sizing(scan: &Scan) -> Result<SizingFlags, String> {
    Ok(SizingFlags {
        cpus: scan.last("--cpus").map(parse_cpus).transpose()?,
        memory_mib: scan.last("--memory").map(parse_memory_mib).transpose()?,
        resolution: scan
            .last("--resolution")
            .map(parse_resolution)
            .transpose()?,
        displays: scan.last("--displays").map(parse_displays).transpose()?,
        graphics: scan.last("--graphics").map(parse_graphics).transpose()?,
        disk_bus: scan
            .last("--disk-controller")
            .map(parse_disk_bus)
            .transpose()?,
        audio: scan_audio(scan)?,
        gpu: scan.last("--gpu").map(parse_gpu).transpose()?,
    })
}

/// Parses `vm create` trailing arguments. Pure: installer-plan conflicts
/// are judged here too, so a rejected line is a usage error before any
/// settings/engine probe runs.
pub(crate) fn parse_create_args(args: &[String]) -> Result<CreateArgs, String> {
    let mut valued: Vec<&str> = SIZING_VALUED.to_vec();
    valued.extend([
        "--disk-size",
        "--macos-version",
        "--installer-kind",
        "--installer",
    ]);
    let mut booleans: Vec<&str> = FORWARD_BOOLS.to_vec();
    booleans.extend(["--audio", "--no-audio", "--skip-installer", "--start"]);
    let scan = scan_flags(args, &valued, &booleans).map_err(|e| format!("{e}\n{CREATE_USAGE}"))?;
    let SizingFlags {
        cpus,
        memory_mib,
        resolution,
        displays,
        graphics,
        disk_bus,
        audio,
        gpu,
    } = parse_sizing(&scan).map_err(|e| format!("{e}\n{CREATE_USAGE}"))?;
    let skip = scan.has_bool("--skip-installer");
    let installer = scan.last("--installer").map(PathBuf::from);
    let kind_word = scan.last("--installer-kind");
    let kind = match kind_word {
        None => None,
        Some("online") | Some("Online") => Some("online"),
        Some("offline") | Some("Offline") => Some("offline"),
        Some("custom") | Some("Custom") => Some("custom"),
        Some(other) => {
            return Err(format!(
                "invalid --installer-kind '{other}' (expected online or offline)\n{CREATE_USAGE}"
            ));
        }
    };
    let plan = match (skip, installer, kind) {
        (true, Some(_), _) => {
            return Err(format!(
                "--skip-installer conflicts with --installer\n{CREATE_USAGE}"
            ));
        }
        (true, _, Some(_)) => {
            return Err(format!(
                "--skip-installer conflicts with --installer-kind\n{CREATE_USAGE}"
            ));
        }
        (true, None, None) => InstallerPlan::Skip,
        (false, Some(path), None) => InstallerPlan::Custom(path),
        (false, Some(path), Some("custom")) => InstallerPlan::Custom(path),
        (false, Some(_), Some(_)) => {
            return Err(format!(
                "--installer conflicts with --installer-kind online|offline (a path is the custom installer)\n{CREATE_USAGE}"
            ));
        }
        (false, None, Some("custom")) => {
            return Err(format!(
                "--installer-kind custom requires --installer <path>\n{CREATE_USAGE}"
            ));
        }
        (false, None, Some("offline")) => InstallerPlan::Offline,
        (false, None, Some(_)) | (false, None, None) => InstallerPlan::Online,
    };
    Ok(CreateArgs {
        name: scan_name(&scan, CREATE_USAGE)?,
        cpus,
        memory_mib,
        disk_size_gib: scan
            .last("--disk-size")
            .map(parse_disk_size_gib)
            .transpose()
            .map_err(|e| format!("{e}\n{CREATE_USAGE}"))?,
        resolution,
        displays,
        graphics,
        disk_bus,
        audio,
        macos_version: scan
            .last("--macos-version")
            .map(parse_macos_version)
            .transpose()
            .map_err(|e| format!("{e}\n{CREATE_USAGE}"))?,
        installer_plan: plan,
        forward_ssh: scan.has_bool("--forward-ssh"),
        forward_smb: scan.has_bool("--forward-smb"),
        forward_screen_sharing: scan.has_bool("--forward-screen-sharing"),
        gpu,
        start: scan.has_bool("--start"),
    })
}

/// Parses `vm import` trailing arguments. Sizing/installer flags that
/// belong to `create` are unknown here and usage-error.
pub(crate) fn parse_import_args(args: &[String]) -> Result<ImportArgs, String> {
    let mut valued: Vec<&str> = SIZING_VALUED.to_vec();
    valued.push("--disk");
    let mut booleans: Vec<&str> = FORWARD_BOOLS.to_vec();
    booleans.extend(["--audio", "--no-audio", "--start"]);
    let scan = scan_flags(args, &valued, &booleans).map_err(|e| format!("{e}\n{IMPORT_USAGE}"))?;
    let SizingFlags {
        cpus,
        memory_mib,
        resolution,
        displays,
        graphics,
        disk_bus,
        audio,
        gpu,
    } = parse_sizing(&scan).map_err(|e| format!("{e}\n{IMPORT_USAGE}"))?;
    Ok(ImportArgs {
        name: scan_name(&scan, IMPORT_USAGE)?,
        disk: scan.last("--disk").map(PathBuf::from),
        cpus,
        memory_mib,
        resolution,
        displays,
        graphics,
        disk_bus,
        audio,
        forward_ssh: scan.has_bool("--forward-ssh"),
        forward_smb: scan.has_bool("--forward-smb"),
        forward_screen_sharing: scan.has_bool("--forward-screen-sharing"),
        gpu,
        start: scan.has_bool("--start"),
    })
}

/// Parses `vm set` trailing arguments.
pub(crate) fn parse_set_args(args: &[String]) -> Result<SetArgs, String> {
    let valued: Vec<&str> = SIZING_VALUED
        .iter()
        .filter(|flag| **flag != "--gpu")
        .copied()
        .collect();
    let booleans = ["--audio", "--no-audio"];
    let scan = scan_flags(args, &valued, &booleans).map_err(|e| format!("{e}\n{SET_USAGE}"))?;
    let SizingFlags {
        cpus,
        memory_mib,
        resolution,
        displays,
        graphics,
        disk_bus,
        audio,
        ..
    } = parse_sizing(&scan).map_err(|e| format!("{e}\n{SET_USAGE}"))?;
    Ok(SetArgs {
        name: scan_name(&scan, SET_USAGE)?,
        cpus,
        memory_mib,
        resolution,
        displays,
        graphics,
        disk_bus,
        audio,
    })
}

// ---------------------------------------------------------------------
// Host defaults (over the wizard's pure bounds)
// ---------------------------------------------------------------------

/// Host-derived defaults for a new VM: the wizard slider bounds at the
/// host's current samples, plus the sampled free space for the
/// disk-space warning.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HostDefaults {
    pub(crate) ram: crate::ui::screens::setup::configure::RamBounds,
    pub(crate) cpus: crate::ui::screens::setup::configure::CpuBounds,
    pub(crate) disk_size_gib: u64,
    pub(crate) free_bytes: Option<u64>,
}

/// Pure defaults-table derivation: RAM available−2048 (floored),
/// recommended 8192 or 3/4 of available; vCPUs 1..logical (fallback 4),
/// recommended physical clamped 1..8; disk 128 GiB (the slider's
/// recommendation at the sampled free space, CLI-unclamped above it).
pub(crate) fn host_defaults_from(
    available_mib: u64,
    logical_cpus: usize,
    physical_cpus: usize,
    free_bytes: Option<u64>,
) -> HostDefaults {
    use crate::ui::screens::setup::configure::{cpu_bounds, disk_slider_bounds, ram_bounds};
    let free_gib = free_bytes.and_then(|bytes| (bytes > 0).then(|| bytes.div_ceil(GIB_BYTES)));
    HostDefaults {
        ram: ram_bounds(available_mib),
        cpus: cpu_bounds(logical_cpus, physical_cpus),
        disk_size_gib: disk_slider_bounds(free_gib).recommended_gib,
        free_bytes,
    }
}

/// The live host defaults for `root`'s volume.
pub(crate) fn host_defaults(root: &Path) -> HostDefaults {
    let logical = std::thread::available_parallelism().map_or(0, |n| n.get());
    host_defaults_from(
        reims_platform::available_memory_mib(),
        logical,
        logical,
        reims_platform::free_bytes_at(root),
    )
}

/// Sizing after explicit values overlay the host defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResolvedSizing {
    ram_mib: u64,
    vcpus: u32,
    disk_size_gib: u64,
    resolution: Resolution,
    /// Whether `--resolution` was named: an explicit size is exact and
    /// turns the wizard's auto-resolution preset off.
    resolution_explicit: bool,
    displays: u32,
    graphics: GraphicsMode,
    disk_bus: DiskBus,
    audio: bool,
}

fn resolve_sizing(
    explicit: &SizingFlags,
    disk_size_gib: Option<u64>,
    defaults: &HostDefaults,
) -> ResolvedSizing {
    ResolvedSizing {
        ram_mib: explicit.memory_mib.unwrap_or(defaults.ram.recommended_mib),
        vcpus: explicit
            .cpus
            .unwrap_or_else(|| u32::try_from(defaults.cpus.recommended_cpus).unwrap_or(u32::MAX)),
        disk_size_gib: disk_size_gib.unwrap_or(defaults.disk_size_gib),
        resolution: explicit.resolution.unwrap_or_default(),
        resolution_explicit: explicit.resolution.is_some(),
        displays: explicit.displays.unwrap_or(1),
        graphics: explicit.graphics.unwrap_or(GraphicsMode::Reims),
        disk_bus: explicit.disk_bus.unwrap_or(DiskBus::Nvme),
        audio: explicit.audio.unwrap_or(true),
    }
}

/// Contract validation of one resolved sizing (the usage-error gate).
fn validate_sizing(name: &str, sizing: &ResolvedSizing) -> Result<(), String> {
    let mut config = VmConfig::new(name.to_owned());
    config.ram_mib = sizing.ram_mib;
    config.vcpus = sizing.vcpus;
    config.disk_size_gib = sizing.disk_size_gib;
    config.resolution = sizing.resolution;
    config.displays = sizing.displays;
    config.graphics = sizing.graphics;
    config.disk_bus = sizing.disk_bus;
    config.audio = sizing.audio;
    config.validate().map_err(|error| error.to_string())
}

/// An explicit value above the host limit is an operational failure
/// (exit 1) naming both sides, never a silent clamp.
fn host_limit_failure(
    memory_mib: Option<u64>,
    cpus: Option<u32>,
    defaults: &HostDefaults,
) -> Option<CmdOutcome> {
    if let Some(requested) = memory_mib
        && requested > defaults.ram.max_mib
    {
        let message = format!(
            "requested memory {requested} MiB exceeds the host limit {} MiB",
            defaults.ram.max_mib
        );
        return Some(CmdOutcome::fail_with(
            json!({
                "error": message,
                "field": "memory",
                "requested": requested,
                "requested_mib": requested,
                "available": defaults.ram.max_mib,
                "available_mib": defaults.ram.max_mib,
            }),
            message,
        ));
    }
    if let Some(requested) = cpus
        && usize::try_from(requested).unwrap_or(usize::MAX) > defaults.cpus.logical
    {
        let message = format!(
            "requested cpus {requested} exceeds the host logical cpu count {}",
            defaults.cpus.logical
        );
        return Some(CmdOutcome::fail_with(
            json!({
                "error": message,
                "field": "cpus",
                "requested": requested,
                "available": defaults.cpus.logical,
            }),
            message,
        ));
    }
    None
}

/// The soft disk-space warning: a thin qcow2 needs little host space up
/// front, so exceeding free space warns but never blocks.
fn disk_space_warning(sizing: &ResolvedSizing, defaults: &HostDefaults) -> Option<String> {
    let free = defaults.free_bytes?;
    let wanted = sizing.disk_size_gib.checked_mul(GIB_BYTES)?;
    (wanted > free).then(|| {
        format!(
            "disk size {} GiB exceeds free space {} GiB (thin disk; it grows on demand)",
            sizing.disk_size_gib,
            free.div_ceil(GIB_BYTES)
        )
    })
}

// ---------------------------------------------------------------------
// Engine preflight and job building
// ---------------------------------------------------------------------

struct EnginePreflight {
    settings: reims_core::prelude::Settings,
    engines: Vec<reims_core::prelude::EngineRelease>,
    engine_id: String,
}

/// Resolves one engine tool inside its bundle: `(portable root, engine
/// id, tool) -> path`. The production resolver is the bundle layout
/// ([`bundle_tool`]); tests substitute script shims through it (the
/// `CloneIo` pattern from `vm_clone.rs`, the `&dyn Fn` probe pattern
/// from `vm_set_outcome_inner`).
type ToolResolver<'a> = dyn Fn(&Path, &str, Tool) -> PathBuf + 'a;

/// How an imported VM registers with `reims-ctl`:
/// `(root, name, engine_id, offline, gpu_select) -> ()`. The
/// production implementation is [`register_vm`].
type RegisterVm<'a> = dyn Fn(&Path, &str, &str, bool, &str) -> Result<(), String> + 'a;

/// The production [`ToolResolver`]: the tool's path inside the installed
/// bundle (`bin/qemu-img.exe` on Windows, `bin/qemu-img` elsewhere).
fn bundle_tool(root: &Path, engine_id: &str, tool_kind: Tool) -> PathBuf {
    tool(root, engine_id, tool_kind)
}

/// The installed engine and its tools, resolved before any folder is
/// created: the settings channel's installed bundle (never a
/// not-yet-unpacked catalog pick), `qemu-img` and `reims-ctl` present,
/// and `reims-util` present or the bundle's firmware fallback files
/// (the shape `provision_vm` accepts for older bundles).
fn preflight_engine(root: &Path) -> Result<EnginePreflight, String> {
    preflight_engine_with(root, &bundle_tool)
}

/// [`preflight_engine`] with the tool resolution injected, so the
/// import happy-path can run against shim tools on every host (a
/// `.cmd` shim can stand in for `qemu-img` once the resolver returns
/// its path, but never for the bundle's `qemu-img.exe` name).
fn preflight_engine_with(
    root: &Path,
    resolve_tool: &ToolResolver<'_>,
) -> Result<EnginePreflight, String> {
    let settings = settings(root)?;
    let engines = crate::catalog::load_channel(root, settings.channel).unwrap_or_default();
    let engine_id = crate::catalog::installed_engine_id(root, settings.channel, &engines)
        .ok_or_else(|| {
            String::from("no installed engine found (open the GUI once or install an engine first)")
        })?;
    let missing =
        |tool_name: &str| format!("engine tool {tool_name} is missing from the installed bundle");
    if !resolve_tool(root, &engine_id, Tool::QemuImg).is_file() {
        return Err(missing("qemu-img"));
    }
    if !resolve_tool(root, &engine_id, Tool::ReimsCtl).is_file() {
        return Err(missing("reims-ctl"));
    }
    if !resolve_tool(root, &engine_id, Tool::ReimsUtil).is_file() {
        let firmware = engine_dir(root, &engine_id).join("firmware");
        if !(firmware.join("OpenCore.qcow2").is_file() && firmware.join("OVMF_VARS.fd").is_file()) {
            return Err(missing("reims-util"));
        }
    }
    Ok(EnginePreflight {
        settings,
        engines,
        engine_id,
    })
}

fn check_engine_supports_macos(preflight: &EnginePreflight, version: &str) -> Result<(), String> {
    if let Some(engine) = preflight
        .engines
        .iter()
        .find(|engine| engine.engine_id == preflight.engine_id)
        && !crate::catalog::supports_macos(engine, version)
    {
        return Err(format!(
            "macOS {version} is not supported by engine {}",
            preflight.engine_id
        ));
    }
    Ok(())
}

/// The creation job for one resolved sizing, with the wizard's first-run
/// preset defaults for the fields the CLI does not expose (the GUI sees
/// the same VM the wizard would have made). `create_vm` re-parses the
/// string fields through `VmForm::config`, so the job and a wizard
/// creation cannot drift.
fn build_create_job(
    root: &Path,
    name: &str,
    sizing: &ResolvedSizing,
    forwards: (bool, bool, bool),
    bridge_port: u16,
    disk_import: Option<PathBuf>,
    engine_id: &str,
) -> crate::VmCreateJob {
    crate::VmCreateJob {
        root: root.to_path_buf(),
        name: name.to_owned(),
        ram: sizing.ram_mib.to_string(),
        vcpus: sizing.vcpus.to_string(),
        disk_size_gib: sizing.disk_size_gib.to_string(),
        resolution: format!("{}x{}", sizing.resolution.width, sizing.resolution.height),
        token: crate::vm::new_bridge_token(),
        bridge_port: bridge_port.to_string(),
        forwards: crate::vm::preset_forwards(forwards.0, forwards.1, forwards.2),
        // Headless creation never asks for bridge networking.
        network: reims_core::contracts::NetworkConfig::nat(),
        auto_guest_setup: true,
        // Headless creation never asks for the unattended install.
        autoinstall: None,
        // ...nor for offline provisioning (the dedicated
        // `vm provision` command stages an image on an existing VM).
        provision: None,
        provision_password: None,
        lock_aspect_ratio: true,
        displays: sizing.displays,
        auto_resolution: !sizing.resolution_explicit,
        borderless: false,
        drop_to_guest: false,
        ime_bridge: false,
        clipboard: reims_core::prelude::ClipboardPolicy::from_legacy_files_enabled(true),
        keymap: reims_core::prelude::KeymapConfig::raw(),
        disk_import,
        audio: sizing.audio,
        graphics: sizing.graphics,
        disk_bus: sizing.disk_bus,
        disk_extended_l2: false,
        disk_cache: reims_core::contracts::DiskCache::Default,
        disk_kind: reims_core::contracts::DiskKind::Image,
        raw_disk_path: None,
        engine_id: engine_id.to_owned(),
        locale: crate::i18n::Locale::ENGLISH,
    }
}

pub(crate) fn graphics_name(graphics: GraphicsMode) -> &'static str {
    match graphics {
        GraphicsMode::Reims => "reims",
        GraphicsMode::SvgaSafe => "svga_safe",
        GraphicsMode::Lavapipe => "lavapipe",
    }
}

pub(crate) fn disk_bus_name(bus: DiskBus) -> &'static str {
    match bus {
        DiskBus::Nvme => "nvme",
        DiskBus::SataLegacy => "sata_legacy",
    }
}

fn sizing_json(sizing: &ResolvedSizing) -> Value {
    json!({
        "ram_mib": sizing.ram_mib,
        "vcpus": sizing.vcpus,
        "disk_size_gib": sizing.disk_size_gib,
        "resolution": format!("{}x{}", sizing.resolution.width, sizing.resolution.height),
        "displays": sizing.displays,
        "graphics": graphics_name(sizing.graphics),
        "disk_bus": disk_bus_name(sizing.disk_bus),
        "audio": sizing.audio,
    })
}

fn stage_failure(
    name: &str,
    stage: &str,
    created: bool,
    registered: bool,
    installer_ready: bool,
    error: String,
    extra: Value,
) -> CmdOutcome {
    let mut data = json!({
        "error": error.clone(),
        "created": created,
        "registered": registered,
        "installer_ready": installer_ready,
        "name": name,
        "stage": stage,
    });
    if let (Value::Object(base), Value::Object(extra)) = (&mut data, extra) {
        base.extend(extra);
    }
    CmdOutcome::fail_with(data, error)
}

fn register_vm(
    root: &Path,
    name: &str,
    engine_id: &str,
    offline: bool,
    gpu_select: &str,
) -> Result<(), String> {
    let config = crate::read_vm_config(root, name).map_err(|error| error.to_string())?;
    crate::actions::CtlClient::at(root.to_path_buf(), engine_id.to_owned())
        .register(&config, offline, gpu_select)
        .map_err(|error| error.to_string())
}

fn start_created_vm(
    root: &Path,
    name: &str,
    engine_id: &str,
    plan: &InstallerPlan,
    gpu_select: &str,
) -> Result<(), String> {
    let installer_kind = match plan {
        InstallerPlan::Offline => crate::InstallerKind::Offline,
        InstallerPlan::Custom(_) => crate::InstallerKind::Custom,
        _ => crate::InstallerKind::Online,
    };
    crate::start_vm_sync(&crate::VmStartJob {
        root: root.to_path_buf(),
        name: name.to_owned(),
        engine_id: engine_id.to_owned(),
        installer_kind,
        gpu_select: gpu_select.to_owned(),
        register: true,
    })
    .map(|_| ())
}

fn prepare_installer(
    root: &Path,
    name: &str,
    engine_id: &str,
    plan: &InstallerPlan,
    macos_version: &str,
) -> Result<(), String> {
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let util = tool(root, engine_id, Tool::ReimsUtil);
    let img = tool(root, engine_id, Tool::QemuImg);
    let done = Arc::new(AtomicU64::new(0));
    let total = Arc::new(AtomicU64::new(0));
    let custom = match plan {
        InstallerPlan::Custom(path) => path.to_string_lossy().into_owned(),
        _ => String::new(),
    };
    let kind = match plan {
        InstallerPlan::Online => crate::InstallerKind::Online,
        InstallerPlan::Offline => crate::InstallerKind::Offline,
        InstallerPlan::Custom(_) => crate::InstallerKind::Custom,
        InstallerPlan::Skip => crate::InstallerKind::Online,
    };
    let installers = root.join("installers");
    let vm_dir = root.join("vms").join(name);
    crate::installer::prepare_installer_sync(crate::installer::InstallerJob {
        util: &util,
        img: &img,
        kind,
        version: &crate::installer::installer_version(macos_version),
        full_version: macos_version,
        custom: &custom,
        installers: &installers,
        vm_dir: &vm_dir,
        done: &done,
        total: &total,
        tr: &tr,
    })
}

// ---------------------------------------------------------------------
// vm create outcome
// ---------------------------------------------------------------------

pub(super) fn vm_create_outcome(root: &Path, args: &[String], flags: &Flags) -> CmdOutcome {
    vm_create_outcome_inner(root, args, flags, host_defaults(root), crate::create_vm)
}

fn vm_create_outcome_inner<F>(
    root: &Path,
    args: &[String],
    flags: &Flags,
    defaults: HostDefaults,
    create: F,
) -> CmdOutcome
where
    F: FnOnce(&crate::VmCreateJob) -> crate::AppResult<VmConfig>,
{
    let parsed = match parse_create_args(args) {
        Ok(parsed) => parsed,
        Err(error) => return CmdOutcome::usage(error),
    };
    let name = match resolve_name(parsed.name.clone(), flags.vm.as_deref(), CREATE_USAGE) {
        Ok(name) => name,
        Err(error) => return CmdOutcome::usage(error),
    };
    let sizing = resolve_sizing(&parsed.sizing_flags(), parsed.disk_size_gib, &defaults);
    if let Err(error) = validate_sizing(&name, &sizing) {
        return CmdOutcome::usage(format!("{error}\n{CREATE_USAGE}"));
    }
    if let Some(failure) = host_limit_failure(parsed.memory_mib, parsed.cpus, &defaults) {
        return failure;
    }
    let vm_dir = root.join("vms").join(&name);
    if vm_dir.exists() {
        let message = format!("a VM named {name} already exists (vms/{name})");
        return CmdOutcome::fail_with(
            json!({ "error": message, "created": false, "name": name }),
            message,
        );
    }
    let preflight = match preflight_engine(root) {
        Ok(preflight) => preflight,
        Err(error) => {
            return stage_failure(&name, "preflight", false, false, false, error, json!({}));
        }
    };
    let macos_version = parsed
        .macos_version
        .clone()
        .unwrap_or_else(|| String::from(DEFAULT_MACOS_VERSION));
    if let Err(error) = check_engine_supports_macos(&preflight, &macos_version) {
        return CmdOutcome::usage(format!("{error}\n{CREATE_USAGE}"));
    }
    let warning = disk_space_warning(&sizing, &defaults);
    let gpu_select = parsed
        .gpu
        .clone()
        .unwrap_or_else(|| preflight.settings.gpu_select.clone());
    let job = build_create_job(
        root,
        &name,
        &sizing,
        (
            parsed.forward_ssh,
            parsed.forward_smb,
            parsed.forward_screen_sharing,
        ),
        preflight.settings.bridge_port,
        None,
        &preflight.engine_id,
    );
    if let Err(error) = create(&job) {
        // `create_vm` writes the skeleton (`vm.toml`, token) before the
        // provisioning steps that can fail; it stays behind for
        // inspection instead of being deleted.
        return stage_failure(
            &name,
            "create",
            vm_dir.join("vm.toml").is_file(),
            false,
            false,
            error.to_string(),
            json!({}),
        );
    }
    let mut warnings: Vec<String> = warning.into_iter().collect();
    if let Err(error) = crate::apply_host_settings_sync(root, &name) {
        warnings.push(format!("host settings were not applied: {error}"));
    }
    let installer_ready = !matches!(parsed.installer_plan, InstallerPlan::Skip);
    if matches!(parsed.installer_plan, InstallerPlan::Skip) {
        if let Err(error) =
            crate::vm::apply_vm_update(root, &name, |config| config.installer_attached = false)
        {
            return stage_failure(&name, "installer", true, false, false, error, json!({}));
        }
    } else {
        match prepare_installer(
            root,
            &name,
            &preflight.engine_id,
            &parsed.installer_plan,
            &macos_version,
        ) {
            Ok(()) => {
                if let Err(error) = crate::vm::apply_vm_update(root, &name, |config| {
                    config.installer_attached = true;
                }) {
                    return stage_failure(&name, "installer", true, false, false, error, json!({}));
                }
            }
            Err(error) => {
                // Never leave a dangling attach flag on a skeleton whose
                // installer image does not exist.
                let _ = crate::vm::apply_vm_update(root, &name, |config| {
                    config.installer_attached = false
                });
                return stage_failure(&name, "installer", true, false, false, error, json!({}));
            }
        }
    }
    if let Err(error) = register_vm(
        root,
        &name,
        &preflight.engine_id,
        parsed.installer_plan.is_offline(),
        &gpu_select,
    ) {
        return stage_failure(
            &name,
            "register",
            true,
            false,
            installer_ready,
            error,
            json!({}),
        );
    }
    let mut started = false;
    if parsed.start {
        match start_created_vm(
            root,
            &name,
            &preflight.engine_id,
            &parsed.installer_plan,
            &gpu_select,
        ) {
            Ok(()) => started = true,
            Err(error) => {
                return stage_failure(
                    &name,
                    "start",
                    true,
                    true,
                    installer_ready,
                    error,
                    json!({ "started": false }),
                );
            }
        }
    }
    let mut data = json!({
        "created": true,
        "name": name,
        "stage": "done",
        "registered": true,
        "installer_ready": installer_ready,
        "installer_kind": parsed.installer_plan.kind_label(),
        "started": started,
        "engine_id": preflight.engine_id,
        "vm_dir": vm_dir.to_string_lossy().into_owned(),
    });
    if let (Value::Object(base), Value::Object(extra)) = (&mut data, sizing_json(&sizing)) {
        base.extend(extra);
    }
    if !warnings.is_empty() {
        data["warnings"] = json!(warnings);
        data["warning"] = json!(warnings.join("; "));
    }
    let human = format!(
        "VM {name} created, registered and {}{}.",
        if installer_ready {
            if matches!(parsed.installer_plan, InstallerPlan::Skip) {
                "no installer attached"
            } else {
                "installer ready"
            }
        } else {
            "no installer attached"
        },
        if started { ", started" } else { "" }
    );
    CmdOutcome::ok(data, human)
}

// ---------------------------------------------------------------------
// vm import outcome
// ---------------------------------------------------------------------

/// The injectable tool/registration seam behind `vm import`
/// ([`vm_import_outcome_inner`]): how bundle tools resolve, and how the
/// imported VM registers with `reims-ctl`. Production ([`Self::production`])
/// resolves the installed bundle's tools and registers through
/// `CtlClient` exactly as before. Tests point the resolver at script
/// shims (`reims_testkit::write_executable` — a `.cmd` on Windows) and
/// drive the resolved `reims-ctl` shim from their register closure,
/// because `CtlClient` resolves `bin/reims-ctl.exe` internally and no
/// batch shim can occupy that `.exe` name for `CreateProcess`.
struct ImportTools<'a> {
    /// `(root, engine_id, tool) -> path`: the bundle layout in production.
    resolve_tool: &'a ToolResolver<'a>,
    /// `(root, name, engine_id, offline, gpu_select) -> ()`: production
    /// registration ([`register_vm`]) in production.
    register: &'a RegisterVm<'a>,
}

impl ImportTools<'_> {
    fn production() -> Self {
        Self {
            resolve_tool: &bundle_tool,
            register: &register_vm,
        }
    }
}

pub(super) fn vm_import_outcome(root: &Path, args: &[String], flags: &Flags) -> CmdOutcome {
    vm_import_outcome_inner(
        root,
        args,
        flags,
        host_defaults(root),
        crate::create_vm,
        ImportTools::production(),
    )
}

fn vm_import_outcome_inner<F>(
    root: &Path,
    args: &[String],
    flags: &Flags,
    defaults: HostDefaults,
    create: F,
    tools: ImportTools<'_>,
) -> CmdOutcome
where
    F: FnOnce(&crate::VmCreateJob) -> crate::AppResult<VmConfig>,
{
    let parsed = match parse_import_args(args) {
        Ok(parsed) => parsed,
        Err(error) => return CmdOutcome::usage(error),
    };
    let name = match resolve_name(parsed.name.clone(), flags.vm.as_deref(), IMPORT_USAGE) {
        Ok(name) => name,
        Err(error) => return CmdOutcome::usage(error),
    };
    let Some(disk_src) = parsed.disk.clone() else {
        return CmdOutcome::usage(format!("vm import requires --disk <path>\n{IMPORT_USAGE}"));
    };
    if crate::disk::is_raw_device_path(&disk_src) {
        return CmdOutcome::usage(format!(
            "refusing to import a raw device path '{}' (an image file is required)\n{IMPORT_USAGE}",
            disk_src.display()
        ));
    }
    if !disk_src.is_file() {
        let message = format!("import source {} does not exist", disk_src.display());
        return CmdOutcome::fail_with(
            json!({ "error": message, "created": false, "name": name, "stage": "preflight" }),
            message,
        );
    }
    let sizing = resolve_sizing(&parsed.sizing_flags(), None, &defaults);
    if let Err(error) = validate_sizing(&name, &sizing) {
        return CmdOutcome::usage(format!("{error}\n{IMPORT_USAGE}"));
    }
    if let Some(failure) = host_limit_failure(parsed.memory_mib, parsed.cpus, &defaults) {
        return failure;
    }
    let vm_dir = root.join("vms").join(&name);
    if vm_dir.exists() {
        let message = format!("a VM named {name} already exists (vms/{name})");
        return CmdOutcome::fail_with(
            json!({ "error": message, "created": false, "name": name }),
            message,
        );
    }
    let preflight = match preflight_engine_with(root, tools.resolve_tool) {
        Ok(preflight) => preflight,
        Err(error) => {
            return stage_failure(&name, "preflight", false, false, false, error, json!({}));
        }
    };
    let gpu_select = parsed
        .gpu
        .clone()
        .unwrap_or_else(|| preflight.settings.gpu_select.clone());
    let job = build_create_job(
        root,
        &name,
        &sizing,
        (
            parsed.forward_ssh,
            parsed.forward_smb,
            parsed.forward_screen_sharing,
        ),
        preflight.settings.bridge_port,
        Some(disk_src.clone()),
        &preflight.engine_id,
    );
    if let Err(error) = create(&job) {
        return stage_failure(
            &name,
            "create",
            vm_dir.join("vm.toml").is_file(),
            false,
            false,
            error.to_string(),
            json!({}),
        );
    }
    // Best effort, as in creation: the host scan-policy write must not
    // fail an otherwise usable import.
    let _ = crate::apply_host_settings_sync(root, &name);
    let img = (tools.resolve_tool)(root, &preflight.engine_id, Tool::QemuImg);
    let progress = Arc::new(AtomicU64::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    let imported = crate::disk::import_disk(
        &img,
        &disk_src,
        &vm_dir,
        &progress,
        &cancel,
        crate::i18n::Locale::ENGLISH,
    );
    let dst = match imported {
        Ok(dst) => dst,
        Err(error) => {
            return stage_failure(
                &name,
                "import",
                true,
                false,
                false,
                error.to_string(),
                json!({}),
            );
        }
    };
    // The stored size follows the imported image's virtual size.
    let mut final_sizing = sizing;
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    if let Ok(info) = crate::qimg::info(&img, &dst, &tr) {
        let gib = info.virtual_bytes.div_ceil(GIB_BYTES);
        if (32..=16384).contains(&gib) {
            final_sizing.disk_size_gib = gib;
            if let Err(error) =
                crate::vm::apply_vm_update(root, &name, |config| config.disk_size_gib = gib)
            {
                return stage_failure(&name, "import", true, false, false, error, json!({}));
            }
        }
    }
    if let Err(error) = (tools.register)(root, &name, &preflight.engine_id, false, &gpu_select) {
        return stage_failure(&name, "register", true, false, false, error, json!({}));
    }
    let mut started = false;
    if parsed.start {
        match start_created_vm(
            root,
            &name,
            &preflight.engine_id,
            &InstallerPlan::Skip,
            &gpu_select,
        ) {
            Ok(()) => started = true,
            Err(error) => {
                return stage_failure(
                    &name,
                    "start",
                    true,
                    true,
                    false,
                    error,
                    json!({ "started": false }),
                );
            }
        }
    }
    let mut data = json!({
        "created": true,
        "imported": true,
        "name": name,
        "stage": "done",
        "registered": true,
        "installer_ready": false,
        "installer_kind": "existing_disk",
        "started": started,
        "engine_id": preflight.engine_id,
        "vm_dir": vm_dir.to_string_lossy().into_owned(),
        "disk_source": disk_src.to_string_lossy().into_owned(),
        "disk_path": dst.to_string_lossy().into_owned(),
    });
    if let (Value::Object(base), Value::Object(extra)) = (&mut data, sizing_json(&final_sizing)) {
        base.extend(extra);
    }
    CmdOutcome::ok(
        data,
        format!(
            "VM {name} imported and registered{}.",
            if started { ", started" } else { "" }
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::{
        CreateArgs, GIB_BYTES, HostDefaults, ImportArgs, SET_USAGE, SetArgs, host_defaults_from,
        parse_create_args, parse_disk_size_gib, parse_graphics, parse_import_args,
        parse_memory_mib, parse_set_args,
    };
    use reims_core::prelude::{DiskBus, GraphicsMode};
    use std::path::{Path, PathBuf};

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    fn defaults() -> HostDefaults {
        host_defaults_from(16 * 1024, 8, 4, Some(512 * 1024 * 1024 * 1024))
    }

    #[test]
    fn create_parses_both_flag_forms_anywhere_in_args() {
        let parsed = parse_create_args(&args(&[
            "--cpus=2",
            "my-vm",
            "--memory",
            "8G",
            "--resolution=1280x720",
            "--displays",
            "2",
            "--start",
        ]))
        .expect("create args");
        assert_eq!(parsed.name.as_deref(), Some("my-vm"));
        assert_eq!(parsed.cpus, Some(2));
        assert_eq!(parsed.memory_mib, Some(8192));
        assert_eq!(
            parsed.resolution.map(|r| (r.width, r.height)),
            Some((1280, 720))
        );
        assert_eq!(parsed.displays, Some(2));
        assert!(parsed.start);
    }

    #[test]
    fn create_duplicate_singleton_flags_are_last_wins() {
        let parsed: CreateArgs = parse_create_args(&args(&[
            "vm1",
            "--cpus",
            "2",
            "--cpus=6",
            "--memory",
            "4G",
            "--memory=8192M",
        ]))
        .expect("create args");
        assert_eq!(parsed.cpus, Some(6));
        assert_eq!(parsed.memory_mib, Some(8192));
    }

    #[test]
    fn create_rejects_unknown_missing_and_audio_conflict() {
        for (words, needle) in [
            (&["vm1", "--bogus"][..], "unknown flag"),
            (&["vm1", "--cpus"][..], "missing value"),
            (&["vm1", "--cpus="][..], "missing value"),
            (&["vm1", "--cpus", "--start"][..], "missing value"),
            (&["vm1", "--audio", "--no-audio"][..], "conflicts"),
            (&["vm1", "--start=true"][..], "takes no value"),
        ] {
            let error = parse_create_args(&args(words)).expect_err("usage");
            assert!(error.contains(needle), "{words:?}: {error}");
        }
    }

    #[test]
    fn create_rejects_unsafe_names_and_extra_positionals() {
        for words in [
            &["../escape"][..],
            &["a/b"][..],
            &[""][..],
            &["one", "two"][..],
        ] {
            assert!(parse_create_args(&args(words)).is_err(), "{words:?}");
        }
    }

    #[test]
    fn create_installer_plan_conflicts_are_usage_errors() {
        for words in [
            &["vm1", "--skip-installer", "--installer", "x.dmg"][..],
            &["vm1", "--skip-installer", "--installer-kind", "online"][..],
            &["vm1", "--installer", "x.dmg", "--installer-kind", "online"][..],
            &["vm1", "--installer-kind", "custom"][..],
            &["vm1", "--installer-kind", "bogus"][..],
        ] {
            assert!(parse_create_args(&args(words)).is_err(), "{words:?}");
        }
        let custom = parse_create_args(&args(&["vm1", "--installer", "x.dmg"])).expect("custom");
        assert_eq!(custom.installer_plan.kind_label(), "custom");
        let offline =
            parse_create_args(&args(&["vm1", "--installer-kind=offline"])).expect("offline");
        assert_eq!(offline.installer_plan.kind_label(), "offline");
        let skip = parse_create_args(&args(&["vm1", "--skip-installer"])).expect("skip");
        assert_eq!(skip.installer_plan.kind_label(), "skip");
    }

    #[test]
    fn memory_and_disk_size_suffixes_and_overflow() {
        assert_eq!(parse_memory_mib("8192").expect("mib"), 8192);
        assert_eq!(parse_memory_mib("8192M").expect("mib"), 8192);
        assert_eq!(parse_memory_mib("8G").expect("mib"), 8192);
        assert_eq!(parse_memory_mib("8GB").expect("mib"), 8192);
        assert!(parse_memory_mib("99999999999999999999999G").is_err());
        assert!(
            parse_memory_mib("18446744073709551615G").is_err(),
            "checked mul"
        );
        assert!(parse_memory_mib("8X").is_err());
        assert!(parse_memory_mib("").is_err());
        assert_eq!(parse_disk_size_gib("128").expect("gib"), 128);
        assert_eq!(parse_disk_size_gib("128G").expect("gib"), 128);
        assert_eq!(parse_disk_size_gib("131072M").expect("gib"), 128);
        assert_eq!(parse_disk_size_gib("1025M").expect("gib"), 2);
        assert_eq!(parse_disk_size_gib("2T").expect("gib"), 2048);
    }

    #[test]
    fn graphics_spellings_cover_launcher_and_ctl_words() {
        for (word, expected) in [
            ("reims", GraphicsMode::Reims),
            ("reims-vgpu", GraphicsMode::Reims),
            ("svga-safe", GraphicsMode::SvgaSafe),
            ("svga_safe", GraphicsMode::SvgaSafe),
            ("vmware-svga", GraphicsMode::SvgaSafe),
        ] {
            assert_eq!(parse_graphics(word).expect("graphics"), expected, "{word}");
        }
        assert!(parse_graphics("lavapipe").is_err());
        assert_eq!(
            super::parse_disk_bus("ahci").expect("bus"),
            DiskBus::SataLegacy
        );
        assert_eq!(
            super::parse_disk_bus("sata_legacy").expect("bus"),
            DiskBus::SataLegacy
        );
        assert_eq!(super::parse_disk_bus("NVME").expect("bus"), DiskBus::Nvme);
    }

    #[test]
    fn resolution_format_and_cpus_zero_are_rejected_downstream() {
        for words in [
            &["vm1", "--resolution", "1920"][..],
            &["vm1", "--resolution", "axb"][..],
            &["vm1", "--resolution", "1920x"][..],
        ] {
            assert!(parse_create_args(&args(words)).is_err(), "{words:?}");
        }
        // `0` parses, then the contract range refuses it (usage at the
        // handler level, nothing created).
        let parsed = parse_create_args(&args(&["vm1", "--cpus", "0"])).expect("zero parses");
        let sizing = super::resolve_sizing(&parsed.sizing_flags(), None, &defaults());
        assert!(super::validate_sizing("vm1", &sizing).is_err());
    }

    #[test]
    fn host_defaults_follow_the_bounds_table() {
        // (available MiB, logical, physical) -> (ram max, ram rec, cpus rec)
        for (available, logical, physical, max, rec, cpu_rec) in [
            (32 * 1024_u64, 16_usize, 8_usize, 30 * 1024, 8192, 8),
            (16 * 1024, 8, 4, 14 * 1024, 8192, 4),
            (8 * 1024, 4, 4, 6 * 1024, 6 * 1024, 4),
            (4 * 1024, 2, 2, 2 * 1024, 2 * 1024, 2),
            (0, 0, 0, 2 * 1024, 2 * 1024, 2),
        ] {
            let d = host_defaults_from(available, logical, physical, None);
            assert_eq!(d.ram.max_mib, max, "available={available}");
            assert_eq!(d.ram.recommended_mib, rec, "available={available}");
            assert_eq!(d.cpus.recommended_cpus, cpu_rec, "logical={logical}");
            assert_eq!(d.disk_size_gib, 128);
        }
        // logical=0 falls back to 4 (the wizard's no-probe value).
        assert_eq!(host_defaults_from(8192, 0, 0, None).cpus.logical, 4);
        // free=0 and free=None both read as the 512 GiB slider floor,
        // whose recommendation stays 128 GiB.
        assert_eq!(host_defaults_from(8192, 4, 4, Some(0)).disk_size_gib, 128);
        assert_eq!(host_defaults_from(8192, 4, 4, None).disk_size_gib, 128);
    }

    #[test]
    fn explicit_values_above_the_host_limit_fail_with_both_sides() {
        let d = host_defaults_from(8 * 1024, 4, 4, None);
        let mem = super::host_limit_failure(Some(8192), None, &d).expect("memory limit");
        assert_eq!(mem.code, 1);
        assert_eq!(mem.data["requested"], 8192);
        assert_eq!(mem.data["available"], 6 * 1024);
        let cpus = super::host_limit_failure(None, Some(9), &d).expect("cpu limit");
        assert_eq!(cpus.data["requested"], 9);
        assert_eq!(cpus.data["available"], 4);
        assert!(super::host_limit_failure(Some(4096), Some(4), &d).is_none());
    }

    #[test]
    fn disk_over_free_space_is_a_warning_not_a_block() {
        let d = host_defaults_from(16 * 1024, 8, 4, Some(64 * GIB_BYTES));
        let sizing = super::resolve_sizing(&super::SizingFlags::default(), Some(128), &d);
        let warning = super::disk_space_warning(&sizing, &d).expect("warning");
        assert!(warning.contains("exceeds free space"), "{warning}");
        let small = super::resolve_sizing(&super::SizingFlags::default(), Some(32), &d);
        assert!(super::disk_space_warning(&small, &d).is_none());
        let unknown = host_defaults_from(16 * 1024, 8, 4, None);
        assert!(super::disk_space_warning(&sizing, &unknown).is_none());
    }

    #[test]
    fn import_parses_disk_and_rejects_create_only_flags() {
        let parsed: ImportArgs =
            parse_import_args(&args(&["vm1", "--disk", "src.qcow2", "--cpus=2"])).expect("import");
        assert_eq!(parsed.name.as_deref(), Some("vm1"));
        assert_eq!(parsed.cpus, Some(2));
        for words in [
            &["vm1", "--disk", "x", "--disk-size", "128G"][..],
            &["vm1", "--disk", "x", "--installer", "y.dmg"][..],
            &["vm1", "--disk", "x", "--macos-version", "26.4"][..],
            &["vm1", "--skip-installer"][..],
        ] {
            assert!(parse_import_args(&args(words)).is_err(), "{words:?}");
        }
    }

    #[test]
    fn set_parses_fields_and_audio_conflict() {
        let parsed: SetArgs =
            parse_set_args(&args(&["--cpus", "8", "--memory=16G", "--no-audio"])).expect("set");
        assert!(parsed.has_any_field());
        assert!(parsed.has_non_resolution_field());
        assert_eq!(parsed.audio, Some(false));
        let resolution_only =
            parse_set_args(&args(&["--resolution", "1280x720"])).expect("resolution set");
        assert!(resolution_only.has_any_field());
        assert!(!resolution_only.has_non_resolution_field());
        assert!(
            parse_set_args(&args(&["--audio", "--no-audio"])).is_err(),
            "audio conflict"
        );
        assert!(SET_USAGE.contains("vm set"));
    }

    #[test]
    fn build_job_maps_forwards_and_existing_disk() {
        let sizing = super::resolve_sizing(
            &super::SizingFlags {
                cpus: Some(2),
                memory_mib: Some(4096),
                displays: Some(1),
                graphics: Some(GraphicsMode::SvgaSafe),
                disk_bus: Some(DiskBus::SataLegacy),
                audio: Some(false),
                ..super::SizingFlags::default()
            },
            Some(64),
            &defaults(),
        );
        let job = super::build_create_job(
            Path::new("/tmp/root"),
            "vm1",
            &sizing,
            (true, true, false),
            8080,
            Some(PathBuf::from("src.qcow2")),
            "eng-1",
        );
        assert_eq!(job.forwards.len(), 2);
        assert_eq!(job.forwards[0].host_port, 2222);
        assert_eq!(job.forwards[1].host_port, 1445);
        assert_eq!(job.ram, "4096");
        assert_eq!(job.vcpus, "2");
        assert_eq!(job.disk_size_gib, "64");
        assert_eq!(job.displays, 1);
        assert_eq!(job.graphics, GraphicsMode::SvgaSafe);
        assert!(!job.audio);
        // The existing-disk import carries no installer attachment.
        let config = crate::vm::VmForm {
            name: &job.name,
            ram: &job.ram,
            vcpus: &job.vcpus,
            disk_size_gib: &job.disk_size_gib,
            resolution: &job.resolution,
            forwards: &job.forwards,
            network: job.network.clone(),
            auto_guest_setup: job.auto_guest_setup,
            autoinstall: job.autoinstall.clone(),
            provision: job.provision.clone(),
            lock_aspect_ratio: job.lock_aspect_ratio,
            displays: job.displays,
            auto_resolution: job.auto_resolution,
            borderless: job.borderless,
            drop_to_guest: job.drop_to_guest,
            ime_bridge: job.ime_bridge,
            clipboard: job.clipboard,
            keymap: job.keymap.clone(),
            existing_disk: job.disk_import.is_some(),
            audio: job.audio,
            graphics: job.graphics,
            disk_bus: job.disk_bus,
            disk_extended_l2: job.disk_extended_l2,
            disk_cache: job.disk_cache,
            disk_kind: job.disk_kind,
            raw_disk_path: job.raw_disk_path.clone(),
            locale: job.locale,
        }
        .config()
        .expect("job config");
        assert!(!config.installer_attached);
    }

    // -----------------------------------------------------------------
    // Integration over temp roots
    // -----------------------------------------------------------------

    /// A `create_vm` stand-in for the chain tests: the wizard's
    /// `VmForm::config` plus the skeleton writes, without the guest-agent
    /// staging a dev build cannot satisfy (real `create_vm` is exercised
    /// by the firmware-bundle test below).
    fn fake_create_vm(job: &crate::VmCreateJob) -> crate::AppResult<reims_core::prelude::VmConfig> {
        let config = crate::vm::VmForm {
            name: &job.name,
            ram: &job.ram,
            vcpus: &job.vcpus,
            disk_size_gib: &job.disk_size_gib,
            resolution: &job.resolution,
            forwards: &job.forwards,
            network: job.network.clone(),
            auto_guest_setup: job.auto_guest_setup,
            autoinstall: job.autoinstall.clone(),
            provision: job.provision.clone(),
            lock_aspect_ratio: job.lock_aspect_ratio,
            displays: job.displays,
            auto_resolution: job.auto_resolution,
            borderless: job.borderless,
            drop_to_guest: job.drop_to_guest,
            ime_bridge: job.ime_bridge,
            clipboard: job.clipboard,
            keymap: job.keymap.clone(),
            existing_disk: job.disk_import.is_some(),
            audio: job.audio,
            graphics: job.graphics,
            disk_bus: job.disk_bus,
            disk_extended_l2: job.disk_extended_l2,
            disk_cache: job.disk_cache,
            disk_kind: job.disk_kind,
            raw_disk_path: job.raw_disk_path.clone(),
            locale: job.locale,
        }
        .config()?;
        let vm_dir = job.root.join("vms").join(&config.name);
        std::fs::create_dir_all(&vm_dir).map_err(crate::AppError::io)?;
        crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &config)?;
        std::fs::write(vm_dir.join("bridge.token"), job.token.as_bytes())
            .map_err(crate::AppError::io)?;
        std::fs::write(vm_dir.join("engine.id"), &job.engine_id).map_err(crate::AppError::io)?;
        if job.disk_import.is_none() {
            std::fs::write(vm_dir.join("disk.qcow2"), b"disk").map_err(crate::AppError::io)?;
        }
        Ok(config)
    }

    const FAKE_ENGINE: &str = if cfg!(windows) {
        "win64-master-fake"
    } else {
        "linux64-master-fake"
    };

    /// Settings plus a fake installed bundle: dummy `qemu-img`/`reims-ctl`
    /// (and optionally `reims-util`) files and firmware, recorded by the
    /// default VM so `installed_engine_id` resolves it without a catalog.
    fn write_engine_fixture(root: &std::path::Path, with_util: bool) {
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        let bundle = root.join("engines").join(FAKE_ENGINE);
        std::fs::create_dir_all(bundle.join("bin")).expect("bin");
        std::fs::create_dir_all(bundle.join("firmware")).expect("firmware");
        std::fs::write(bundle.join("manifest.json"), "{}").expect("manifest");
        std::fs::write(bundle.join("firmware").join("OpenCore.qcow2"), b"oc").expect("opencore");
        std::fs::write(bundle.join("firmware").join("OVMF_VARS.fd"), b"vars").expect("vars");
        for tool_name in [
            reims_engine_mgr::Tool::QemuImg.file_name(),
            reims_engine_mgr::Tool::ReimsCtl.file_name(),
        ] {
            std::fs::write(bundle.join("bin").join(tool_name), b"").expect("tool");
        }
        if with_util {
            std::fs::write(
                bundle
                    .join("bin")
                    .join(reims_engine_mgr::Tool::ReimsUtil.file_name()),
                b"",
            )
            .expect("util");
        }
        let default_vm = root.join("vms").join(reims_engine_mgr::DEFAULT_VM);
        std::fs::create_dir_all(&default_vm).expect("default vm");
        std::fs::write(default_vm.join("engine.id"), FAKE_ENGINE).expect("engine.id");
    }

    #[test]
    fn create_without_an_engine_fails_before_creating_a_folder() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");

        let outcome = super::vm_create_outcome_inner(
            root,
            &args(&[
                "new-vm",
                "--skip-installer",
                "--memory",
                "4096",
                "--cpus",
                "2",
            ]),
            &super::Flags::default(),
            defaults(),
            crate::create_vm,
        );
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert_eq!(outcome.data["created"], false);
        assert_eq!(outcome.data["stage"], "preflight");
        assert!(
            !root.join("vms").join("new-vm").exists(),
            "no folder before engine preflight"
        );
    }

    #[test]
    fn create_over_a_firmware_only_bundle_leaves_the_skeleton() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        // Firmware present, no reims-util: the real `create_vm` takes the
        // firmware-fallback provisioning branch and then fails on the
        // dummy qemu-img (or the missing guest binaries) — the skeleton
        // `vm.toml` it wrote first must survive.
        write_engine_fixture(root, false);

        let outcome = super::vm_create_outcome_inner(
            root,
            &args(&[
                "new-vm",
                "--skip-installer",
                "--memory",
                "4096",
                "--cpus",
                "2",
            ]),
            &super::Flags::default(),
            defaults(),
            crate::create_vm,
        );
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert_eq!(outcome.data["created"], true, "{}", outcome.data);
        assert_eq!(outcome.data["stage"], "create");
        assert_eq!(outcome.data["registered"], false);
        let toml_path = root.join("vms").join("new-vm").join("vm.toml");
        let config: reims_core::prelude::VmConfig =
            reims_core::contracts::load_toml(&toml_path).expect("skeleton vm.toml");
        assert_eq!(config.name, "new-vm");
        assert_eq!(config.ram_mib, 4096);
        assert_eq!(config.vcpus, 2);
    }

    #[test]
    fn create_installer_failure_detaches_the_installer_and_stops() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_engine_fixture(root, false);
        let missing = root.join("nope.dmg");

        let outcome = super::vm_create_outcome_inner(
            root,
            &args(&[
                "new-vm",
                "--installer",
                &missing.to_string_lossy(),
                "--memory",
                "4096",
            ]),
            &super::Flags::default(),
            defaults(),
            fake_create_vm,
        );
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert_eq!(outcome.data["stage"], "installer", "{}", outcome.data);
        assert_eq!(outcome.data["registered"], false);
        let config: reims_core::prelude::VmConfig =
            reims_core::contracts::load_toml(&root.join("vms").join("new-vm").join("vm.toml"))
                .expect("vm.toml");
        assert!(!config.installer_attached, "no dangling attach flag");
    }

    #[test]
    fn create_explicit_memory_over_the_host_limit_fails_first() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_engine_fixture(root, true);
        let small_host = host_defaults_from(8 * 1024, 4, 4, None);

        let outcome = super::vm_create_outcome_inner(
            root,
            &args(&["new-vm", "--memory", "8192"]),
            &super::Flags::default(),
            small_host,
            fake_create_vm,
        );
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert_eq!(outcome.data["requested"], 8192);
        assert_eq!(outcome.data["available"], 6 * 1024);
        assert!(!root.join("vms").join("new-vm").exists());
    }

    #[test]
    fn import_preflight_refuses_raw_devices_and_missing_sources() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();

        let raw = super::vm_import_outcome_inner(
            root,
            &args(&["imp-vm", "--disk", r"\\.\PhysicalDrive0"]),
            &super::Flags::default(),
            defaults(),
            fake_create_vm,
            super::ImportTools::production(),
        );
        assert_eq!(raw.code, 2, "{}", raw.human);

        let missing = super::vm_import_outcome_inner(
            root,
            &args(&["imp-vm", "--disk", "nope.qcow2"]),
            &super::Flags::default(),
            defaults(),
            fake_create_vm,
            super::ImportTools::production(),
        );
        assert_eq!(missing.code, 1, "{}", missing.human);
        assert_eq!(missing.data["stage"], "preflight");
        assert!(!root.join("vms").join("imp-vm").exists());
    }

    /// The full import over scripted `qemu-img`/`reims-ctl` shims: info
    /// reports a 64 GiB disk, convert creates the destination, and the
    /// stored size follows the imported virtual size.
    ///
    /// Dual-host through the import seam ([`super::ImportTools`]):
    /// production resolves `bin/qemu-img.exe`/`reims-ctl.exe` on
    /// Windows, where no `.cmd` batch shim can occupy an `.exe` name,
    /// so the resolver is pointed at the testkit shims (`.cmd` on
    /// Windows, shell script elsewhere) and the register closure
    /// drives the resolved `reims-ctl` shim the way the real
    /// registration drives the bundled binary. `disk::import_disk`
    /// already took its `qemu-img` path explicitly; this seam carries
    /// the same injection up to the outcome.
    #[test]
    fn import_with_a_fake_qemu_img_converts_and_registers() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        write_engine_fixture(root, false);
        let bin = root.join("engines").join(FAKE_ENGINE).join("bin");

        let img_shim = reims_testkit::write_executable(
            &bin,
            "qemu-img",
            "@echo off\r\n\
             if \"%1\"==\"convert\" goto convert\r\n\
             if \"%1\"==\"check\" exit /b 0\r\n\
             echo {\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":68719476736,\"snapshots\":[]}\r\n\
             exit /b 0\r\n\
             :convert\r\n\
             for %%a in (%*) do set \"DST=%%a\"\r\n\
             echo x>\"%DST%\"\r\n\
             exit /b 0\r\n",
            "#!/bin/sh\n\
             case \"$1\" in\n\
             info) echo '{\"format\":\"qcow2\",\"actual-size\":1024,\"virtual-size\":68719476736,\"snapshots\":[]}' ;;\n\
             convert) for a in \"$@\"; do last=\"$a\"; done; : > \"$last\" ;;\n\
             check) exit 0 ;;\n\
             esac\n\
             exit 0\n",
        );
        let ctl_shim = reims_testkit::write_executable(
            &bin,
            "reims-ctl",
            "@echo off\r\necho %*>>\"%~dp0ctl-argv.log\"\r\nexit /b 0\r\n",
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/ctl-argv.log\"\nexit 0\n",
        );

        // The resolver seam: preflight and the convert/info calls see
        // the shims; every other tool keeps the bundle resolution (the
        // fixture's firmware fallback covers the missing reims-util).
        let img_for_resolver = img_shim.clone();
        let ctl_for_resolver = ctl_shim.clone();
        let resolve_tool = move |root: &Path,
                                 engine_id: &str,
                                 tool_kind: reims_engine_mgr::Tool| {
            match tool_kind {
                reims_engine_mgr::Tool::QemuImg => img_for_resolver.clone(),
                reims_engine_mgr::Tool::ReimsCtl => ctl_for_resolver.clone(),
                other => reims_engine_mgr::tool(root, engine_id, other),
            }
        };
        // The register seam: spawn the resolved `reims-ctl` shim's
        // `create` (the one spawn the real registration starts with)
        // and leave the registration the real tool would have written.
        let ctl_for_register = ctl_shim.clone();
        let register = move |root: &Path,
                             name: &str,
                             _engine_id: &str,
                             _offline: bool,
                             _gpu_select: &str|
              -> Result<(), String> {
            let status = std::process::Command::new(&ctl_for_register)
                .arg("create")
                .arg(name)
                .status()
                .map_err(|error| format!("cannot run reims-ctl shim: {error}"))?;
            if !status.success() {
                return Err(format!("reims-ctl shim create failed: {status}"));
            }
            let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, name);
            std::fs::create_dir_all(&ctl_dir).map_err(|error| error.to_string())?;
            std::fs::copy(
                root.join("vms").join(name).join("vm.toml"),
                ctl_dir.join("vm.toml"),
            )
            .map_err(|error| error.to_string())?;
            Ok(())
        };
        let tools = super::ImportTools {
            resolve_tool: &resolve_tool,
            register: &register,
        };

        let source = root.join("src.qcow2");
        std::fs::write(&source, b"src").expect("source disk");
        let outcome = super::vm_import_outcome_inner(
            root,
            &args(&[
                "imp-vm",
                "--disk",
                &source.to_string_lossy(),
                "--cpus",
                "2",
                "--memory",
                "4096",
            ]),
            &super::Flags::default(),
            defaults(),
            fake_create_vm,
            tools,
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["imported"], true, "{}", outcome.data);
        assert_eq!(outcome.data["registered"], true, "{}", outcome.data);
        assert_eq!(outcome.data["disk_size_gib"], 64);
        let vm_dir = root.join("vms").join("imp-vm");
        assert!(
            vm_dir.join("disk.qcow2").is_file(),
            "converted disk in place"
        );
        // The register closure really drove the resolved reims-ctl shim.
        let ctl_argv = std::fs::read_to_string(bin.join("ctl-argv.log")).expect("ctl argv log");
        assert!(
            ctl_argv.contains("create imp-vm"),
            "reims-ctl shim must register the import: {ctl_argv}"
        );
        assert!(
            crate::actions::ctl::ctl_vm_dir(root, "imp-vm")
                .join("vm.toml")
                .is_file(),
            "registration left beside the VM"
        );
        let config: reims_core::prelude::VmConfig =
            reims_core::contracts::load_toml(&vm_dir.join("vm.toml")).expect("vm.toml");
        assert_eq!(config.disk_size_gib, 64);
        assert!(!config.installer_attached);
        assert_eq!(config.vcpus, 2);
    }
}
