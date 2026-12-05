//! Real host probes for the Doctor step. The previous launcher assumed most
//! of these facts (one GPU, Intel CPU, WHPX active), which made its verdict
//! reassuring but meaningless. Everything here is best-effort: a probe that
//! cannot run says so instead of guessing.
//!
//! On Windows all WMI queries are issued in one PowerShell process: starting
//! PowerShell nine times made a Doctor run take fourteen seconds.

use std::path::{Path, PathBuf};
use std::process::Command;

use reims_core::prelude::{CpuVendor, HostOs};
use reims_platform::WhpxState;

use crate::host_setup;

/// Reads a one-line host file and parses its trimmed contents.
///
/// Missing files and unparseable values both mean "this fact is unknown", so
/// callers keep their own default instead of failing the whole probe.
pub(crate) fn read_trim_parse<T: std::str::FromStr>(path: impl AsRef<Path>) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    text.trim().parse().ok()
}

/// What could be learned about this host by reading its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// Filesystem label of the portable folder.
    pub filesystem: String,
    /// CPU vendor, or AMD when the host does not say.
    pub cpu_vendor: CpuVendor,
    /// Whether this process runs with administrator/root rights.
    pub elevated: bool,
    /// Windows Hypervisor Platform state (meaningless on other hosts).
    pub whpx: WhpxState,
    /// Whether virtualization is on in the firmware. `None` when no probe
    /// could tell; Doctor shows a warning instead of inventing a blocker.
    pub virtualization_enabled: Option<bool>,
    /// Whether the `Microsoft-Hyper-V-Hypervisor` feature is enabled (the
    /// hypervisor WHPX runs on). Meaningless on other hosts.
    pub hyperv_hypervisor_enabled: bool,
    /// Color depth of the host screen, in bits per pixel.
    pub color_depth: u32,
    /// Native desktop resolution, when a probe could read it.
    pub screen_resolution: Option<(u32, u32)>,
    /// Logical processors (threads) the VM sizing step can hand out.
    pub logical_cpus: usize,
    /// Physical CPU cores, the recommended vCPU count for the guest.
    pub physical_cpus: usize,
    /// Kernel release on Linux.
    pub kernel_release: Option<String>,
    /// Whether this user can open `/dev/kvm` read-write.
    pub kvm_accessible: bool,
    /// Whether this user can open `/dev/udmabuf` read-write.
    pub udmabuf_accessible: bool,
    /// Owner group of `/dev/udmabuf`, for a useful hint.
    pub udmabuf_group: Option<String>,
    /// Whether this process has a desktop session.
    pub desktop_session: bool,
    /// Vulkan loader found on this host.
    pub vulkan_loader: bool,
    /// Whether `vulkaninfo` answered; absence is "unknown", not "no GPU".
    pub vulkan_probed: bool,
    /// Physical devices reported by `vulkaninfo`, when it is installed.
    pub gpu_count: usize,
    /// Several devices report the same vendor and device ID.
    pub identical_gpu_ids: bool,
    /// Loader older than 1.3.207, which cannot select devices itself.
    pub old_vulkan_loader: bool,
    /// Whether every visible Vulkan device offers at least 1.3, the version
    /// reims-vgpu requires. `None` when nothing could be probed.
    pub vulkan_ge_13: Option<bool>,
    /// The lowest Vulkan API version among the visible devices, when known.
    pub vulkan_min_version: Option<(u32, u32, u32)>,
    /// An NVIDIA device is present (the `vm.max_map_count` note applies).
    pub nvidia: bool,
    /// Output and recording devices.
    pub sound_output: bool,
    pub sound_input: bool,
    /// Upstream's USB passthrough rule is installed.
    pub udev_rule_present: bool,
    /// The USB devices currently plugged in can be opened by this user.
    pub usb_devices_usable: bool,
    /// Current `vm.max_map_count`.
    pub vm_max_map_count: Option<u64>,
    /// MGLRU thrashing guard, in milliseconds.
    pub min_ttl_ms: Option<u64>,
}

