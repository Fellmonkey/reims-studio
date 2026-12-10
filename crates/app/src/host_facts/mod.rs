//! Real host probes for the Doctor step. The previous launcher assumed most
//! of these facts (one GPU, Intel CPU, WHPX active), which made its verdict
//! reassuring but meaningless. Everything here is best-effort: a probe that
//! cannot run says so instead of guessing.
//!
//! On Windows all WMI queries are issued in one PowerShell process: starting
//! PowerShell nine times made a Doctor run take fourteen seconds.

use std::path::Path;

use reims_core::prelude::{CpuVendor, HostOs};
use reims_platform::WhpxState;

use crate::output::read_trim_parse;

mod linux;
mod vulkan;
mod windows;

use linux::{
    cpu_vendor_from_proc, filesystem, linux_color_depth, linux_cpu_counts, linux_kvm_ignore_msrs,
    linux_screen_resolution, linux_virtualization_enabled, linux_xkbcommon_x11_present,
};
use vulkan::{direct_vulkan_probe, vulkan_probe};
use windows::{WinFacts, windows_facts};

/// Upstream's USB passthrough udev rule; `host_setup` writes it verbatim.
pub(crate) const UDEV_RULE: &str = "SUBSYSTEM==\"usb\", ENV{DEVTYPE}==\"usb_device\", ATTR{bDeviceClass}!=\"09\", GROUP=\"kvm\", MODE=\"0664\", TAG+=\"uaccess\"";
/// Where upstream's USB passthrough rule lives.
pub(crate) const UDEV_FILE: &str = "/etc/udev/rules.d/70-reims-ctl-usb.rules";
/// Sysfs switch the `lru_gen` min_ttl fix writes; also used by `host_setup`
/// to build that fix's command.
pub(crate) const MIN_TTL_FILE: &str = "/sys/kernel/mm/lru_gen/min_ttl_ms";
/// Sysfs switch for the `kvm.ignore_msrs` module parameter. A future
/// `host_setup` fix can reuse it the way the min_ttl fix reuses
/// [`MIN_TTL_FILE`].
pub(crate) const KVM_IGNORE_MSRS_FILE: &str = "/sys/module/kvm/parameters/ignore_msrs";

/// Whether upstream's USB passthrough rule is installed.
pub(crate) fn udev_rule_present() -> bool {
    std::fs::read_to_string(UDEV_FILE)
        .is_ok_and(|text| text.lines().any(|line| line.trim() == UDEV_RULE))
}

/// The name of the node's owning group, for the Doctor's /dev/udmabuf hint.
pub(crate) fn group_name(meta: &std::fs::Metadata) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let gid = meta.gid().to_string();
        std::fs::read_to_string("/etc/group")
            .ok()
            .and_then(|text| {
                text.lines().find_map(|line| {
                    let mut fields = line.split(':');
                    let name = fields.next()?;
                    fields.next()?;
                    (fields.next()? == gid).then(|| name.to_owned())
                })
            })
            .or(Some(gid))
    }
    #[cfg(not(unix))]
    {
        // No gid is exposed on this host, and callers treat `None` as unknown.
        let _ = meta;
        None
    }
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
    /// Color depth of the host screen, in bits per pixel. `None` when no
    /// probe could read it; Doctor warns instead of assuming 32.
    pub color_depth: Option<u32>,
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
    /// The `kvm.ignore_msrs` module parameter. `None` when the sysfs
    /// parameter could not be read (module not loaded); Doctor then
    /// treats it as unknown instead of guessing.
    pub kvm_ignore_msrs: Option<bool>,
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
    /// Output devices found. `None` when no device probe answered.
    pub sound_output: Option<bool>,
    /// Recording devices found. `None` when the probe cannot tell (the
    /// Windows sound-device count covers output devices only).
    pub sound_input: Option<bool>,
    /// Upstream's USB passthrough rule is installed.
    pub udev_rule_present: bool,
    /// The USB devices currently plugged in can be opened by this user.
    pub usb_devices_usable: bool,
    /// Current `vm.max_map_count`.
    pub vm_max_map_count: Option<u64>,
    /// MGLRU thrashing guard, in milliseconds.
    pub min_ttl_ms: Option<u64>,
    /// Whether `libxkbcommon-x11.so.0` is installed where the dynamic
    /// loader finds it. Linux only: `true` on every other host, where
    /// winit never loads it. Missing on Linux means the GUI panics at
    /// startup before any window opens.
    pub xkbcommon_x11_present: bool,
}

/// Primary (or first) monitor's mode from a platform enumeration, when it
/// carries a usable size. Pure, so the selection is tested on every host.
fn primary_monitor_resolution(monitors: &[reims_platform::MonitorInfo]) -> Option<(u32, u32)> {
    let monitor = reims_platform::pick_target_monitor(monitors, None)?;
    (monitor.width > 0 && monitor.height > 0).then_some((monitor.width, monitor.height))
}

