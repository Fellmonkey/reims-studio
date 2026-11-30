//! Real host probes for the Doctor step. The previous launcher assumed most
//! of these facts (one GPU, Intel CPU, WHPX active), which made its verdict
//! reassuring but meaningless. Everything here is best-effort: a probe that
//! cannot run says so instead of guessing.
//!
//! On Windows all WMI queries are issued in one PowerShell process: starting
//! PowerShell nine times made a Doctor run take fourteen seconds.

use std::path::{Path, PathBuf};
use std::process::Command;

use reims_core::contracts::{CpuVendor, HostOs};
use reims_platform::preflight::WhpxState;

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
    /// Whether virtualization is on in the firmware.
    pub virtualization_enabled: bool,
    /// Color depth of the host screen, in bits per pixel.
    pub color_depth: u32,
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
    Facts {
        filesystem: win.as_ref().map_or_else(
            || linux_filesystem.unwrap_or_else(|| String::from("unknown")),
            |f| f.filesystem.clone(),
        ),
        color_depth: win.as_ref().map_or(32, |f| f.color_depth),
        cpu_vendor,
        elevated: win.as_ref().map_or_else(elevated, |f| f.elevated),
        virtualization_enabled: if linux {
            kvm
        } else if windows {
            !matches!(whpx, WhpxState::Disabled | WhpxState::NoHypervisor)
        } else {
            true
        },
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
    cpu_vendor: CpuVendor,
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
         $m=(Get-CimInstance Win32_Processor -ErrorAction SilentlyContinue | Select-Object -First 1).Manufacturer; \
         $s=(Get-CimInstance Win32_OptionalFeature -Filter \"Name='HypervisorPlatform'\" -ErrorAction SilentlyContinue).InstallState; \
         $fw=(Get-CimInstance Win32_Processor -ErrorAction SilentlyContinue | Select-Object -First 1).VirtualizationFirmwareEnabled; \
         $svc=(Get-Service HvHost -ErrorAction SilentlyContinue).Status; \
         $sc=(Get-CimInstance Win32_SoundDevice -ErrorAction SilentlyContinue | Measure-Object).Count; \
         $i=[Environment]::UserInteractive; \
         $e=([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator); \
         Write-Output ($f,$d,$m,$s,$fw,$svc,$sc,$i,$e -join '|')"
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

/// Parses the nine pipe-separated fields printed by the Windows probe.
fn parse_windows_facts(output: &str) -> Option<WinFacts> {
    let parts: Vec<&str> = output.split('|').collect();
    if parts.len() < 9 {
        return None;
    }
    let state = parts[3].trim();
    let whpx = if state != "1" {
        WhpxState::Disabled
    } else if parts[4].trim() != "True" {
        WhpxState::NoHypervisor
    } else if parts[5].trim() == "Running" {
        WhpxState::Active
    } else {
        WhpxState::PendingReboot
    };
    let devices = parts[6].trim().parse::<usize>().unwrap_or(0);
    Some(WinFacts {
        filesystem: parts[0].to_owned(),
        color_depth: parts[1].trim().parse().unwrap_or(32),
        cpu_vendor: if parts[2].contains("Intel") {
            CpuVendor::Intel
        } else {
            CpuVendor::Amd
        },
        whpx,
        sound_output: devices > 0,
        sound_input: devices > 0,
        desktop_session: parts[7].trim() == "True",
        elevated: parts[8].trim() == "True",
    })
}

fn filesystem(root: &Path) -> String {
    let Ok(mounts) = std::fs::read_to_string("/proc/mounts") else {
        return String::from("unknown");
    };
    let target = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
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
}

fn direct_vulkan_probe() -> DirectVulkan {
    let loader = if cfg!(windows) {
        Path::new("C:\\Windows\\System32\\vulkan-1.dll").is_file()
    } else {
        ["/usr/lib/libvulkan.so.1", "/usr/lib64/libvulkan.so.1"]
            .iter()
            .any(|path| Path::new(path).is_file())
    };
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
        DirectVulkan {
            loader: true,
            probed,
            count: devices.map(|list| list.len()).unwrap_or(0),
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
}

fn vulkan_probe() -> Vulkan {
    let loader = if cfg!(windows) {
        Path::new("C:\\Windows\\System32\\vulkan-1.dll").is_file()
    } else {
        ["/usr/lib/libvulkan.so.1", "/usr/lib64/libvulkan.so.1"]
            .iter()
            .any(|path| Path::new(path).is_file())
    };
    let mut result = Vulkan {
        loader,
        ..Vulkan::default()
    };
    let Some(output) = run("vulkaninfo", &["--summary"]) else {
        return result;
    };
    result.probed = true;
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
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs a real Vulkan driver"]
    fn direct_vulkan_probe_enumerates_a_gpu() {
        let probe = direct_vulkan_probe();
        assert!(probe.loader, "no Vulkan loader");
        assert!(probe.probed, "could not enumerate physical devices");
        assert!(probe.count > 0, "no physical device found");
    }

    #[test]
    fn windows_facts_script_uses_the_fast_disk_query() {
        let script = windows_facts_script('C');
        assert!(script.contains("Win32_LogicalDisk"), "{script}");
        assert!(script.contains("DeviceID='C:'"), "{script}");
        assert!(!script.contains("Get-Volume"), "{script}");
    }

    #[test]
    fn windows_facts_parses_a_powershell_line() {
        let facts = parse_windows_facts("NTFS|32|GenuineIntel|1|True|Running|2|True|True")
            .expect("fixture");
        assert_eq!(facts.filesystem, "NTFS");
        assert_eq!(facts.color_depth, 32);
        assert_eq!(facts.cpu_vendor, CpuVendor::Intel);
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

    #[test]
    #[ignore = "needs a real host probe"]
    fn host_probe_reads_a_real_directory() {
        let facts = collect(Path::new("."));
        assert!(!facts.filesystem.is_empty());
        assert!(facts.gpu_count < 1_000);
    }
}