/// Reads every reachable fact. No assumptions: an absent probe leaves the
/// corresponding field at its neutral value and the doctor says it is unknown.
pub fn collect(root: &Path) -> Facts {
    let os = HostOs::current();
    let linux = os == HostOs::Linux;
    let windows = os == HostOs::Windows;
    let win = if windows { windows_facts(root) } else { None };
    // Primary: load the system Vulkan loader ourselves. This is what
    // reims-ctl does; it needs no CLI tool and works when vulkaninfo is absent.
    let direct = direct_vulkan_probe();
    // Secondary: vulkaninfo, when the SDK happens to be installed, gives
    // device names and the loader version.
    let vulkan = vulkan_probe();
    let sound = sound_probe(win.as_ref());
    let kvm = openable("/dev/kvm");
    let udmabuf = openable("/dev/udmabuf");
    let linux_filesystem = if linux { Some(filesystem(root)) } else { None };
    let whpx = win.as_ref().map_or(WhpxState::Active, |facts| facts.whpx);
    let cpu_vendor = win
        .as_ref()
        .map_or_else(cpu_vendor_from_proc, |facts| facts.cpu_vendor);
    let screen_resolution = match win.as_ref() {
        Some(facts) => facts.screen_resolution,
        None if linux => linux_screen_resolution(),
        None => None,
    };
    let (logical_cpus, physical_cpus) = match win.as_ref() {
        Some(facts) => (facts.logical_cpus, facts.physical_cpus),
        None => linux_cpu_counts(),
    };
    let vulkan_versions = if !direct.versions.is_empty() {
        direct.versions.clone()
    } else {
        vulkan.versions.clone()
    };
    let vulkan_ge_13 = if direct.probed || vulkan.probed {
        (!vulkan_versions.is_empty())
            .then(|| vulkan_versions.iter().all(|version| *version >= (1, 3, 0)))
    } else {
        None
    };
    let vulkan_min_version = (!vulkan_versions.is_empty())
        .then(|| vulkan_versions.iter().copied().min().unwrap_or((0, 0, 0)));
    Facts {
        filesystem: win.as_ref().map_or_else(
            || linux_filesystem.unwrap_or_else(|| String::from("unknown")),
            |f| f.filesystem.clone(),
        ),
        color_depth: win.as_ref().map_or(32, |f| f.color_depth),
        screen_resolution,
        logical_cpus,
        physical_cpus,
        cpu_vendor,
        elevated: win.as_ref().map_or_else(elevated, |f| f.elevated),
        virtualization_enabled: if linux {
            Some(kvm)
        } else if windows {
            // Never infer firmware state from WHPX: the Windows feature can be
            // off while VT-x or SVM is on, and some firmware reports the flag
            // as off even when a hypervisor is running.
            win.as_ref().and_then(|facts| facts.virtualization_enabled)
        } else {
            Some(true)
        },
        hyperv_hypervisor_enabled: win
            .as_ref()
            .is_some_and(|facts| facts.hyperv_hypervisor_enabled),
        whpx,
        kernel_release: std::fs::read_to_string("/proc/sys/kernel/osrelease").ok(),
        kvm_accessible: kvm,
        udmabuf_accessible: udmabuf,
        udmabuf_group: std::fs::metadata("/dev/udmabuf")
            .ok()
            .and_then(|meta| host_setup::group_name(&meta)),
        desktop_session: if linux {
            std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some()
        } else {
            win.as_ref().is_none_or(|f| f.desktop_session)
        },
        vulkan_loader: direct.loader || vulkan.loader,
        vulkan_probed: direct.probed || vulkan.probed,
        gpu_count: if direct.probed {
            direct.count
        } else {
            vulkan.devices.len()
        },
        identical_gpu_ids: vulkan.identical_ids,
        old_vulkan_loader: vulkan.old_loader,
        vulkan_ge_13,
        vulkan_min_version,
        nvidia: vulkan
            .devices
            .iter()
            .any(|device| device.contains("NVIDIA")),
        sound_output: sound.output,
        sound_input: sound.input,
        udev_rule_present: host_setup::udev_rule_present(),
        usb_devices_usable: usb_devices_usable(),
        vm_max_map_count: read_trim_parse("/proc/sys/vm/max_map_count"),
        min_ttl_ms: read_trim_parse(host_setup::MIN_TTL_FILE),
    }
}

