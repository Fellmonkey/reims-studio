//! Real host probes for the Doctor step. The previous launcher assumed most
//! of these facts (one GPU, Intel CPU, WHPX active), which made its verdict
//! reassuring but meaningless. Everything here is best-effort: a probe that
//! cannot run says so instead of guessing.
//!
//! On Windows all WMI queries are issued in one PowerShell process: starting
//! PowerShell nine times made a Doctor run take fourteen seconds.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use reims_core::prelude::{CpuVendor, HostOs};
use reims_platform::WhpxState;

use crate::output::read_trim_parse;

mod linux;
mod vulkan;
mod windows;

use linux::{
    cpu_vendor_from_proc, filesystem, linux_color_depth, linux_cpu_counts, linux_kvm_ignore_msrs,
    linux_screen_resolution, linux_udmabuf_list_limit, linux_virtualization_enabled,
    linux_xkbcommon_x11_present,
};

/// Whether `libxkbcommon-x11.so.0` is present for the GUI launch.
///
/// The boot path checks this before any window exists: winit dlopens
/// the library during GUI initialisation and panics when it is missing
/// (clean Xubuntu-class installs), so the in-GUI Doctor that names the
/// package would never render. `--cli doctor` reaches the same finding
/// headlessly through [`collect`].
#[cfg(target_os = "linux")]
pub(crate) fn xkbcommon_x11_present() -> bool {
    linux_xkbcommon_x11_present()
}
use vulkan::{direct_vulkan_probe, vulkan_probe};
use windows::{WinFacts, windows_facts};

/// Whether an optional environment value counts as set: present and
/// non-empty. An exported-but-empty `DISPLAY=` is not a session, the same
/// reading as the platform session predicate.
fn env_value_set(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| !value.is_empty())
}

/// Linux host-mutation paths and rules come from the platform layer's
/// host-mutation module: one source of truth for the probes here and the
/// elevated commands the app builds from them.
pub(crate) use reims_platform::host_mutations::{
    KVM_IGNORE_MSRS_FILE, MIN_TTL_FILE, UDEV_FILE, UDEV_RULE, UDMABUF_LIST_LIMIT_FILE,
};

/// The `kvm.ignore_msrs` module parameter (`Y`/`N`), or `None` when
/// it could not be read (module not loaded). The `host_setup` fix
/// offers itself only on a proven `Some(false)`, mirroring the
/// min_ttl fix's only-offer-when-wrong shape.
pub(crate) fn kvm_ignore_msrs() -> Option<bool> {
    linux_kvm_ignore_msrs()
}

/// The `udmabuf` `list_limit` module parameter, or `None` when the module
/// is not loaded or the parameter cannot be read.
pub(crate) fn udmabuf_list_limit() -> Option<u64> {
    linux_udmabuf_list_limit()
}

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
    /// The `udmabuf` `list_limit` module parameter. `None` when unknown.
    pub udmabuf_list_limit: Option<u64>,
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
    /// The host's own DNS servers, in the order a resolver walks them
    /// (`/etc/resolv.conf` on Linux/macOS, metric-ordered adapter
    /// servers on Windows). Empty when none are configured — or when
    /// the probe could not run, which [`Self::dns_probed`] separates.
    pub dns_servers: Vec<std::net::IpAddr>,
    /// Whether the DNS-server probe answered at all. An empty
    /// `dns_servers` with `dns_probed` set means the host configured
    /// none (Doctor warns for system DNS); without it, nothing is
    /// known.
    pub dns_probed: bool,
    /// Whether a Windows capture backend is usable: Npcap binaries
    /// installed (`wpcap.dll` + `Packet.dll`) or a TAP-Windows
    /// adapter registered. Windows only: `false` on every other
    /// host, where the Doctor's capture-driver rule never runs. Bridge
    /// networking mode needs one; NAT/off do not.
    pub capture_available: bool,
    /// Physical network adapters usable as packetbridge uplinks, as the
    /// crate enumerates them (empty when the probe could not run).
    /// On Linux the listing comes from sysfs, so the uplink picker and
    /// the bridge-prerequisite facts share one enumeration.
    pub network_adapters: Vec<NetworkAdapterFact>,
    /// Whether iproute2's `ip` command is on `PATH`. Linux only: the
    /// kernel-TAP bridge path creates/attaches TAPs and bridges with
    /// it; `false` on every other host, where the Doctor never reads it.
    pub linux_iproute2_present: bool,
    /// Whether `/dev/net/tun` exists. Linux only (QEMU opens the TAP
    /// device through it); `false` elsewhere.
    pub linux_tun_present: bool,
    /// Whether any kernel bridge interface exists (the shared
    /// `reimsbr0` or a user bridge). Linux only; `false` elsewhere.
    pub linux_bridge_present: bool,
}

