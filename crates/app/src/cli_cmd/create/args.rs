use std::path::PathBuf;

use reims_core::prelude::{DiskBus, GraphicsMode, Resolution};

pub(crate) const CREATE_USAGE: &str = "\
usage: vm create <name> [--cpus N] [--memory SIZE] [--disk-size SIZE] \
[--resolution WxH] [--displays 1..4] [--graphics reims|svga-safe] \
[--disk-controller nvme|ahci] [--audio|--no-audio] \
[--macos-version latest|NAME|26|26.4|26.4.1|25G83] \
[--installer-kind online|offline] [--installer <path>] [--skip-installer] \
[--storage-dir <path>] [--forward-ssh] [--forward-smb] [--forward-screen-sharing] \
[--gpu VID:DID] [--no-guest-tools] [--start]";

pub(crate) const IMPORT_USAGE: &str = "\
usage: vm import <name> --disk <path> [--cpus N] [--memory SIZE] \
[--resolution WxH] [--displays 1..4] [--graphics reims|svga-safe] \
[--disk-controller nvme|ahci] [--audio|--no-audio] [--storage-dir <path>] \
[--forward-ssh] [--forward-smb] [--forward-screen-sharing] [--gpu VID:DID] \
[--no-guest-tools] [--start]";

pub(crate) const SET_USAGE: &str = "\
usage: vm set [--vm <name>] [--cpus N] [--memory SIZE] [--resolution WxH] \
[--displays 1..4] [--graphics reims|svga-safe] [--disk-controller nvme|ahci] \
[--audio|--no-audio]  (at least one field is required)";

pub(super) const GIB_BYTES: u64 = 1024 * 1024 * 1024;
/// The CLI default for `--macos-version` (the wizard seeds `tahoe`; the CLI
/// keeps an exact release so both online and offline defaults are installable).
pub(super) const DEFAULT_MACOS_VERSION: &str = "26.4";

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

/// Parses any macOS selector (`latest`, a marketing name, `26`, `26.4`,
/// `26.4.1` or a build such as `25G83`) and returns its canonical spelling.
/// An optional `macOS` prefix is forgiven.
pub(crate) fn parse_macos_version(value: &str) -> Result<String, String> {
    crate::macos_version::MacOsVersion::normalize(value)
        .map_err(|error| format!("invalid --macos-version {error}"))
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
    pub(super) fn kind_label(&self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::Online => "online",
            Self::Offline => "offline",
            Self::Custom(_) => "custom",
        }
    }

    pub(super) fn is_offline(&self) -> bool {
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
    /// Optional absolute base folder for the VM's large files.
    pub(crate) storage_dir: Option<String>,
    pub(crate) forward_ssh: bool,
    pub(crate) forward_smb: bool,
    pub(crate) forward_screen_sharing: bool,
    pub(crate) gpu: Option<String>,
    /// Serve and maintain the guest tools (on unless `--no-guest-tools`).
    pub(crate) guest_tools: bool,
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
    /// Optional absolute base folder for the VM's large files.
    pub(crate) storage_dir: Option<String>,
    pub(crate) forward_ssh: bool,
    pub(crate) forward_smb: bool,
    pub(crate) forward_screen_sharing: bool,
    pub(crate) gpu: Option<String>,
    /// Serve and maintain the guest tools (on unless `--no-guest-tools`).
    pub(crate) guest_tools: bool,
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
    pub(super) fn sizing_flags(&self) -> SizingFlags {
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
    pub(super) fn sizing_flags(&self) -> SizingFlags {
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
pub(super) struct SizingFlags {
    pub(super) cpus: Option<u32>,
    pub(super) memory_mib: Option<u64>,
    pub(super) resolution: Option<Resolution>,
    pub(super) displays: Option<u32>,
    pub(super) graphics: Option<GraphicsMode>,
    pub(super) disk_bus: Option<DiskBus>,
    pub(super) audio: Option<bool>,
    pub(super) gpu: Option<String>,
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
        "--storage-dir",
    ]);
    let mut booleans: Vec<&str> = FORWARD_BOOLS.to_vec();
    booleans.extend([
        "--audio",
        "--no-audio",
        "--skip-installer",
        "--no-guest-tools",
        "--start",
    ]);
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
        storage_dir: scan
            .last("--storage-dir")
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty()),
        forward_ssh: scan.has_bool("--forward-ssh"),
        forward_smb: scan.has_bool("--forward-smb"),
        forward_screen_sharing: scan.has_bool("--forward-screen-sharing"),
        gpu,
        guest_tools: !scan.has_bool("--no-guest-tools"),
        start: scan.has_bool("--start"),
    })
}

/// Parses `vm import` trailing arguments. Sizing/installer flags that
/// belong to `create` are unknown here and usage-error.
pub(crate) fn parse_import_args(args: &[String]) -> Result<ImportArgs, String> {
    let mut valued: Vec<&str> = SIZING_VALUED.to_vec();
    valued.extend(["--disk", "--storage-dir"]);
    let mut booleans: Vec<&str> = FORWARD_BOOLS.to_vec();
    booleans.extend(["--audio", "--no-audio", "--no-guest-tools", "--start"]);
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
        storage_dir: scan
            .last("--storage-dir")
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty()),
        forward_ssh: scan.has_bool("--forward-ssh"),
        forward_smb: scan.has_bool("--forward-smb"),
        forward_screen_sharing: scan.has_bool("--forward-screen-sharing"),
        gpu,
        guest_tools: !scan.has_bool("--no-guest-tools"),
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