fn openable(path: &str) -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .is_ok()
}

/// All the WMI facts upstream's doctor reads, in one PowerShell process.
struct WinFacts {
    filesystem: String,
    color_depth: u32,
    screen_resolution: Option<(u32, u32)>,
    logical_cpus: usize,
    physical_cpus: usize,
    cpu_vendor: CpuVendor,
    virtualization_enabled: Option<bool>,
    /// `Microsoft-Hyper-V-Hypervisor` optional feature; the hypervisor that
    /// WHPX itself runs on. Disabled means QEMU's WHPX backend cannot create
    /// virtual processors even when HypervisorPlatform is enabled.
    hyperv_hypervisor_enabled: bool,
    whpx: WhpxState,
    sound_output: bool,
    sound_input: bool,
    desktop_session: bool,
    elevated: bool,
}

/// One PowerShell process reads every Windows fact. `Get-Volume` is avoided:
/// on hosts with slow or offline volumes it alone takes about fifteen seconds,
/// while the CIM query used here answers in well under a second.
fn windows_facts_script(drive: char) -> String {
    format!(
        "$f=(Get-CimInstance Win32_LogicalDisk -Filter \"DeviceID='{drive}:'\" -ErrorAction SilentlyContinue).FileSystem; \
         if(-not $f){{$f='NTFS'}}; \
         $d=(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | Select-Object -First 1).CurrentBitsPerPixel; \
         if(-not $d){{$d=32}}; \
         $rw=(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | Select-Object -First 1).CurrentHorizontalResolution; \
         $rh=(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | Select-Object -First 1).CurrentVerticalResolution; \
         $cpu=(Get-CimInstance Win32_Processor -ErrorAction SilentlyContinue | Select-Object -First 1); \
         $m=$cpu.Manufacturer; \
         $fw=$cpu.VirtualizationFirmwareEnabled; \
         $vm=$cpu.VMMonitorModeExtensions; \
         $lc=$cpu.NumberOfLogicalProcessors; \
         $cc=$cpu.NumberOfOfCores; \
         $hp=(Get-CimInstance Win32_ComputerSystem -ErrorAction SilentlyContinue).HypervisorPresent; \
         $s=(Get-CimInstance Win32_OptionalFeature -Filter \"Name='HypervisorPlatform'\" -ErrorAction SilentlyContinue).InstallState; \
         $hv=(Get-CimInstance Win32_OptionalFeature -Filter \"Name='Microsoft-Hyper-V-Hypervisor'\" -ErrorAction SilentlyContinue).InstallState; \
         $svc=(Get-Service HvHost -ErrorAction SilentlyContinue).Status; \
         $sc=(Get-CimInstance Win32_SoundDevice -ErrorAction SilentlyContinue | Measure-Object).Count; \
         $i=[Environment]::UserInteractive; \
         $e=([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator); \
         Write-Output ($f,$d,$rw,$rh,$m,$s,$hv,$fw,$vm,$hp,$svc,$sc,$i,$e,$lc,$cc -join '|')"
    )
}

fn windows_facts(root: &Path) -> Option<WinFacts> {
    let drive = root
        .canonicalize()
        .ok()
        .and_then(|path| path.as_os_str().to_str().map(str::to_owned))
        .and_then(|path| path.chars().next().filter(char::is_ascii_alphabetic))
        .unwrap_or('C');
    let script = windows_facts_script(drive);
    let output = run("powershell.exe", &["-NoProfile", "-Command", &script])?;
    parse_windows_facts(&output)
}

/// Reads one WMI boolean. A missing or null property stays unknown.
fn wmi_bool(field: &str) -> Option<bool> {
    match field.trim() {
        "True" => Some(true),
        "False" => Some(false),
        _ => None,
    }
}