/// One physical adapter as the packetbridge uplink picker needs it. A
/// launcher-side mirror of `reims_packetbridge::Adapter` (which carries
/// no `PartialEq`) so [`Facts`] keeps its derives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkAdapterFact {
    /// The stable selection key stored in `vm.toml` as the bridge
    /// uplink: the normalized GUID on Windows, the interface name on
    /// Linux. Resolution by this key lives in the packetbridge crate.
    pub key: String,
    /// Interface GUID in `{...}` form (stored in `vm.toml` as the
    /// bridge uplink). Empty on Linux, where interfaces have no GUID.
    pub guid: String,
    /// Interface alias (user-visible name). On Linux the interface name.
    pub name: String,
    /// `"Up"` or `"Disconnected"` (or the host's spelling).
    pub status: String,
    /// Transmit link speed, human-readable.
    pub speed: String,
    /// Whether the adapter is a WLAN device. Wireless uplinks are
    /// rejected by the packetbridge MVP; the picker shows them disabled.
    pub wireless: bool,
    /// Whether this is the loopback device. It stays listed (flagged)
    /// so the picker can present it disabled with its reason; bridge
    /// resolution always refuses it.
    pub loopback: bool,
    /// Whether this interface is itself a kernel bridge (Linux only;
    /// `false` on Windows). A bridge is a valid bridge-mode uplink.
    pub is_bridge: bool,
}

/// Maps the crate's adapter listing into [`NetworkAdapterFact`]s.
fn adapter_fact(adapter: &reims_packetbridge::Adapter) -> NetworkAdapterFact {
    NetworkAdapterFact {
        key: adapter.key.clone(),
        guid: adapter.guid.clone(),
        name: adapter.name.clone(),
        status: adapter.status.clone(),
        speed: adapter.speed.clone(),
        wireless: adapter.wireless,
        loopback: adapter.loopback,
        is_bridge: adapter.is_bridge,
    }
}

/// Whether `dir` holds both Npcap binaries. Pure over the directory, so
/// the probe is testable without a real Npcap install.
pub(crate) fn npcap_binaries_present(dir: &Path) -> bool {
    dir.join("wpcap.dll").is_file() && dir.join("Packet.dll").is_file()
}

/// Parses one `netsh bridge show adapter` row: whether the adapter
/// whose GUID token equals `guid` (any case) reports IsBridged = Yes.
/// The columns after the GUID are IfIndex-free: GUID, then the
/// possibly multi-word localized adapter name, then
/// IsBridged/Bridgeable/Compatibility — so IsBridged is the
/// third-from-last whitespace token. `None` when no row matches or
/// the token is neither `Yes` nor `No`. Pure over the text, so the
/// parse is tested without a real bridge.
#[cfg(any(not(target_os = "linux"), test))]
pub(crate) fn netsh_adapter_bridged(text: &str, guid: &str) -> Option<bool> {
    let want = guid.trim().to_lowercase();
    for line in text.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let Some(position) = tokens
            .iter()
            .position(|token| token.starts_with('{') && token.ends_with('}'))
        else {
            continue;
        };
        if tokens[position].to_lowercase() != want {
            continue;
        }
        if tokens.len() < 3 {
            return None;
        }
        return match tokens[tokens.len() - 3] {
            "Yes" => Some(true),
            "No" => Some(false),
            _ => None,
        };
    }
    None
}