/// Current desktop resolution for auto-resolution starts, without a full
/// fact collection.
///
/// Linux keeps its dedicated probe first (platform monitor enumeration,
/// then `xrandr`). Everywhere else the platform monitor enumeration is the
/// fallback, so auto-resolution is not dead on Windows: its primary
/// monitor's physical mode is the best estimate available there.
pub(crate) fn current_screen_resolution() -> Option<(u32, u32)> {
    #[cfg(target_os = "linux")]
    {
        linux_screen_resolution()
    }
    #[cfg(not(target_os = "linux"))]
    {
        primary_monitor_resolution(&reims_platform::enumerate_monitors())
    }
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
    let sound = sound_probe(win.as_ref(), windows);
    let kvm = openable("/dev/kvm");
    let udmabuf = openable("/dev/udmabuf");
    let linux_filesystem = if linux { Some(filesystem(root)) } else { None };
    // Branch on the OS flag, not on `win.is_some()`: a failed Windows facts
    // batch (blocked PowerShell) must not fall through to the Linux probes,
    // which would report Linux-shaped facts and invent blockers.
    let whpx = match (windows, win.as_ref()) {
        (_, Some(facts)) => facts.whpx,
        (true, None) => WhpxState::Unknown,
        (false, None) => WhpxState::Active,
    };
    let cpu_vendor = match win.as_ref() {
        Some(facts) => facts.cpu_vendor,
        None if windows => CpuVendor::Unknown,
        None => cpu_vendor_from_proc(),
    };
    let screen_resolution = match win.as_ref() {
        Some(facts) => facts.screen_resolution,
        None if linux => linux_screen_resolution(),
        None => None,
    };
    let color_depth = match win.as_ref() {
        Some(facts) => facts.color_depth,
        None if linux => linux_color_depth(),
        None => None,
    };
    let (logical_cpus, physical_cpus) = match win.as_ref() {
        Some(facts) => (facts.logical_cpus, facts.physical_cpus),
        None if windows => (0, 0),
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
        color_depth,
        screen_resolution,
        logical_cpus,
        physical_cpus,
        cpu_vendor,
        elevated: match win.as_ref() {
            Some(facts) => facts.elevated,
            None if windows => false,
            None => elevated(),
        },
        // Firmware capability comes from the CPU flags (`vmx`/`svm`); it is
        // not the same fact as being able to open `/dev/kvm`, which stays in
        // `kvm_accessible` below (group membership can lag until relogin
        // while virtualization is on in the firmware).
        virtualization_enabled: if linux {
            linux_virtualization_enabled()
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
        kvm_ignore_msrs: if linux { linux_kvm_ignore_msrs() } else { None },
        udmabuf_accessible: udmabuf,
        udmabuf_group: std::fs::metadata("/dev/udmabuf")
            .ok()
            .and_then(|meta| group_name(&meta)),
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
        udev_rule_present: udev_rule_present(),
        usb_devices_usable: usb_devices_usable(),
        vm_max_map_count: read_trim_parse("/proc/sys/vm/max_map_count"),
        min_ttl_ms: read_trim_parse(MIN_TTL_FILE),
        xkbcommon_x11_present: if linux {
            linux_xkbcommon_x11_present()
        } else {
            true
        },
    }
}

fn openable(path: &str) -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .is_ok()
}

fn elevated() -> bool {
    run("id", &["-u"]).as_deref() == Some("0")
}

fn sound_probe(win: Option<&WinFacts>, windows: bool) -> Sound {
    if let Some(facts) = win {
        return Sound {
            output: facts.sound_output,
            input: facts.sound_input,
        };
    }
    if windows {
        // The Windows facts batch failed: /dev/snd does not exist here, and
        // "no devices" would be a guessed negative, not an answer.
        return Sound::default();
    }
    let (mut output, mut input) = (false, false);
    if let Ok(entries) = std::fs::read_dir("/dev/snd") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            output |= name.starts_with("pcmC") && name.contains('p');
            input |= name.starts_with("pcmC") && name.contains('c');
        }
    }
    Sound {
        output: Some(output),
        input: Some(input),
    }
}

#[derive(Default)]
struct Sound {
    output: Option<bool>,
    input: Option<bool>,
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
    !any || udev_rule_present()
}

/// Bounded probe runner: a wedged tool degrades to "unknown" after
/// [`crate::output::PROBE_TIMEOUT`] instead of hanging the Doctor.
pub(super) fn run(program: &str, args: &[&str]) -> Option<String> {
    crate::output::run_trimmed(program, args)
}

#[cfg(test)]
mod tests {
    use crate::host_facts::collect;
    use crate::host_facts::primary_monitor_resolution;
    use std::path::Path;

    /// The shared selection helper behind both OS probes: primary monitor
    /// first, first monitor without a primary flag, zero sizes rejected.
    #[test]
    fn primary_monitor_resolution_prefers_primary_and_rejects_zero_sizes() {
        fn monitor(
            name: &str,
            width: u32,
            height: u32,
            primary: bool,
        ) -> reims_platform::MonitorInfo {
            reims_platform::MonitorInfo {
                name: name.to_owned(),
                width,
                height,
                scale_percent: 100,
                primary,
                x: 0,
                y: 0,
                work_width: width,
                work_height: height,
            }
        }
        let monitors = vec![
            monitor("HDMI-1", 1280, 720, false),
            monitor("eDP-1", 2560, 1440, true),
        ];
        assert_eq!(primary_monitor_resolution(&monitors), Some((2560, 1440)));
        // No primary flag: the first monitor is the documented fallback.
        let unflagged = vec![monitor("HDMI-1", 1280, 720, false)];
        assert_eq!(primary_monitor_resolution(&unflagged), Some((1280, 720)));
        assert_eq!(primary_monitor_resolution(&[]), None);
        let zero = vec![monitor("eDP-1", 0, 0, true)];
        assert_eq!(primary_monitor_resolution(&zero), None);
        let zero_height = vec![monitor("eDP-1", 1920, 0, true)];
        assert_eq!(primary_monitor_resolution(&zero_height), None);
    }

    #[test]
    #[ignore = "needs a real host probe"]
    fn host_probe_reads_a_real_directory() {
        let facts = collect(Path::new("."));
        assert!(!facts.filesystem.is_empty());
        assert!(facts.gpu_count < 1_000);
    }
}