/// Decides firmware virtualization from three independent signals.
///
/// `VirtualizationFirmwareEnabled` is the direct answer, but some firmware
/// reports it as false while hypervisor-based features work. A running
/// hypervisor is therefore proof enough. When the flag is false yet the CPU
/// still advertises VM extensions, the reading is contradictory: report an
/// unknown fact and let Doctor warn instead of telling the user to change a
/// BIOS setting that is already correct.
fn windows_virtualization(
    firmware: Option<bool>,
    supported: Option<bool>,
    hypervisor_present: bool,
) -> Option<bool> {
    if hypervisor_present || firmware == Some(true) {
        Some(true)
    } else if firmware == Some(false) && supported == Some(false) {
        Some(false)
    } else {
        None
    }
}

/// Parses the sixteen pipe-separated fields printed by the Windows probe.
fn parse_windows_facts(output: &str) -> Option<WinFacts> {
    let parts: Vec<&str> = output.split('|').collect();
    if parts.len() < 16 {
        return None;
    }
    let firmware = wmi_bool(parts[7]);
    let supported = wmi_bool(parts[8]);
    let hypervisor_present = wmi_bool(parts[9]) == Some(true);
    let virtualization = windows_virtualization(firmware, supported, hypervisor_present);
    let state = parts[5].trim();
    // The WHPX feature and firmware virtualization are separate facts. A
    // disabled feature must not be read as "VT-x is off in the firmware".
    let whpx = if state != "1" {
        WhpxState::Disabled
    } else if virtualization == Some(false) {
        WhpxState::NoHypervisor
    } else if parts[10].trim() == "Running" {
        WhpxState::Active
    } else {
        WhpxState::PendingReboot
    };
    let devices = parts[11].trim().parse::<usize>().unwrap_or(0);
    let logical = parts[14].trim().parse::<usize>().unwrap_or(0);
    let physical = parts[15].trim().parse::<usize>().unwrap_or(0);
    let width = parts[2].trim().parse::<u32>().ok();
    let height = parts[3].trim().parse::<u32>().ok();
    Some(WinFacts {
        filesystem: parts[0].to_owned(),
        color_depth: parts[1].trim().parse().unwrap_or(32),
        screen_resolution: match (width, height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
            _ => None,
        },
        logical_cpus: logical,
        physical_cpus: if physical == 0 { logical } else { physical },
        cpu_vendor: if parts[4].contains("Intel") {
            CpuVendor::Intel
        } else {
            CpuVendor::Amd
        },
        virtualization_enabled: virtualization,
        hyperv_hypervisor_enabled: parts[6].trim() == "1",
        whpx,
        sound_output: devices > 0,
        sound_input: devices > 0,
        desktop_session: parts[12].trim() == "True",
        elevated: parts[13].trim() == "True",
    })
}

fn filesystem(root: &Path) -> String {
    let Ok(mounts) = std::fs::read_to_string("/proc/mounts") else {
        return String::from("unknown");
    };
    let target = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    parse_mounts(&mounts, &target)
}

/// Returns the kind of the longest mount that contains `target`.
fn parse_mounts(mounts: &str, target: &Path) -> String {
    let best = mounts
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let _device = fields.next()?;
            let mount = fields.next()?;
            let kind = fields.next()?;
            let path = PathBuf::from(mount.replace("\\040", " "));
            target.starts_with(&path).then(|| (path, kind.to_owned()))
        })
        .max_by_key(|(path, _)| path.components().count());
    best.map_or_else(|| String::from("unknown"), |(_, kind)| kind)
}

fn cpu_vendor_from_proc() -> CpuVendor {
    let info = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    if info.contains("GenuineIntel") {
        CpuVendor::Intel
    } else {
        CpuVendor::Amd
    }
}

/// Counts logical processors and physical cores from `/proc/cpuinfo`.
///
/// Physical cores are the distinct `physical id` values; when the field is
/// absent (some virtualized and ARM hosts) the physical count falls back to
/// the logical count so the recommendation stays conservative.
fn linux_cpu_counts() -> (usize, usize) {
    let info = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let mut logical = 0usize;
    let mut physical = std::collections::BTreeSet::new();
    for line in info.lines() {
        let line = line.trim();
        if line.starts_with("processor") {
            logical += 1;
        } else if let Some(value) = line.strip_prefix("physical id")
            && let Some(value) = value.split(':').nth(1)
        {
            physical.insert(value.trim().to_owned());
        }
    }
    if physical.is_empty() {
        (logical, logical)
    } else {
        (logical, physical.len())
    }
}