/// Whether any registered TAP-Windows adapter is bridged with a
/// physical adapter in the Windows network bridge (`Some(true)`),
/// none is (`Some(false)`), or the question has no answer (no TAP
/// adapter, or the netsh probe failed → `None`). Raw fact with no
/// backend policy: the direct-TAP start path refuses on
/// `Some(false)` for its own VM even when Npcap also exists.
#[cfg(not(target_os = "linux"))]
pub(crate) fn tap_adapter_bridged() -> Option<bool> {
    let guids = reims_packetbridge::tap_adapter_guids();
    if guids.is_empty() {
        return None;
    }
    let text = crate::output::run_trimmed("netsh", &["bridge", "show", "adapter"])?;
    let mut saw_unbridged = false;
    for guid in &guids {
        match netsh_adapter_bridged(&text, guid) {
            Some(true) => return Some(true),
            Some(false) => saw_unbridged = true,
            None => {}
        }
    }
    saw_unbridged.then_some(false)
}

/// The `System32\Npcap` directory of this Windows host.
fn npcap_bin_dir() -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("WINDIR"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32").join("Npcap")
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
    // The Windows facts batch (one PowerShell process), the direct
    // ash enumeration and the vulkaninfo spawn are independent and
    // process/driver-bound: run them concurrently instead of paying
    // each one's latency in series (the Doctor wall clock).
    let (win, direct, vulkan) = std::thread::scope(|scope| {
        let win_thread = scope.spawn(move || if windows { windows_facts(root) } else { None });
        // Primary: load the system Vulkan loader ourselves. This is what
        // reims-ctl does; it needs no CLI tool and works when vulkaninfo is absent.
        let direct_thread = scope.spawn(direct_vulkan_probe);
        // Secondary: vulkaninfo, when the SDK happens to be installed, gives
        // device names and the loader version.
        let vulkan_thread = scope.spawn(vulkan_probe);
        (
            win_thread.join().unwrap_or(None),
            direct_thread.join().unwrap_or_default(),
            vulkan_thread.join().unwrap_or_default(),
        )
    });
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
    // Host DNS servers for the guest's host-DNS proxy: one platform
    // probe on every host (`resolv.conf` on Linux, metric-ordered
    // adapter servers on Windows), capped the same way everywhere.
    let (dns_servers, dns_probed) = reims_platform::probe_host_dns_servers();
    // One adapter enumeration feeds both the uplink picker and the
    // Linux bridge-prerequisite fact (any bridge present?), so the
    // Doctor and the picker can never disagree about the interfaces.
    let network_adapters: Vec<NetworkAdapterFact> = reims_packetbridge::list_adapters()
        .map(|adapters| adapters.iter().map(adapter_fact).collect())
        .unwrap_or_default();
    let linux_bridge_present = network_adapters.iter().any(|adapter| adapter.is_bridge);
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
        udmabuf_list_limit: if linux {
            linux_udmabuf_list_limit()
        } else {
            None
        },
        desktop_session: if linux {
            // Any graphical session variable counts, not the native-Wayland
            // predicate: an X11 or XWayland desktop is a session too. Empty
            // values count as unset, like every session check.
            env_value_set(std::env::var_os("WAYLAND_DISPLAY").as_deref())
                || env_value_set(std::env::var_os("DISPLAY").as_deref())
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
        dns_servers,
        dns_probed,
        // The capture-backend fact: Npcap binaries OR a registered
        // TAP-Windows adapter (packetbridge's `available()` probe, the
        // same one the bridge start gates on), so the Doctor rule and
        // the bridge plan can never disagree about reachability.
        // Windows only: elsewhere the fact stays false and the Doctor
        // rule, gated on Windows, never reads it. The adapter listing
        // comes from the packetbridge crate itself, so the Doctor and
        // the uplink picker share one enumeration.
        capture_available: windows
            && (npcap_binaries_present(&npcap_bin_dir())
                || reims_packetbridge::available().is_ok()),
        network_adapters,
        // Linux TAP bridge prerequisites (see the fields): probed only
        // on Linux, where the Doctor's bridge-linux rule reads them.
        linux_iproute2_present: linux && reims_platform::find_executable(&["ip"]).is_some(),
        linux_tun_present: linux && Path::new("/dev/net/tun").exists(),
        linux_bridge_present: linux && linux_bridge_present,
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

/// Device nodes under `dev_root` that belong to USB hubs
/// (`bDeviceClass == "09"`): the passthrough udev rule intentionally
/// excludes hubs, so the Doctor must not require them to be openable.
fn usb_hub_nodes(sysfs_root: &Path, dev_root: &Path) -> BTreeSet<PathBuf> {
    let Ok(entries) = std::fs::read_dir(sysfs_root) else {
        return BTreeSet::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let class = std::fs::read_to_string(path.join("bDeviceClass")).ok()?;
            if class.trim() != "09" {
                return None;
            }
            let bus = std::fs::read_to_string(path.join("busnum"))
                .ok()?
                .trim()
                .parse::<u32>()
                .ok()?;
            let device = std::fs::read_to_string(path.join("devnum"))
                .ok()?
                .trim()
                .parse::<u32>()
                .ok()?;
            Some(
                dev_root
                    .join(format!("{bus:03}"))
                    .join(format!("{device:03}")),
            )
        })
        .collect()
}

/// Whether every non-hub USB device node under `dev_root` is openable and the
/// upstream udev rule is installed when any such device exists. Pure over the
/// root paths and openability predicate so the hub-skip logic is testable
/// without a real `/dev/bus/usb`.
fn usb_devices_usable_in(
    dev_root: &Path,
    sysfs_root: &Path,
    device_openable: impl Fn(&Path) -> bool,
    rule_present: bool,
) -> bool {
    let Ok(entries) = std::fs::read_dir(dev_root) else {
        return true;
    };
    let hubs = usb_hub_nodes(sysfs_root, dev_root);
    let mut any = false;
    for bus in entries.flatten() {
        let Ok(devices) = std::fs::read_dir(bus.path()) else {
            continue;
        };
        for device in devices.flatten() {
            let path = device.path();
            if hubs.contains(&path) {
                continue;
            }
            any = true;
            if !device_openable(&path) {
                return false;
            }
        }
    }
    !any || rule_present
}

fn usb_devices_usable() -> bool {
    usb_devices_usable_in(
        Path::new("/dev/bus/usb"),
        Path::new("/sys/bus/usb/devices"),
        |path| openable(&path.to_string_lossy()),
        udev_rule_present(),
    )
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

    /// Empty-string display variables are not a session: the desktop fact
    /// only counts present-and-non-empty values.
    #[test]
    fn env_value_set_treats_empty_as_unset() {
        use super::env_value_set;
        use std::ffi::OsStr;

        let table = [
            (None, false),
            (Some(""), false),
            (Some(":0"), true),
            (Some("wayland-0"), true),
        ];
        for (value, expected) in table {
            assert_eq!(env_value_set(value.map(OsStr::new)), expected, "{value:?}");
        }
    }

    #[test]
    fn npcap_probe_needs_both_binaries() {
        use super::npcap_binaries_present;

        let dir = std::env::temp_dir().join(format!("reims-npcap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("npcap test dir");
        assert!(!npcap_binaries_present(&dir), "empty dir has no Npcap");
        std::fs::write(dir.join("wpcap.dll"), b"").expect("wpcap");
        assert!(!npcap_binaries_present(&dir), "one binary is not Npcap");
        std::fs::write(dir.join("Packet.dll"), b"").expect("packet");
        assert!(npcap_binaries_present(&dir), "both binaries mean Npcap");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn netsh_bridge_parse_reads_isbridged_by_guid() {
        use super::netsh_adapter_bridged;

        // Shaped like real `netsh bridge show adapter` output on a
        // localized Windows: multi-word adapter names, Yes/No last
        // columns (IsBridged, Bridgeable, Compatibility).
        let text = "\
             IfIndex GUID                                    Adapter Name                 IsBridged Bridgeable Compatibility
             ------ ---------------------------------------- ---------------------------- --------- ---------- -------------
             7       {4B03FA05-AD77-464B-8598-B5468E57A379}  Local Area Connection            Yes    Yes         disabled
             14      {7DBB31A8-618C-445E-8713-987F3BEB20A0}  Ethernet                         No     Yes         disabled
            ";
        assert_eq!(
            netsh_adapter_bridged(text, "{4b03fa05-ad77-464b-8598-b5468e57a379}"),
            Some(true),
            "case-insensitive GUID match, bridged row"
        );
        assert_eq!(
            netsh_adapter_bridged(text, "{7DBB31A8-618C-445E-8713-987F3BEB20A0}"),
            Some(false),
            "unbridged row"
        );
        assert_eq!(
            netsh_adapter_bridged(text, "{11111111-2222-3333-4444-555555555555}"),
            None,
            "unknown GUID"
        );
        assert_eq!(
            netsh_adapter_bridged("", "{4B03FA05-AD77-464B-8598-B5468E57A379}"),
            None
        );
    }

    #[test]
    fn adapter_fact_mirrors_the_crate_listing() {
        use super::adapter_fact;

        let adapter = reims_packetbridge::Adapter {
            key: String::from("12345678-9abc-def0-1122-334455667788"),
            index: 7,
            guid: String::from("{12345678-9abc-def0-1122-334455667788}"),
            name: String::from("Ethernet"),
            description: String::from("Intel I226"),
            status: String::from("Up"),
            speed: String::from("1 Gbps"),
            wireless: false,
            loopback: false,
            is_bridge: false,
            bridge_of: None,
            members: Vec::new(),
        };
        let fact = adapter_fact(&adapter);
        assert_eq!(fact.key, "12345678-9abc-def0-1122-334455667788");
        assert_eq!(fact.guid, "{12345678-9abc-def0-1122-334455667788}");
        assert_eq!(fact.name, "Ethernet");
        assert_eq!(fact.status, "Up");
        assert_eq!(fact.speed, "1 Gbps");
        assert!(!fact.wireless && !fact.loopback && !fact.is_bridge);
    }

    #[test]
    fn usb_hub_nodes_are_skipped_but_regular_devices_must_be_openable() {
        use super::usb_devices_usable_in;

        let directory = tempfile::tempdir().expect("temp dir");
        let sysfs_root = directory.path().join("sys");
        let dev_root = directory.path().join("dev");
        for (name, class, bus, dev) in [("usb1", "09", 1_u32, 1_u32), ("1-1", "00", 1, 2)] {
            let entry = sysfs_root.join(name);
            std::fs::create_dir_all(&entry).expect("sysfs entry");
            std::fs::write(entry.join("bDeviceClass"), class).expect("class");
            std::fs::write(entry.join("busnum"), bus.to_string()).expect("busnum");
            std::fs::write(entry.join("devnum"), dev.to_string()).expect("devnum");
            let node_dir = dev_root.join(format!("{bus:03}"));
            std::fs::create_dir_all(&node_dir).expect("usb bus");
            std::fs::write(node_dir.join(format!("{dev:03}")), b"").expect("usb node");
        }
        let regular = dev_root.join("001/002");
        assert!(
            usb_devices_usable_in(
                &dev_root,
                &sysfs_root,
                |path| path == regular.as_path(),
                true
            ),
            "hub nodes stay skipped even when only the regular device is openable"
        );
        assert!(
            !usb_devices_usable_in(
                &dev_root,
                &sysfs_root,
                |path| path != regular.as_path(),
                true
            ),
            "an unopenable regular device fails the probe"
        );
        assert!(
            !usb_devices_usable_in(&dev_root, &sysfs_root, |_| true, false),
            "a missing udev rule still fails when devices exist"
        );
        assert!(usb_devices_usable_in(
            &dev_root,
            &sysfs_root,
            |_| true,
            true
        ));
    }

    #[test]
    #[ignore = "needs a real host probe"]
    fn host_probe_reads_a_real_directory() {
        let facts = collect(Path::new("."));
        assert!(!facts.filesystem.is_empty());
        assert!(facts.gpu_count < 1_000);
    }
}