/// Reads the current desktop resolution from `xrandr --query`, when the tool
/// is installed. Missing output means the resolution stays unknown and the
/// Configure step falls back to its 1920x1080 recommendation.
fn linux_screen_resolution() -> Option<(u32, u32)> {
    let output = run("xrandr", &["--query"])?;
    parse_xrandr_current(&output)
}

/// Parses the `current W x H` marker from `xrandr --query` output.
fn parse_xrandr_current(output: &str) -> Option<(u32, u32)> {
    for line in output.lines() {
        let rest = line.split("current").nth(1)?;
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if parts.len() >= 3 {
            let width = parts[0].parse::<u32>().ok()?;
            let height = parts[2].trim_end_matches(',').parse::<u32>().ok()?;
            if width > 0 && height > 0 {
                return Some((width, height));
            }
        }
    }
    None
}

fn elevated() -> bool {
    run("id", &["-u"]).as_deref() == Some("0")
}

/// Result of asking the Vulkan loader itself for physical devices.
#[derive(Default)]
struct DirectVulkan {
    loader: bool,
    /// An instance was created and enumeration succeeded, so a zero count is
    /// real rather than "we could not ask".
    probed: bool,
    count: usize,
    /// The Vulkan API version each visible physical device offers, in the
    /// order the loader enumerated them.
    versions: Vec<(u32, u32, u32)>,
}

/// Whether the platform Vulkan loader is present where drivers install it.
fn vulkan_loader_present() -> bool {
    if cfg!(windows) {
        Path::new("C:\\Windows\\System32\\vulkan-1.dll").is_file()
    } else {
        ["/usr/lib/libvulkan.so.1", "/usr/lib64/libvulkan.so.1"]
            .iter()
            .any(|path| Path::new(path).is_file())
    }
}

fn direct_vulkan_probe() -> DirectVulkan {
    let loader = vulkan_loader_present();
    // SAFETY: dlopen/dynamic loading follows ash's contract; the instance is
    // created and destroyed within this block and no Vulkan pointers escape.
    unsafe {
        let Ok(entry) = ash::Entry::load() else {
            return DirectVulkan {
                loader,
                ..DirectVulkan::default()
            };
        };
        use ash::vk;
        let app = vk::ApplicationInfo::default().api_version(vk::make_api_version(0, 1, 2, 0));
        let info = vk::InstanceCreateInfo::default().application_info(&app);
        let Ok(instance) = entry.create_instance(&info, None) else {
            return DirectVulkan {
                loader: true,
                ..DirectVulkan::default()
            };
        };
        // Enumeration errors leave `probed` false; an empty successful
        // enumeration is a genuine "no GPU", not an unknown.
        let devices = instance.enumerate_physical_devices();
        let probed = devices.is_ok();
        let devices = devices.unwrap_or_default();
        let versions = devices
            .iter()
            .map(|device| {
                let version = instance.get_physical_device_properties(*device).api_version;
                // VK_API_VERSION_*: major = 22 bits, minor = 10 bits, patch = 12 bits.
                (version >> 22, (version >> 12) & 0x3FF, version & 0xFFF)
            })
            .collect();
        DirectVulkan {
            loader: true,
            probed,
            count: devices.len(),
            versions,
        }
    }
}

#[derive(Default)]
struct Vulkan {
    loader: bool,
    probed: bool,
    devices: Vec<String>,
    identical_ids: bool,
    old_loader: bool,
    /// The Vulkan API version each visible device offers, as reported by
    /// `vulkaninfo --summary`.
    versions: Vec<(u32, u32, u32)>,
}

fn vulkan_probe() -> Vulkan {
    let loader = vulkan_loader_present();
    let Some(output) = run("vulkaninfo", &["--summary"]) else {
        return Vulkan {
            loader,
            ..Vulkan::default()
        };
    };
    let mut result = parse_vulkaninfo(&output);
    result.loader = loader;
    result.probed = true;
    result
}

/// Reads devices and the loader version from `vulkaninfo --summary` output.
fn parse_vulkaninfo(output: &str) -> Vulkan {
    let mut result = Vulkan::default();
    let mut ids = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("deviceName = ") {
            result.devices.push(name.trim().to_owned());
        }
        if let Some(id) = line.strip_prefix("deviceID = ") {
            ids.push(id.trim().to_owned());
        }
        if let Some(version) = line.strip_prefix("Vulkan instance version: ") {
            let mut parts = version.trim().split('.');
            let major = parts
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            let minor = parts
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            let patch = parts
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            result.old_loader = (major, minor, patch) < (1, 3, 207);
        }
        if let Some(version) = line.strip_prefix("apiVersion = ") {
            let mut parts = version.trim().split('.');
            let major = parts
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            let minor = parts
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            let patch = parts
                .next()
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(0);
            result.versions.push((major, minor, patch));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    result.identical_ids = ids.iter().any(|id| !seen.insert(id));
    if result.devices.is_empty() {
        result.devices = ids;
    }
    result
}

fn sound_probe(win: Option<&WinFacts>) -> Sound {
    if let Some(facts) = win {
        return Sound {
            output: facts.sound_output,
            input: facts.sound_input,
        };
    }
    let mut sound = Sound::default();
    if let Ok(entries) = std::fs::read_dir("/dev/snd") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            sound.output |= name.starts_with("pcmC") && name.contains('p');
            sound.input |= name.starts_with("pcmC") && name.contains('c');
        }
    }
    sound
}

#[derive(Default)]
struct Sound {
    output: bool,
    input: bool,
}

fn usb_devices_usable() -> bool {
    let Ok(entries) = std::fs::read_dir("/dev/bus/usb") else {
        return true;
    };
    let mut any = false;
    for bus in entries.flatten() {
        let Ok(devices) = std::fs::read_dir(bus.path()) else {
            continue;
        };
        for device in devices.flatten() {
            any = true;
            if !openable(&device.path().to_string_lossy()) {
                return false;
            }
        }
    }
    !any || host_setup::udev_rule_present()
}

fn run(program: &str, args: &[&str]) -> Option<String> {
    let mut command = Command::new(program);
    command.args(args);
    host_setup::no_console_window(&mut command);
    let output = command.output().ok()?;
    output
        .status
        .success()
        .then(|| crate::output::stdout(&output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs a real Vulkan driver"]
    fn direct_vulkan_probe_enumerates_a_gpu() {
        let probe = direct_vulkan_probe();
        // A host without a Vulkan loader (most CI runners) has nothing to
        // enumerate; only assert once the loader answered.
        if !probe.loader {
            eprintln!("skipping: no Vulkan loader on this host");
            return;
        }
        assert!(probe.probed, "could not enumerate physical devices");
        assert!(probe.count > 0, "no physical device found");
    }

    #[test]
    fn windows_facts_script_uses_the_fast_disk_query() {
        let script = windows_facts_script('C');
        assert!(script.contains("Win32_LogicalDisk"), "{script}");
        assert!(script.contains("DeviceID='C:'"), "{script}");
        assert!(!script.contains("Get-Volume"), "{script}");
        assert!(script.contains("VirtualizationFirmwareEnabled"), "{script}");
        assert!(script.contains("VMMonitorModeExtensions"), "{script}");
        assert!(script.contains("HypervisorPresent"), "{script}");
        assert!(script.contains("NumberOfLogicalProcessors"), "{script}");
        assert!(script.contains("NumberOfOfCores"), "{script}");
        assert!(script.contains("CurrentHorizontalResolution"), "{script}");
        assert!(script.contains("CurrentVerticalResolution"), "{script}");
    }

    #[test]
    fn windows_facts_parses_a_powershell_line() {
        let facts = parse_windows_facts(
            "NTFS|32|1920|1080|GenuineIntel|1|1|True|True|False|Running|2|True|True|8|4",
        )
        .expect("fixture");
        assert_eq!(facts.filesystem, "NTFS");
        assert_eq!(facts.color_depth, 32);
        assert_eq!(facts.screen_resolution, Some((1920, 1080)));
        assert_eq!(facts.logical_cpus, 8);
        assert_eq!(facts.physical_cpus, 4);
        assert_eq!(facts.cpu_vendor, CpuVendor::Intel);
        assert_eq!(facts.virtualization_enabled, Some(true));
        assert!(facts.hyperv_hypervisor_enabled);
        assert_eq!(facts.whpx, WhpxState::Active);
        assert!(facts.sound_output);
        assert!(facts.sound_input);
        assert!(facts.desktop_session);
        assert!(facts.elevated);
    }

    #[test]
    fn windows_facts_rejects_a_short_line() {
        assert!(parse_windows_facts("NTFS|32").is_none());
    }

    /// The firmware flag lies on some machines. Do not turn its false reading
    /// into a BIOS blocker when the CPU or a running hypervisor says otherwise.
    #[test]
    fn windows_virtualization_reads_independent_signals() {
        let cases = [
            (Some(true), Some(true), false, Some(true)),
            (Some(true), None, false, Some(true)),
            (None, Some(true), true, Some(true)),
            (Some(false), Some(true), true, Some(true)),
            (Some(false), Some(true), false, None),
            (None, Some(true), false, None),
            (Some(false), Some(false), false, Some(false)),
            (None, None, false, None),
        ];
        for (firmware, supported, hypervisor, expected) in cases {
            assert_eq!(
                windows_virtualization(firmware, supported, hypervisor),
                expected,
                "firmware={firmware:?} supported={supported:?} hypervisor={hypervisor}"
            );
        }
    }

    #[test]
    fn firmware_flag_false_with_hypervisor_is_not_no_hypervisor() {
        let facts = parse_windows_facts(
            "NTFS|32|1920|1080|GenuineIntel|1|1|False|True|True|Running|2|True|True|8|4",
        )
        .expect("fixture");
        assert_eq!(facts.virtualization_enabled, Some(true));
        assert!(facts.hyperv_hypervisor_enabled);
        assert_eq!(facts.whpx, WhpxState::Active);
    }

    #[test]
    fn windows_facts_state_matrix() {
        let cases = [
            (
                "NTFS|32|1280|720|GenuineIntel|1|1|True|True|False|Running|2|True|True|4|2",
                Some((WhpxState::Active, CpuVendor::Intel)),
            ),
            (
                "NTFS|32|1280|720|GenuineIntel|0|1|True|True|False|Running|0|False|False|4|2",
                Some((WhpxState::Disabled, CpuVendor::Intel)),
            ),
            (
                "NTFS|32|1280|720|AuthenticAMD|1|0|False|False|False|Running|1|True|False|4|2",
                Some((WhpxState::NoHypervisor, CpuVendor::Amd)),
            ),
            (
                "NTFS|32|1280|720|AuthenticAMD|1|1|True|True|False|Stopped|1|True|True|4|2",
                Some((WhpxState::PendingReboot, CpuVendor::Amd)),
            ),
            (
                "NTFS|32|1280|720|Garbage Vendor|1|1|True|True|False|Running|1|True|True|4|2",
                Some((WhpxState::Active, CpuVendor::Amd)),
            ),
            ("NTFS|32|GenuineIntel|1|True|Running|1", None),
            ("garbage", None),
            ("", None),
        ];
        for (line, expected) in cases {
            match (parse_windows_facts(line), expected) {
                (Some(facts), Some((whpx, vendor))) => {
                    assert_eq!(facts.whpx, whpx, "{line}");
                    assert_eq!(facts.cpu_vendor, vendor, "{line}");
                }
                (None, None) => {}
                _ => panic!("{line}: unexpected parse result"),
            }
        }
        let facts = parse_windows_facts(
            "exfat|bogus|notnum|notnum|GenuineIntel|1|0|True|True|False|Running|bogus|maybe|True|0|0\n",
        )
        .expect("extra fields and garbage numbers still parse");
        assert_eq!(facts.color_depth, 32);
        assert_eq!(facts.screen_resolution, None);
        assert_eq!(facts.logical_cpus, 0);
        assert_eq!(facts.physical_cpus, 0);
        assert!(!facts.sound_output);
        assert!(!facts.sound_input);
        assert!(!facts.desktop_session);
        assert!(facts.elevated);
    }

    #[test]
    fn filesystem_picks_the_longest_mount() {
        let mounts = "\
/dev/sda1 / ext4 rw 0 0
/dev/sdb1 /home btrfs rw 0 0
/dev/sdc1 /home/user/My\\040Folder xfs rw 0 0
tmpfs /run tmpfs rw 0 0
";
        assert_eq!(
            parse_mounts(mounts, Path::new("/home/user/My Folder/portable")),
            "xfs"
        );
        assert_eq!(parse_mounts(mounts, Path::new("/home/other")), "btrfs");
        assert_eq!(parse_mounts(mounts, Path::new("/")), "ext4");
        assert_eq!(parse_mounts(mounts, Path::new("/srv/data")), "ext4");
        assert_eq!(
            parse_mounts(mounts, Path::new("/home/user/My FolderX")),
            "btrfs"
        );
        assert_eq!(parse_mounts(mounts, Path::new("/home/user2/x")), "btrfs");
        assert_eq!(parse_mounts("", Path::new("/")), "unknown");
        assert_eq!(
            parse_mounts("garbage\n/dev/sda1\n", Path::new("/")),
            "unknown"
        );
    }

    #[test]
    fn vulkaninfo_parser_reads_names_and_ids() {
        let output = "\
==========
VULKANINFO
==========
Vulkan instance version: 1.3.280

GPU0:
    deviceName = NVIDIA GeForce RTX 4070
    deviceID = 0x2786
GPU1:
    deviceName = Intel(R) UHD Graphics 770
    deviceID = 0x4680
";
        let vulkan = parse_vulkaninfo(output);
        assert_eq!(
            vulkan.devices,
            [
                String::from("NVIDIA GeForce RTX 4070"),
                String::from("Intel(R) UHD Graphics 770")
            ]
        );
        assert!(!vulkan.identical_ids);
        assert!(!vulkan.old_loader);
        let ids_only = parse_vulkaninfo("    deviceID = 0x2786\n");
        assert_eq!(ids_only.devices, [String::from("0x2786")]);
        let empty = parse_vulkaninfo("");
        assert!(empty.devices.is_empty());
        assert!(!empty.probed);
    }

    #[test]
    fn vulkaninfo_parser_detects_identical_ids() {
        let identical = parse_vulkaninfo(
            "deviceName = A\ndeviceID = 0x2786\ndeviceName = B\ndeviceID = 0x2786\n",
        );
        assert!(identical.identical_ids);
        let distinct = parse_vulkaninfo("deviceID = 0x2786\ndeviceID = 0x4680\n");
        assert!(!distinct.identical_ids);
        let single = parse_vulkaninfo("deviceID = 0x2786\n");
        assert!(!single.identical_ids);
    }

    #[test]
    fn vulkaninfo_parser_flags_old_loader() {
        assert!(parse_vulkaninfo("Vulkan instance version: 1.3.206\n").old_loader);
        assert!(!parse_vulkaninfo("Vulkan instance version: 1.3.207\n").old_loader);
        assert!(!parse_vulkaninfo("Vulkan instance version: 1.4.0\n").old_loader);
        assert!(parse_vulkaninfo("Vulkan instance version: 1.2.999\n").old_loader);
        assert!(!parse_vulkaninfo("no version here\n").old_loader);
    }

    #[test]
    #[ignore = "needs a real host probe"]
    fn host_probe_reads_a_real_directory() {
        let facts = collect(Path::new("."));
        assert!(!facts.filesystem.is_empty());
        assert!(facts.gpu_count < 1_000);
    }

    #[test]
    fn xrandr_current_line_parses_resolution() {
        let sample = "Screen 0: minimum 320 x 200, current 2560 x 1440, maximum 7680 x 4320\n";
        assert_eq!(parse_xrandr_current(sample), Some((2560, 1440)));
        let trailing_comma =
            "Screen 0: minimum 320 x 200, current 1920 x 1080, maximum 7680 x 4320\n";
        assert_eq!(parse_xrandr_current(trailing_comma), Some((1920, 1080)));
        assert_eq!(parse_xrandr_current("no current line here"), None);
        assert_eq!(parse_xrandr_current("current garbage x y"), None);
        assert_eq!(parse_xrandr_current(""), None);
    }
}
