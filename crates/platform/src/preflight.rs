//! Pre-Flight Doctor: deterministic host checks and GPU selection policy.
//!
//! # Quick start
//!
//! ```
//! use reims_core::contracts::{CpuVendor, HostOs};
//! use reims_platform::preflight::{
//!     AudioInput, GpuInput, HostInput, LinuxInput, NetworkInput, PreflightDoctor, PreflightInput,
//!     VulkanInput, WhpxState,
//! };
//!
//! let input = PreflightInput {
//!     host: HostInput {
//!         os: HostOs::Windows,
//!         filesystem: String::from("NTFS"),
//!         available_memory_mib: 16_384,
//!         virtualization_enabled: Some(true),
//!         hyperv_hypervisor_enabled: true,
//!         whpx: WhpxState::Active,
//!         color_depth: Some(32),
//!         elevated: false,
//!         cpu_vendor: CpuVendor::Intel,
//!         desktop_session: true,
//!         windowed_vms: 0,
//!         hybrid_cpu: None,
//!         whpx_reset_partition: None,
//!         xkbcommon_x11: true,
//!     },
//!     linux: LinuxInput {
//!         kernel_release: None,
//!         kvm_accessible: false,
//!         kvm_ignore_msrs: Some(true),
//!         udmabuf_accessible: false,
//!         vm_max_map_count: Some(1_048_576),
//!         min_ttl_ms: Some(0),
//!         udev_rule_present: true,
//!         usb_devices_usable: true,
//!         amd_debug_kernel: false,
//!     },
//!     vulkan: VulkanInput {
//!         gpu_count: 1,
//!         identical_gpu_ids: false,
//!         old_vulkan_loader: false,
//!         vulkan_loader: true,
//!         vulkan_probed: true,
//!         vulkan_ge_13: Some(true),
//!         vulkan_min_version: Some((1, 3, 0)),
//!     },
//!     gpu: GpuInput {
//!         nvidia_gpu: false,
//!         amd_gpu: Some(false),
//!         planned_memory_mib: 8192,
//!         wayland_nvidia: false,
//!     },
//!     audio: AudioInput {
//!         audio_enabled: true,
//!         sound_output: Some(true),
//!         sound_input: Some(true),
//!     },
//!     network: NetworkInput {
//!         npcap_available: Some(true),
//!         linux_iproute2: Some(true),
//!         linux_tun_device: Some(true),
//!         linux_bridge_present: Some(true),
//!         linux_bridge_vms: 0,
//!     },
//! };
//! let report = PreflightDoctor.check(&input);
//! assert!(!report.has_blocker());
//! ```

use reims_core::contracts::{CpuVendor, HostOs};
use sysinfo::System;

use crate::cpu::CpuTopology;

/// Severity of one Pre-Flight finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Check passed.
    Ok,
    /// The VM can start with a degraded configuration or a documented workaround.
    Warning,
    /// The VM must not start.
    Blocker,
}

impl Level {
    /// Stable lowercase label used in human and machine-readable reports.
    pub fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warning => "warning",
            Self::Blocker => "blocker",
        }
    }
}

/// One Pre-Flight result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Stable check identifier.
    pub code: &'static str,
    /// Severity of the result.
    pub level: Level,
    /// User-facing explanation in English. This stays the canonical
    /// rendering for logs and the CLI; the UI may re-render the same
    /// check from `variant`/`params` in the active locale (see
    /// `reims_studio::ui::doctor`), so the two never drift apart in
    /// structure — only in language.
    pub message: String,
    /// Sub-variant of this code+level with its own wording (for example
    /// the three WHPX blockers), or empty when code+level already
    /// identifies the text. Together with `params` this is everything a
    /// localized rendering needs; the English `message` above is the
    /// fallback when no translation exists.
    pub variant: &'static str,
    /// Interpolation values for the localized rendering, by name.
    pub params: Vec<(String, String)>,
}

impl Finding {
    fn new(code: &'static str, level: Level, message: impl Into<String>) -> Self {
        Self {
            code,
            level,
            message: message.into(),
            variant: "",
            params: Vec::new(),
        }
    }

    /// A finding whose wording has variants under one code, or carries
    /// interpolation values for a localized rendering.
    fn keyed(
        code: &'static str,
        level: Level,
        variant: &'static str,
        message: impl Into<String>,
        params: Vec<(String, String)>,
    ) -> Self {
        Self {
            code,
            level,
            message: message.into(),
            variant,
            params,
        }
    }
}

/// State of `WHvGetCapability(HypervisorPresent)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhpxState {
    /// WHPX is active.
    Active,
    /// WHPX is installed but a reboot is required.
    PendingReboot,
    /// WHPX is disabled.
    Disabled,
    /// The feature is on, but virtualization is off in the PC's firmware.
    NoHypervisor,
    /// The host probe failed, so the WHPX state is unknown. Distinct from
    /// `Disabled`: an unknown state warns instead of blocking startup on a
    /// guessed feature state.
    Unknown,
}

/// GPU selection decided by Pre-Flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuSelection {
    /// One GPU: do not override the host loader.
    Default,
    /// Different GPU IDs: set `VK_LOADER_DEVICE_SELECT` and the host-specific variable.
    LoaderVariable,
    /// Identical GPU IDs or an old loader: use `vk-gpu-select`.
    FallbackLayer,
    /// A layer would be needed but elevation makes the loader ignore it.
    BlockedByElevation,
}

/// All host facts needed by the Pre-Flight Doctor, grouped by the probe that
/// produced them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightInput {
    /// Machine-wide facts: OS, storage, memory, virtualization, elevation,
    /// CPU and the desktop session.
    pub host: HostInput,
    /// Linux-only kernel, device node, sysctl and USB facts.
    pub linux: LinuxInput,
    /// Vulkan loader and device visibility.
    pub vulkan: VulkanInput,
    /// GPU and memory facts behind the map-count note and the Wayland warning.
    pub gpu: GpuInput,
    /// Guest audio setting and the host's audio devices.
    pub audio: AudioInput,
    /// Packetbridge networking facts (Npcap on Windows).
    pub network: NetworkInput,
}

/// Machine-wide host facts that every check may need.
///
/// There is no `Default`: a guessed [`WhpxState`] would silently invent a
/// WHPX state. A failed probe is [`WhpxState::Unknown`], stated explicitly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInput {
    /// Host operating system.
    pub os: HostOs,
    /// Filesystem label of the portable folder.
    pub filesystem: String,
    /// Available RAM in MiB, from [`available_memory_mib`] or an injected value.
    pub available_memory_mib: u64,
    /// Whether virtualization is enabled in BIOS or UEFI. `None` means the
    /// probe could not tell, which is a warning rather than a false blocker:
    /// some firmware reports the flag as off even while VT-x or SVM works.
    pub virtualization_enabled: Option<bool>,
    /// Whether the `Microsoft-Hyper-V-Hypervisor` feature is enabled. WHPX
    /// cannot create virtual processors without it, even when the
    /// HypervisorPlatform feature is on.
    pub hyperv_hypervisor_enabled: bool,
    /// WHPX capability state on Windows.
    pub whpx: WhpxState,
    /// Host color depth in bits per pixel. `None` when no probe could
    /// read it (e.g. a Wayland session without `xdpyinfo`): the Doctor
    /// then warns "unknown" instead of inventing a passing depth.
    pub color_depth: Option<u32>,
    /// Whether the launcher runs elevated.
    pub elevated: bool,
    /// CPU vendor of the host.
    pub cpu_vendor: CpuVendor,
    /// Whether this process has a signed-in desktop session.
    pub desktop_session: bool,
    /// Number of configured VMs that would open a reims-vgpu window.
    pub windowed_vms: usize,
    /// Hybrid CPU topology when already probed; `None` falls back to a live
    /// probe so the Doctor still reports hybrid hosts without app changes.
    pub hybrid_cpu: Option<CpuTopology>,
    /// Whether `WinHvPlatform.dll` exports `WHvResetPartition`. `None` probes
    /// live; Windows 10 builds without it need the cold-reboot workaround.
    pub whpx_reset_partition: Option<bool>,
    /// Whether `libxkbcommon-x11.so.0` is present where the dynamic loader
    /// finds it (Linux only). winit's `xkbcommon-dl` dlopens it during GUI
    /// initialisation, so on a clean install without the
    /// `libxkbcommon-x11-0` package the launcher panics before any window
    /// opens. Non-Linux probes set `true`: the library is irrelevant there.
    pub xkbcommon_x11: bool,
}

/// Linux-only facts. Windows probes leave every field empty, so the only one
/// the advisory rules read on both hosts is [`LinuxInput::amd_debug_kernel`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinuxInput {
    /// Kernel release string, for example `7.2.0-generic`.
    pub kernel_release: Option<String>,
    /// Whether `/dev/kvm` is readable and writable.
    pub kvm_accessible: bool,
    /// The `kvm.ignore_msrs` module parameter: whether the kernel ignores
    /// MSR accesses it does not handle. `None` means unknown — the sysfs
    /// parameter could not be read (module not loaded, or not readable).
    pub kvm_ignore_msrs: Option<bool>,
    /// Whether `/dev/udmabuf` is readable and writable.
    pub udmabuf_accessible: bool,
    /// Current `vm.max_map_count`.
    pub vm_max_map_count: Option<u64>,
    /// MGLRU thrashing guard in milliseconds.
    pub min_ttl_ms: Option<u64>,
    /// Whether upstream's USB udev rule is installed.
    pub udev_rule_present: bool,
    /// Whether the plugged-in USB devices can be opened by this user.
    pub usb_devices_usable: bool,
    /// Whether an AMD KDK debug kernel is running.
    pub amd_debug_kernel: bool,
}

/// Vulkan loader and device visibility, as probed on the host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VulkanInput {
    /// Number of Vulkan GPUs visible to the host loader.
    pub gpu_count: usize,
    /// Whether two GPUs report the same VID:DID pair.
    pub identical_gpu_ids: bool,
    /// Whether the Vulkan loader is too old for device selection.
    pub old_vulkan_loader: bool,
    /// Whether the host has a Vulkan loader at all.
    pub vulkan_loader: bool,
    /// Whether the GPU list was actually probed (`vulkaninfo` available).
    pub vulkan_probed: bool,
    /// Whether every visible GPU offers Vulkan >= 1.3, the version
    /// reims-vgpu requires. `None` when it could not be read.
    pub vulkan_ge_13: Option<bool>,
    /// The lowest Vulkan API version among the visible GPUs, when known.
    pub vulkan_min_version: Option<(u32, u32, u32)>,
}

/// GPU and memory facts behind the map-count advisory and the Wayland warning.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GpuInput {
    /// Whether an NVIDIA GPU is present, where the map-count note applies.
    pub nvidia_gpu: bool,
    /// Whether an AMD GPU is present, which is what the `/dev/udmabuf`
    /// requirement applies to. `None` when the GPU probe did not answer, so
    /// the udmabuf rule warns instead of blocking a possibly Intel/NVIDIA host.
    pub amd_gpu: Option<bool>,
    /// Memory of the largest configured VM, for the map-count note.
    pub planned_memory_mib: u64,
    /// Whether Wayland is combined with an NVIDIA GPU.
    pub wayland_nvidia: bool,
}

/// Guest audio setting and the host's audio devices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioInput {
    /// Whether guest audio is enabled.
    pub audio_enabled: bool,
    /// Whether the host has an audio output device. `None` when the probe
    /// could not enumerate devices (notably a failed Windows facts batch).
    pub sound_output: Option<bool>,
    /// Whether the host has a recording device (a microphone). `None` when
    /// the probe cannot tell: the Windows `Win32_SoundDevice` count covers
    /// output devices only, so input stays unknown there instead of mirroring
    /// the output answer.
    pub sound_input: Option<bool>,
}

/// Packetbridge networking facts. The bridge mode forwards guest frames
/// through Npcap capture on a physical uplink, so the Windows-only
/// `npcap` rule judges it; every other mode (NAT, off) runs without it,
/// which is why a missing Npcap only warns here — the bridge *plan*
/// refuses at VM start instead of the Doctor blocking every VM.
///
/// On Linux bridge mode instead attaches the guest NIC to a kernel TAP
/// device on a host bridge, so the `bridge-linux` rule judges the TAP
/// prerequisites (iproute2, `/dev/net/tun`, a bridge interface). That
/// rule only speaks when at least one stored VM actually uses bridge
/// mode (`linux_bridge_vms > 0`, supplied by the app layer, which owns
/// the VM list): a NAT-only Linux host is never warned about bridges
/// it does not use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetworkInput {
    /// Whether Npcap binaries are installed (`wpcap.dll`/`Packet.dll`
    /// under `System32\Npcap`). `None` when no probe could tell (a
    /// non-Windows host never asks), which warns as unknown rather than
    /// inventing either answer.
    pub npcap_available: Option<bool>,
    /// Whether iproute2's `ip` command is on `PATH` (Linux TAP path).
    /// `None` off Linux / when unprobed, which counts as missing.
    pub linux_iproute2: Option<bool>,
    /// Whether `/dev/net/tun` exists (Linux TAP path). `None` off
    /// Linux / when unprobed, which counts as missing.
    pub linux_tun_device: Option<bool>,
    /// Whether any kernel bridge interface exists (the shared
    /// `reimsbr0` or a user bridge the VM selected as uplink). `None`
    /// off Linux / when unprobed, which counts as missing.
    pub linux_bridge_present: Option<bool>,
    /// How many stored VMs run in bridge mode (the app layer's count;
    /// `0` outside a real diagnose run, which keeps the rule silent).
    pub linux_bridge_vms: usize,
}

/// Result of all Pre-Flight checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightReport {
    /// Findings in check order.
    pub findings: Vec<Finding>,
    /// Legacy video-decode escape hatch from `manifest.json`. No check sets
    /// it now that the issue it worked around (reims-vgpu #142) is closed.
    pub disable_video_decode: bool,
    /// Whether the UI may switch from `tiny-skia` to `wgpu`.
    pub allow_wgpu: bool,
    /// Selected GPU override strategy.
    pub gpu_selection: GpuSelection,
}

impl PreflightReport {
    /// Returns true when at least one check blocks startup.
    pub fn has_blocker(&self) -> bool {
        self.counts().0 > 0
    }

    /// Returns the number of blockers, warnings and passing checks.
    ///
    /// The tuple is `(blockers, warnings, ok)`; the UI renders the same
    /// counters in the Doctor and on the dashboard.
    pub fn counts(&self) -> (usize, usize, usize) {
        let mut blockers = 0;
        let mut warnings = 0;
        let mut ok = 0;
        for finding in &self.findings {
            match finding.level {
                Level::Blocker => blockers += 1,
                Level::Warning => warnings += 1,
                Level::Ok => ok += 1,
            }
        }
        (blockers, warnings, ok)
    }
}

/// Runs the host checks against injected facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PreflightDoctor;

/// Findings collected by the rules, plus the policy decisions they make.
struct CheckContext {
    findings: Vec<Finding>,
    /// Whether the video-decode property from `manifest.json` must be set.
    disable_video_decode: bool,
    /// GPU override chosen by [`select_gpu`] before the rules run.
    gpu_selection: GpuSelection,
}

impl CheckContext {
    fn new(input: &PreflightInput) -> Self {
        Self {
            findings: Vec::new(),
            disable_video_decode: false,
            gpu_selection: select_gpu(input),
        }
    }

    fn push(&mut self, finding: Finding) {
        self.findings.push(finding);
    }
}

/// One Pre-Flight rule: reads facts from `input` and appends its findings.
type Rule = fn(&PreflightInput, &mut CheckContext);

/// Rules every host runs before its OS-specific block.
const COMMON_RULES: &[Rule] = &[
    host_rule,
    filesystem_rule,
    memory_rule,
    virtualization_rule,
    hybrid_cpu_rule,
    xkbcommon_x11_rule,
];

/// Rules that only Windows runs.
const WINDOWS_RULES: &[Rule] = &[
    whpx_rule,
    hyperv_hypervisor_rule,
    whpx_reset_rule,
    npcap_rule,
];

/// Rules that only Linux runs: the kernel and its device nodes.
const LINUX_RULES: &[Rule] = &[
    kernel_rule,
    kvm_rule,
    kvm_ignore_msrs_rule,
    udmabuf_rule,
    bridge_linux_rule,
];

/// Renderer and GPU visibility rules, run on every host after the OS block.
const RENDER_RULES: &[Rule] = &[color_depth_rule, vulkan_rule];

/// Linux host tuning and USB rules, run after the renderer block.
const LINUX_TUNING_RULES: &[Rule] = &[map_count_rule, min_ttl_rule, usb_rule];

/// Audio, desktop and GPU policy rules, run last on every host.
const POLICY_RULES: &[Rule] = &[
    audio_rule,
    desktop_rule,
    gpu_rule,
    wayland_rule,
    amd_debug_rule,
];

/// One ordered step of the pipeline: its common rules run, then those of the OS.
struct Phase {
    /// Rules that run on every host.
    common: &'static [Rule],
    /// Rules that run only on Windows.
    windows: &'static [Rule],
    /// Rules that run only on Linux.
    linux: &'static [Rule],
}

impl Phase {
    fn os_rules(&self, os: HostOs) -> &'static [Rule] {
        match os {
            HostOs::Windows => self.windows,
            HostOs::Linux => self.linux,
        }
    }
}

/// The whole pipeline in order: adding a rule is one table entry.
const PHASES: &[Phase] = &[
    Phase {
        common: COMMON_RULES,
        windows: WINDOWS_RULES,
        linux: LINUX_RULES,
    },
    Phase {
        common: RENDER_RULES,
        windows: &[],
        linux: &[],
    },
    Phase {
        common: &[],
        windows: &[],
        linux: LINUX_TUNING_RULES,
    },
    Phase {
        common: POLICY_RULES,
        windows: &[],
        linux: &[],
    },
];

fn run(rules: &[Rule], input: &PreflightInput, context: &mut CheckContext) {
    for rule in rules {
        rule(input, context);
    }
}

impl PreflightDoctor {
    /// Evaluates `input` without touching the host.
    pub fn check(&self, input: &PreflightInput) -> PreflightReport {
        let mut context = CheckContext::new(input);
        for phase in PHASES {
            run(phase.common, input, &mut context);
            run(phase.os_rules(input.host.os), input, &mut context);
        }
        PreflightReport {
            findings: context.findings,
            disable_video_decode: context.disable_video_decode,
            allow_wgpu: input.host.color_depth.is_some_and(|depth| depth >= 24),
            gpu_selection: context.gpu_selection,
        }
    }
}

fn host_rule(input: &PreflightInput, context: &mut CheckContext) {
    let os = input.host.os;
    context.push(Finding::new(
        "host",
        Level::Ok,
        format!(
            "{os:?} host; x86-64 VMs run on {}",
            if os == HostOs::Linux { "KVM" } else { "WHPX" }
        ),
    ));
}

fn filesystem_rule(input: &PreflightInput, context: &mut CheckContext) {
    context.push(filesystem_check(&input.host.filesystem));
}

fn memory_rule(input: &PreflightInput, context: &mut CheckContext) {
    context.push(memory_check(input.host.available_memory_mib));
}

fn virtualization_rule(input: &PreflightInput, context: &mut CheckContext) {
    let finding = match input.host.virtualization_enabled {
        Some(true) => Finding::new("virtualization", Level::Ok, "Virtualization is enabled."),
        Some(false) => Finding::new(
            "virtualization",
            Level::Blocker,
            "Enable VT-x or SVM in BIOS or UEFI.",
        ),
        None => Finding::new(
            "virtualization",
            Level::Warning,
            "Firmware virtualization could not be confirmed; check VT-x or SVM in BIOS or UEFI.",
        ),
    };
    context.push(finding);
}

/// Hybrid Intel hosts get an advisory note: the launcher pins the QEMU
/// process to the safe cores, so the Doctor only reports the topology.
fn hybrid_cpu_rule(input: &PreflightInput, context: &mut CheckContext) {
    let topology = match &input.host.hybrid_cpu {
        Some(topology) => *topology,
        None => CpuTopology::probe(),
    };
    if !topology.has_hybrid {
        return;
    }
    let tiers = if topology.lpe_cores > 0 {
        format!(
            "{}P+{}E+{}LP-E",
            topology.p_cores, topology.e_cores, topology.lpe_cores
        )
    } else {
        format!("{}P+{}E", topology.p_cores, topology.e_cores)
    };
    context.push(Finding::new(
        "cpu_hybrid",
        Level::Ok,
        format!("Hybrid CPU ({tiers}): the launcher pins the QEMU process to the safe cores."),
    ));
}

/// `libxkbcommon-x11.so.0` is dlopen'ed by winit's `xkbcommon-dl` while the
/// GUI initialises, before any window opens. This is a common rule gated on
/// Linux, like [`whpx_reset_rule`]'s Windows gate inside the rules: the
/// library only exists on Linux, and non-Linux probes report it present.
///
/// Missing is a Blocker, not a Warning: both render paths (wgpu and the
/// tiny-skia fallback) go through winit, so there is no degraded mode to
/// fall back to — the launcher panics at startup either way. Observed live
/// on a clean Xubuntu 24.04 install: `Library libxkbcommon-x11.so could not
/// be loaded`, from the absent `libxkbcommon-x11-0` package.
fn xkbcommon_x11_rule(input: &PreflightInput, context: &mut CheckContext) {
    if input.host.os != HostOs::Linux {
        return;
    }
    if input.host.xkbcommon_x11 {
        context.push(Finding::new(
            "xkbcommon_x11",
            Level::Ok,
            "libxkbcommon-x11.so.0 is installed; winit can load the X11 keyboard extension.",
        ));
    } else {
        context.push(Finding::new(
            "xkbcommon_x11",
            Level::Blocker,
            "libxkbcommon-x11.so.0 is missing: the GUI panics at startup before any window opens. Install libxkbcommon-x11-0 (on Debian/Ubuntu: sudo apt install libxkbcommon-x11-0).",
        ));
    }
}

fn whpx_rule(input: &PreflightInput, context: &mut CheckContext) {
    context.push(whpx_check(input.host.whpx));
}

/// WHPX runs on the Windows Hyper-V hypervisor itself. When the
/// `Microsoft-Hyper-V-Hypervisor` feature is off, QEMU's WHPX backend fails to
/// create virtual processors (`whpx_init_vcpu failed: Invalid argument`) even
/// though the HypervisorPlatform feature looks enabled.
fn hyperv_hypervisor_rule(input: &PreflightInput, context: &mut CheckContext) {
    if input.host.whpx != WhpxState::Disabled
        && input.host.whpx != WhpxState::Unknown
        && !input.host.hyperv_hypervisor_enabled
    {
        context.push(Finding::new(
            "hyperv_hypervisor",
            Level::Blocker,
            "Enable the Microsoft Hyper-V Hypervisor feature and reboot (dism /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all).",
        ));
    }
}

/// Windows 10 builds whose `WinHvPlatform.dll` lacks `WHvResetPartition`
/// (e.g. 19045) cannot warm-reboot inside the guest: QEMU exits with
/// `-no-reboot` and the VM must be cold-restarted. Upstream guards the call,
/// but the workaround is worth knowing about before the first reboot.
fn whpx_reset_rule(input: &PreflightInput, context: &mut CheckContext) {
    if input.host.os != HostOs::Windows {
        return;
    }
    let has_reset = match input.host.whpx_reset_partition {
        Some(value) => value,
        None => probe_whpx_reset_partition(),
    };
    if !has_reset {
        context.push(Finding::new(
            "whpx_reset",
            Level::Warning,
            "This Windows build lacks WHvResetPartition: rebooting macOS restarts the whole VM (cold-reboot workaround).",
        ));
    }
}

/// Probes whether `WinHvPlatform.dll` exports `WHvResetPartition`. Falls back
/// to "present" when the library cannot be loaded (WHPX is not installed, so
/// there is nothing to warn about).
#[cfg(windows)]
#[allow(unsafe_code)]
fn probe_whpx_reset_partition() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    unsafe {
        // SAFETY: the module is never freed, and the proc address is only checked for presence (never called), so it stays valid for the probe's use.
        let module = LoadLibraryW(windows_sys::core::w!("WinHvPlatform.dll"));
        if module.is_null() {
            return true;
        }
        GetProcAddress(module, windows_sys::core::s!("WHvResetPartition")).is_some()
    }
}

#[cfg(not(windows))]
fn probe_whpx_reset_partition() -> bool {
    true
}

/// Npcap backs bridge networking mode only: NAT and off VMs run fine
/// without it, so its absence is a Warning here, never a Blocker — the
/// bridge plan refuses at VM start with the actionable message. Like
/// [`whpx_reset_rule`], a present Npcap stays silent (no Ok row), so a
/// healthy host's finding order is unchanged. `None` (the probe could
/// not tell) warns as unknown rather than inventing installed/missing.
fn npcap_rule(input: &PreflightInput, context: &mut CheckContext) {
    if input.host.os != HostOs::Windows {
        return;
    }
    match input.network.npcap_available {
        Some(true) => {}
        Some(false) => context.push(Finding::keyed(
            "npcap",
            Level::Warning,
            "missing",
            "Npcap is not installed: bridge networking mode is unavailable \
             (NAT and off modes are unaffected). Install Npcap to bridge a \
             guest to a physical uplink.",
            Vec::new(),
        )),
        None => context.push(Finding::keyed(
            "npcap",
            Level::Warning,
            "unknown",
            "Npcap presence could not be verified: bridge networking mode \
             may be unavailable. NAT and off modes are unaffected.",
            Vec::new(),
        )),
    }
}

/// Linux bridge networking runs the guest NIC over a kernel TAP device
/// attached to a host bridge — no capture stack, hence no `npcap` rule
/// here. The path still needs host prerequisites: iproute2 (`ip`), the
/// `/dev/net/tun` device, and a bridge interface to attach to (the
/// shared `reimsbr0` the `bridge-prepare` fix creates, or a bridge the
/// user picked as uplink). Like the Npcap warning this never blocks
/// (NAT/off VMs start fine — the bridge start itself refuses with the
/// actionable sentence), and it stays silent when every prerequisite
/// is present, exactly like a present Npcap. It also stays silent when
/// no stored VM uses bridge mode (`linux_bridge_vms == 0`): warning a
/// NAT-only host about bridges it never asked for would be noise.
fn bridge_linux_rule(input: &PreflightInput, context: &mut CheckContext) {
    let count = input.network.linux_bridge_vms;
    if count == 0 {
        return;
    }
    let mut missing: Vec<&'static str> = Vec::new();
    if input.network.linux_iproute2 != Some(true) {
        missing.push("iproute2 (ip command)");
    }
    if input.network.linux_tun_device != Some(true) {
        missing.push("/dev/net/tun device");
    }
    if input.network.linux_bridge_present != Some(true) {
        missing.push("a bridge interface (the bridge-prepare fix creates reimsbr0)");
    }
    if missing.is_empty() {
        return;
    }
    let missing_text = missing.join(", ");
    context.push(Finding::keyed(
        "bridge-linux",
        Level::Warning,
        "missing",
        format!(
            "{count} VM(s) use bridge networking, but Linux TAP bridge prerequisites \
             are missing: {missing_text}. NAT and off modes work; apply the \
             bridge-prepare fix or install the missing pieces.",
        ),
        vec![
            (String::from("count"), count.to_string()),
            (String::from("missing"), missing_text),
        ],
    ));
}

fn color_depth_rule(input: &PreflightInput, context: &mut CheckContext) {
    let (depth_finding, wgpu_finding) = color_depth_findings(input.host.color_depth);
    context.push(depth_finding);
    if let Some(finding) = wgpu_finding {
        context.push(finding);
    }
}

fn kernel_rule(input: &PreflightInput, context: &mut CheckContext) {
    match &input.linux.kernel_release {
        Some(release) => context.push(kernel_check(release)),
        None => context.push(Finding::keyed(
            "kernel",
            Level::Blocker,
            "unknown",
            "Kernel release is unknown.",
            Vec::new(),
        )),
    }
}

fn kvm_rule(input: &PreflightInput, context: &mut CheckContext) {
    if input.linux.kvm_accessible {
        context.push(Finding::new("kvm", Level::Ok, "/dev/kvm is accessible."));
    } else {
        context.push(Finding::new(
            "kvm",
            Level::Blocker,
            "Add the user to the kvm group and check /dev/kvm.",
        ));
    }
}

/// `kvm.ignore_msrs=Y` is the manual recommendation for USB passthrough:
/// without it the kernel refuses MSR accesses it does not handle, which
/// can abort a guest talking to a passed-through device. It stays a
/// warning, never a blocker — passthrough may still work without it.
///
/// The unknown case is only reported when `/dev/kvm` is accessible: on a
/// host without KVM the `kvm` blocker already says what is wrong, and an
/// unreadable module parameter (not loaded, hidden sysfs) would be noise.
/// Unknown is therefore a warning on doubt, never a blocker. No
/// `host_setup` fix answers this finding yet; a future one could write
/// `Y` to the sysfs parameter, mirroring the `min_ttl_ms` fix.
fn kvm_ignore_msrs_rule(input: &PreflightInput, context: &mut CheckContext) {
    if let Some(finding) =
        kvm_ignore_msrs_check(input.linux.kvm_ignore_msrs, input.linux.kvm_accessible)
    {
        context.push(finding);
    }
}

fn kvm_ignore_msrs_check(value: Option<bool>, kvm_accessible: bool) -> Option<Finding> {
    match value {
        Some(true) => Some(Finding::new(
            "kvm_ignore_msrs",
            Level::Ok,
            "kvm.ignore_msrs=Y: unsupported MSR accesses are ignored, as USB passthrough recommends.",
        )),
        Some(false) => Some(Finding::keyed(
            "kvm_ignore_msrs",
            Level::Warning,
            "off",
            "kvm.ignore_msrs is N: USB passthrough can fail when the kernel meets an MSR it does not handle. Enable the kvm module parameter (write Y to /sys/module/kvm/parameters/ignore_msrs, or persist options kvm ignore_msrs=Y) to ignore them.",
            Vec::new(),
        )),
        // Unknown only matters where KVM itself works; see the rule above.
        None if kvm_accessible => Some(Finding::keyed(
            "kvm_ignore_msrs",
            Level::Warning,
            "unknown",
            "kvm.ignore_msrs could not be read, so USB passthrough support is unverified.",
            Vec::new(),
        )),
        None => None,
    }
}

fn udmabuf_rule(input: &PreflightInput, context: &mut CheckContext) {
    if input.linux.udmabuf_accessible {
        context.push(Finding::new(
            "udmabuf",
            Level::Ok,
            "/dev/udmabuf is accessible.",
        ));
    } else if input.gpu.amd_gpu == Some(false) {
        context.push(Finding::new(
            "udmabuf",
            Level::Ok,
            "/dev/udmabuf is not accessible, but no AMD GPU is present, so AMD guests are not in play.",
        ));
    } else if input.gpu.amd_gpu == Some(true) {
        context.push(Finding::new(
            "udmabuf",
            Level::Blocker,
            "Grant read and write access to /dev/udmabuf for AMD guests.",
        ));
    } else {
        context.push(Finding::keyed(
            "udmabuf",
            Level::Warning,
            "unknown-vendor",
            "/dev/udmabuf is not accessible and the GPU vendor is unknown; AMD guests would be blocked.",
            Vec::new(),
        ));
    }
}

/// Upstream's doctor starts with the loader: no loader, an unprobed device
/// list and an empty one each need a different answer.
fn vulkan_rule(input: &PreflightInput, context: &mut CheckContext) {
    if !input.vulkan.vulkan_loader {
        context.push(Finding::keyed(
            "vulkan",
            Level::Blocker,
            "no-loader",
            "No Vulkan loader found; install your GPU driver's Vulkan runtime.",
            Vec::new(),
        ));
    } else if !input.vulkan.vulkan_probed {
        // A missing vulkaninfo tool is not a missing GPU. Do not block a
        // user whose driver is fine just because the SDK tool is absent.
        context.push(Finding::keyed(
            "vulkan",
            Level::Warning,
            "no-vulkaninfo",
            "vulkaninfo is not installed: the GPU list could not be checked.",
            Vec::new(),
        ));
    } else if input.vulkan.gpu_count == 0 {
        context.push(Finding::keyed(
            "vulkan",
            Level::Blocker,
            "no-gpu",
            "No Vulkan GPU found; the guest has nothing to render on.",
            Vec::new(),
        ));
    } else {
        context.push(Finding::new(
            "vulkan",
            Level::Ok,
            format!("{} Vulkan GPU(s) found.", input.vulkan.gpu_count),
        ));
        match input.vulkan.vulkan_ge_13 {
            Some(true) => context.push(Finding::new(
                "vulkan_ge_13",
                Level::Ok,
                "Vulkan 1.3 or newer: reims-vgpu is usable.",
            )),
            Some(false) => {
                let version = input
                    .vulkan
                    .vulkan_min_version
                    .map(|(major, minor, patch)| format!("{major}.{minor}.{patch}"))
                    .unwrap_or_else(|| String::from("an unknown version"));
                context.push(Finding::keyed(
                    "vulkan_ge_13",
                    Level::Warning,
                    "below-13",
                    format!(
                        "The GPU offers Vulkan {version}, below the 1.3 reims-vgpu \
                         requires; the VM falls back to VMware SVGA. Update the GPU \
                         driver (e.g. Intel Graphics DCH) if the hardware supports it."
                    ),
                    vec![(String::from("version"), version)],
                ));
            }
            None => context.push(Finding::keyed(
                "vulkan_ge_13",
                Level::Warning,
                "unknown-version",
                "The GPUs' Vulkan version could not be read; reims-vgpu may be unusable.",
                Vec::new(),
            )),
        }
    }
}

fn map_count_rule(input: &PreflightInput, context: &mut CheckContext) {
    context.push(map_count_check(input));
}

fn min_ttl_rule(input: &PreflightInput, context: &mut CheckContext) {
    context.push(min_ttl_check(input.linux.min_ttl_ms));
}

fn usb_rule(input: &PreflightInput, context: &mut CheckContext) {
    context.push(usb_check(input));
}

fn audio_rule(input: &PreflightInput, context: &mut CheckContext) {
    context.push(sound_check(input));
}

fn desktop_rule(input: &PreflightInput, context: &mut CheckContext) {
    context.push(desktop_check(input));
}

fn gpu_rule(input: &PreflightInput, context: &mut CheckContext) {
    if input.vulkan.gpu_count > 0 {
        let finding = gpu_check(context.gpu_selection);
        context.push(finding);
    }
}

fn wayland_rule(input: &PreflightInput, context: &mut CheckContext) {
    if input.gpu.wayland_nvidia {
        context.push(Finding::new(
            "wayland_nvidia",
            Level::Warning,
            "Use SDL_VIDEODRIVER=x11 or disable borderless mode (issue #132).",
        ));
    }
}

fn amd_debug_rule(input: &PreflightInput, context: &mut CheckContext) {
    if input.linux.amd_debug_kernel {
        context.push(Finding::new(
            "amd_debug_kernel",
            Level::Warning,
            "AMD KDK debug kernels are incompatible with the guest memory protection path.",
        ));
    }
}

fn filesystem_check(label: &str) -> Finding {
    match label.to_ascii_uppercase().as_str() {
        "FAT32" | "FAT16" | "FAT" | "VFAT" => Finding::keyed(
            "filesystem",
            Level::Blocker,
            "fat",
            "FAT32 cannot hold a VM disk; use NTFS, exFAT, ext4 or APFS.",
            Vec::new(),
        ),
        "EXFAT" => Finding::keyed(
            "filesystem",
            Level::Warning,
            "exfat",
            "exFAT needs periodic Compact QCOW2 to reclaim space.",
            Vec::new(),
        ),
        // NTFS3 (in-kernel) and FUSEBLK (ntfs-3g) are the Linux fstypes for
        // the shared NTFS portable folder, so they pass like NTFS itself.
        "NTFS" | "NTFS3" | "FUSEBLK" | "EXT4" | "APFS" | "BTRFS" | "XFS" | "ZFS" | "F2FS" => {
            Finding::new("filesystem", Level::Ok, "Filesystem is supported.")
        }
        other => Finding::keyed(
            "filesystem",
            Level::Warning,
            "unknown",
            format!("Unrecognized filesystem {other}; portability is unverified."),
            vec![(String::from("fs"), other.to_owned())],
        ),
    }
}

fn memory_check(available_mib: u64) -> Finding {
    if available_mib >= 4096 {
        Finding::new("memory", Level::Ok, "Enough memory is available.")
    } else {
        // Low RAM degrades the guest, but it does not make a VM impossible:
        // keep the finding advisory so the user can acknowledge and proceed.
        Finding::keyed(
            "memory",
            Level::Warning,
            "",
            format!(
                "Only {available_mib} MiB available; below 4096 MiB the guest may run out of memory."
            ),
            vec![(String::from("mib"), available_mib.to_string())],
        )
    }
}

fn whpx_check(state: WhpxState) -> Finding {
    match state {
        WhpxState::Active => Finding::new("whpx", Level::Ok, "WHPX is active."),
        WhpxState::PendingReboot => Finding::keyed(
            "whpx",
            Level::Blocker,
            "pending-reboot",
            "Reboot to activate WHPX before starting the VM.",
            Vec::new(),
        ),
        WhpxState::Disabled => Finding::keyed(
            "whpx",
            Level::Blocker,
            "disabled",
            "Enable Windows Hypervisor Platform in Windows Features, then restart.",
            Vec::new(),
        ),
        WhpxState::NoHypervisor => Finding::keyed(
            "whpx",
            Level::Blocker,
            "no-hypervisor",
            "WHPX is on but no hypervisor runs: enable VT-x or AMD-V in the PC's firmware.",
            Vec::new(),
        ),
        WhpxState::Unknown => Finding::keyed(
            "whpx",
            Level::Warning,
            "unknown",
            "WHPX state is unknown: the Windows host probe did not answer.",
            Vec::new(),
        ),
    }
}

fn color_depth_findings(depth: Option<u32>) -> (Finding, Option<Finding>) {
    match depth {
        None => (
            Finding::new(
                "color_depth",
                Level::Warning,
                "Color depth unknown: no probe could read the display depth.",
            ),
            Some(Finding::new(
                "wgpu",
                Level::Warning,
                "wgpu availability is unverified without a color-depth reading.",
            )),
        ),
        Some(depth) if depth >= 24 => (
            Finding::new("color_depth", Level::Ok, "Color depth allows wgpu."),
            None,
        ),
        Some(_) => (
            Finding::new(
                "color_depth",
                Level::Warning,
                "wgpu is disabled below 24-bit color depth.",
            ),
            Some(Finding::new(
                "wgpu",
                Level::Warning,
                "The UI stays on tiny-skia at 16-bit color depth.",
            )),
        ),
    }
}

fn parse_kernel_release(release: &str) -> Option<(u32, u32)> {
    let (major, rest) = release.split_once('.')?;
    let minor: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some((major.parse().ok()?, minor.parse().ok()?))
}

fn kernel_check(release: &str) -> Finding {
    match parse_kernel_release(release) {
        Some((major, minor)) if major > 7 || (major == 7 && minor >= 2) => Finding::new(
            "kernel",
            Level::Ok,
            format!("Linux {major}.{minor} can run a VM on reims-vgpu's GPU."),
        ),
        Some((major, minor)) => Finding::keyed(
            "kernel",
            Level::Blocker,
            "too-old",
            format!(
                "Linux {major}.{minor} is too old: before 7.2 a udmabuf over large pages is malformed and an AMD GPU binds to the wrong guest pages. Install a newer kernel."
            ),
            vec![(String::from("version"), format!("{major}.{minor}"))],
        ),
        None => Finding::keyed(
            "kernel",
            Level::Blocker,
            "unparseable",
            "Cannot parse the kernel release.",
            Vec::new(),
        ),
    }
}

/// The `vm.max_map_count` at which an NVIDIA GPU stops copying a guest of
/// `memory_mib`, and the power-of-two value to raise it to (upstream's rule).
pub fn map_count_target(memory_mib: u64) -> (u64, u64) {
    let want = memory_mib.saturating_mul(256).saturating_add(24_576);
    (want, want.next_power_of_two().max(1 << 20))
}

/// Upstream's map-count note: only a speed-up on NVIDIA where udmabuf works.
fn map_count_check(input: &PreflightInput) -> Finding {
    let Some(count) = input.linux.vm_max_map_count else {
        return Finding::keyed(
            "vm.max_map_count",
            Level::Warning,
            "unreadable",
            "Cannot read /proc/sys/vm/max_map_count.",
            Vec::new(),
        );
    };
    let (want, raise) = map_count_target(input.gpu.planned_memory_mib);
    if input.gpu.nvidia_gpu && input.linux.udmabuf_accessible && count < want {
        let uncopied = count.saturating_sub(24_576) / 256;
        Finding::keyed(
            "vm.max_map_count",
            Level::Warning,
            "low",
            format!(
                "{count}: on an NVIDIA GPU, past about {uncopied} MiB of a new VM's {} GiB its buffers are copied, which is slower. Raise it to {raise} in Host tuning.",
                input.gpu.planned_memory_mib / 1024
            ),
            vec![
                (String::from("count"), count.to_string()),
                (String::from("uncopied"), uncopied.to_string()),
                (
                    String::from("gib"),
                    (input.gpu.planned_memory_mib / 1024).to_string(),
                ),
                (String::from("raise"), raise.to_string()),
            ],
        )
    } else {
        Finding::new(
            "vm.max_map_count",
            Level::Ok,
            format!("{count} is sufficient for this host."),
        )
    }
}

/// MGLRU's thrashing guard is never a blocker: VMs run with it, but it can
/// kill QEMU with RAM still free (upstream's `runtime::min_ttl_note`).
fn min_ttl_check(ms: Option<u64>) -> Finding {
    match ms {
        Some(0) => Finding::new(
            "lru_gen min_ttl_ms",
            Level::Ok,
            String::from("0: the thrashing guard is off."),
        ),
        Some(value) => Finding::keyed(
            "lru_gen min_ttl_ms",
            Level::Warning,
            "guard-on",
            format!(
                "{value}: where the kernel cannot keep the pages used in the last {value} ms in memory it kills a process, which can be QEMU even with RAM free. 0 turns this off; Host tuning applies it."
            ),
            vec![(String::from("value"), value.to_string())],
        ),
        None => Finding::new(
            "lru_gen min_ttl_ms",
            Level::Ok,
            String::from("The kernel has no thrashing guard to configure."),
        ),
    }
}

fn usb_check(input: &PreflightInput) -> Finding {
    if input.linux.udev_rule_present && input.linux.usb_devices_usable {
        Finding::new(
            "usb",
            Level::Ok,
            "USB passthrough is available for this user.",
        )
    } else {
        Finding::new(
            "usb",
            Level::Warning,
            "USB devices other than hubs need upstream's udev rule and kvm group; Host tuning applies them.",
        )
    }
}

fn sound_check(input: &PreflightInput) -> Finding {
    if !input.audio.audio_enabled {
        return Finding::keyed(
            "audio",
            Level::Warning,
            "disabled",
            "Audio is disabled; Safari and YouTube may report an error.",
            Vec::new(),
        );
    }
    if input.audio.sound_output == Some(false) {
        return Finding::keyed(
            "audio",
            Level::Warning,
            "no-output",
            "No output device: VMs run without sound.",
            Vec::new(),
        );
    }
    if input.audio.sound_input == Some(false) {
        return Finding::keyed(
            "audio",
            Level::Warning,
            "no-input",
            "No recording device (a microphone): VMs record silence.",
            Vec::new(),
        );
    }
    if input.audio.sound_output.is_none() || input.audio.sound_input.is_none() {
        return Finding::keyed(
            "audio",
            Level::Warning,
            "unknown",
            "Audio devices are unknown: the host probe could not enumerate them.",
            Vec::new(),
        );
    }
    Finding::new("audio", Level::Ok, "Output and recording devices found.")
}

fn desktop_check(input: &PreflightInput) -> Finding {
    if input.host.desktop_session {
        return Finding::new(
            "desktop",
            Level::Ok,
            "A signed-in desktop session is available for VM windows.",
        );
    }
    if input.host.windowed_vms > 0 {
        Finding::keyed(
            "desktop",
            Level::Blocker,
            "windowed",
            format!(
                "{} VM(s) open a window but this is no desktop session: start them from one, or make them headless.",
                input.host.windowed_vms
            ),
            vec![(String::from("count"), input.host.windowed_vms.to_string())],
        )
    } else {
        Finding::new(
            "desktop",
            Level::Warning,
            "No desktop session; headless VMs still run.",
        )
    }
}

fn select_gpu(input: &PreflightInput) -> GpuSelection {
    if input.vulkan.gpu_count <= 1 {
        return GpuSelection::Default;
    }
    if input.vulkan.identical_gpu_ids || input.vulkan.old_vulkan_loader {
        if input.host.elevated {
            return GpuSelection::BlockedByElevation;
        }
        return GpuSelection::FallbackLayer;
    }
    GpuSelection::LoaderVariable
}

fn gpu_check(selection: GpuSelection) -> Finding {
    match selection {
        GpuSelection::Default => Finding::new("gpu", Level::Ok, "One GPU: no override is needed."),
        GpuSelection::LoaderVariable => Finding::new(
            "gpu",
            Level::Ok,
            "Select the GPU with VK_LOADER_DEVICE_SELECT and the host loader variable.",
        ),
        GpuSelection::FallbackLayer => Finding::keyed(
            "gpu",
            Level::Warning,
            "fallback-layer",
            "Identical GPU IDs or an old loader need vk-gpu-select via VK_ADD_LAYER_PATH.",
            Vec::new(),
        ),
        GpuSelection::BlockedByElevation => Finding::keyed(
            "gpu",
            Level::Blocker,
            "blocked-elevation",
            "Run the launcher without elevation: the loader ignores layers in an elevated process.",
            Vec::new(),
        ),
    }
}

/// Returns available memory in MiB from the host.
pub fn available_memory_mib() -> u64 {
    match System::new_all() {
        Ok(system) => system.available_memory() / (1024 * 1024),
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use crate::AudioInput;
    use crate::CpuTopology;
    use crate::GpuInput;
    use crate::GpuSelection;
    use crate::HostInput;
    use crate::Level;
    use crate::LinuxInput;
    use crate::NetworkInput;
    use crate::PreflightDoctor;
    use crate::PreflightInput;
    use crate::PreflightReport;
    use crate::VulkanInput;
    use crate::WhpxState;
    use crate::preflight::desktop_check;
    use crate::preflight::sound_check;
    use crate::preflight::usb_check;
    use reims_core::contracts::{CpuVendor, HostOs};

    fn input(os: HostOs) -> PreflightInput {
        PreflightInput {
            host: HostInput {
                os,
                filesystem: String::from("NTFS"),
                available_memory_mib: 16_384,
                virtualization_enabled: Some(true),
                hyperv_hypervisor_enabled: true,
                whpx: WhpxState::Active,
                color_depth: Some(32),
                elevated: false,
                cpu_vendor: CpuVendor::Amd,
                desktop_session: true,
                windowed_vms: 0,
                hybrid_cpu: Some(CpuTopology::homogeneous_fallback()),
                whpx_reset_partition: Some(true),
                xkbcommon_x11: true,
            },
            linux: LinuxInput {
                kernel_release: Some(String::from("7.2.0-generic")),
                kvm_accessible: true,
                kvm_ignore_msrs: Some(true),
                udmabuf_accessible: true,
                vm_max_map_count: Some(1_048_576),
                min_ttl_ms: Some(0),
                udev_rule_present: true,
                usb_devices_usable: true,
                amd_debug_kernel: false,
            },
            vulkan: VulkanInput {
                gpu_count: 1,
                identical_gpu_ids: false,
                old_vulkan_loader: false,
                vulkan_loader: true,
                vulkan_probed: true,
                vulkan_ge_13: Some(true),
                vulkan_min_version: Some((1, 3, 0)),
            },
            gpu: GpuInput {
                nvidia_gpu: false,
                amd_gpu: Some(true),
                planned_memory_mib: 8192,
                wayland_nvidia: false,
            },
            audio: AudioInput {
                audio_enabled: true,
                sound_output: Some(true),
                sound_input: Some(true),
            },
            network: NetworkInput {
                npcap_available: Some(true),
                linux_iproute2: Some(true),
                linux_tun_device: Some(true),
                linux_bridge_present: Some(true),
                linux_bridge_vms: 0,
            },
        }
    }

    fn codes(report: &PreflightReport) -> Vec<&'static str> {
        report.findings.iter().map(|finding| finding.code).collect()
    }

    fn level_of(report: &PreflightReport, code: &str) -> Option<Level> {
        report
            .findings
            .iter()
            .find(|finding| finding.code == code)
            .map(|finding| finding.level)
    }

    #[test]
    fn clean_windows_host_has_no_blocker() {
        let report = PreflightDoctor.check(&input(HostOs::Windows));
        assert!(!report.has_blocker());
        assert!(report.allow_wgpu);
        assert_eq!(report.gpu_selection, GpuSelection::Default);
    }

    #[test]
    fn fat32_and_exfat_are_handled_differently() {
        let mut input = input(HostOs::Windows);
        input.host.filesystem = String::from("FAT32");
        assert!(PreflightDoctor.check(&input).has_blocker());
        input.host.filesystem = String::from("exFAT");
        let report = PreflightDoctor.check(&input);
        assert!(!report.has_blocker());
        assert_eq!(level_of(&report, "filesystem"), Some(Level::Warning));

        // Linux hosts commonly run on filesystems beyond ext4; each is a
        // first-class Ok (case-insensitive, like the entries above), and
        // only a genuinely unknown label stays a warning.
        for filesystem in [
            "btrfs", "BTRFS", "xfs", "XFS", "zfs", "ZFS", "f2fs", "F2FS",
            // Linux fstypes for the shared NTFS portable folder: the
            // in-kernel ntfs3 driver and ntfs-3g over FUSE (fuseblk).
            "ntfs3", "NTFS3", "fuseblk", "FUSEBLK",
        ] {
            // `input` here is the test's local binding, so clone it and
            // switch the OS instead of calling the helper again.
            let mut linux = input.clone();
            linux.host.os = HostOs::Linux;
            linux.host.filesystem = String::from(filesystem);
            let report = PreflightDoctor.check(&linux);
            assert_eq!(
                level_of(&report, "filesystem"),
                Some(Level::Ok),
                "{filesystem}"
            );
            assert!(!report.has_blocker(), "{filesystem}");
        }
        let mut unknown = input.clone();
        unknown.host.os = HostOs::Linux;
        unknown.host.filesystem = String::from("bizarre");
        let report = PreflightDoctor.check(&unknown);
        assert_eq!(level_of(&report, "filesystem"), Some(Level::Warning));
    }

    #[test]
    fn pending_reboot_blocks_windows() {
        let mut input = input(HostOs::Windows);
        input.host.whpx = WhpxState::PendingReboot;
        assert!(PreflightDoctor.check(&input).has_blocker());
    }

    #[test]
    fn old_kernel_blocks_both_vendors() {
        for vendor in [CpuVendor::Amd, CpuVendor::Intel] {
            let mut input = input(HostOs::Linux);
            input.linux.kernel_release = Some(String::from("6.15.4-generic"));
            input.host.cpu_vendor = vendor;
            let report = PreflightDoctor.check(&input);
            assert!(report.has_blocker());
            assert_eq!(level_of(&report, "kernel"), Some(Level::Blocker));
        }
    }

    #[test]
    fn sixteen_bit_depth_keeps_tiny_skia() {
        let mut input = input(HostOs::Windows);
        input.host.color_depth = Some(16);
        let report = PreflightDoctor.check(&input);
        assert!(!report.allow_wgpu);
        assert!(report.findings.iter().any(|f| f.code == "wgpu"));
    }

    #[test]
    fn linux_ntfs_fstypes_are_supported_filesystems() {
        // ntfs3 is the in-kernel driver and fuseblk is ntfs-3g over FUSE;
        // both are how the shared NTFS portable folder appears on Linux.
        assert_eq!(super::filesystem_check("ntfs3").level, Level::Ok);
        assert_eq!(super::filesystem_check("fuseblk").level, Level::Ok);
    }

    /// An unreadable depth is unknown, not a 32-bit pass: it warns and
    /// holds wgpu back until a probe can read the display again.
    #[test]
    fn unknown_color_depth_warns_and_holds_wgpu() {
        let (depth_finding, wgpu_finding) = super::color_depth_findings(None);
        assert_eq!(depth_finding.code, "color_depth");
        assert_eq!(depth_finding.level, Level::Warning);
        let wgpu = wgpu_finding.expect("unknown depth must hold wgpu back");
        assert_eq!(wgpu.code, "wgpu");
        assert_eq!(wgpu.level, Level::Warning);

        let mut input = input(HostOs::Windows);
        input.host.color_depth = None;
        let report = PreflightDoctor.check(&input);
        assert!(!report.allow_wgpu);
        assert_eq!(level_of(&report, "color_depth"), Some(Level::Warning));
    }

    #[test]
    fn identical_gpus_need_a_layer_except_when_elevated() {
        let mut input = input(HostOs::Windows);
        input.vulkan.gpu_count = 2;
        input.vulkan.identical_gpu_ids = true;
        let report = PreflightDoctor.check(&input);
        assert_eq!(report.gpu_selection, GpuSelection::FallbackLayer);
        input.host.elevated = true;
        let report = PreflightDoctor.check(&input);
        assert_eq!(report.gpu_selection, GpuSelection::BlockedByElevation);
        assert!(report.has_blocker());
        // The blocked message also fires when a Linux launcher runs as
        // root, so it names elevation in OS-neutral terms, never UAC.
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.code == "gpu")
            .expect("gpu finding");
        assert!(
            finding.message.contains("without elevation"),
            "{}",
            finding.message
        );
        assert!(!finding.message.contains("UAC"), "{}", finding.message);
    }

    #[test]
    /// reims-vgpu #142 was closed as completed: the old apple-gfx decoder path
    /// it described no longer exists. Keep decoding on for Intel hosts too.
    fn intel_host_keeps_hardware_video_decoding() {
        let mut input = input(HostOs::Windows);
        input.host.cpu_vendor = CpuVendor::Intel;
        let report = PreflightDoctor.check(&input);
        assert!(!report.disable_video_decode);
        assert!(!codes(&report).contains(&"intel_uhd"));
    }

    #[test]
    fn missing_linux_devices_block_startup() {
        let mut input = input(HostOs::Linux);
        input.linux.kvm_accessible = false;
        input.linux.udmabuf_accessible = false;
        input.host.desktop_session = false;
        input.host.windowed_vms = 1;
        let report = PreflightDoctor.check(&input);
        assert_eq!(
            report
                .findings
                .iter()
                .filter(|f| f.level == Level::Blocker)
                .count(),
            3
        );
        assert!(report.findings.iter().any(|f| f.code == "desktop"));
    }

    /// The udmabuf requirement is an AMD-guest requirement: scoped down for
    /// known non-AMD hosts, a warning (not a blocker) when the vendor probe
    /// did not answer, blocking only for a confirmed AMD GPU.
    #[test]
    fn udmabuf_requirement_is_scoped_by_gpu_vendor() {
        let mut base = input(HostOs::Linux);
        base.linux.udmabuf_accessible = false;

        let mut intel = base.clone();
        intel.gpu.amd_gpu = Some(false);
        assert_eq!(
            level_of(&PreflightDoctor.check(&intel), "udmabuf"),
            Some(Level::Ok)
        );

        let mut unknown = base.clone();
        unknown.gpu.amd_gpu = None;
        assert_eq!(
            level_of(&PreflightDoctor.check(&unknown), "udmabuf"),
            Some(Level::Warning)
        );

        let mut amd = base;
        amd.gpu.amd_gpu = Some(true);
        assert_eq!(
            level_of(&PreflightDoctor.check(&amd), "udmabuf"),
            Some(Level::Blocker)
        );
    }

    /// `kvm.ignore_msrs` is a manual recommendation, not a requirement:
    /// enabled passes, disabled warns with the module-parameter hint, and
    /// unknown warns only where KVM itself works — never a blocker.
    #[test]
    fn kvm_ignore_msrs_states() {
        let mut enabled = input(HostOs::Linux);
        enabled.linux.kvm_ignore_msrs = Some(true);
        let report = PreflightDoctor.check(&enabled);
        assert_eq!(level_of(&report, "kvm_ignore_msrs"), Some(Level::Ok));
        assert!(!report.has_blocker());

        let mut disabled = input(HostOs::Linux);
        disabled.linux.kvm_ignore_msrs = Some(false);
        let report = PreflightDoctor.check(&disabled);
        assert_eq!(level_of(&report, "kvm_ignore_msrs"), Some(Level::Warning));
        assert!(!report.has_blocker(), "disabled must not block startup");
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.code == "kvm_ignore_msrs")
            .expect("kvm_ignore_msrs finding");
        assert_eq!(finding.variant, "off");
        assert!(
            finding.message.contains("ignore_msrs=Y"),
            "{}",
            finding.message
        );
        assert!(
            finding
                .message
                .contains("/sys/module/kvm/parameters/ignore_msrs"),
            "{}",
            finding.message
        );

        let mut unknown = input(HostOs::Linux);
        unknown.linux.kvm_ignore_msrs = None;
        let report = PreflightDoctor.check(&unknown);
        assert_eq!(level_of(&report, "kvm_ignore_msrs"), Some(Level::Warning));
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.code == "kvm_ignore_msrs")
            .expect("kvm_ignore_msrs finding");
        assert_eq!(finding.variant, "unknown");

        // Without KVM the parameter is noise next to the `kvm` blocker.
        let mut no_kvm = input(HostOs::Linux);
        no_kvm.linux.kvm_ignore_msrs = None;
        no_kvm.linux.kvm_accessible = false;
        let report = PreflightDoctor.check(&no_kvm);
        assert_eq!(level_of(&report, "kvm_ignore_msrs"), None);
    }

    /// A failed Windows probe reports `WhpxState::Unknown`: warning only, and
    /// never the Hyper-V feature blocker that a guessed `Active` plus the
    /// neutral `false` used to produce.
    #[test]
    fn whpx_unknown_warns_without_the_hyperv_blocker() {
        let mut input = input(HostOs::Windows);
        input.host.whpx = WhpxState::Unknown;
        input.host.hyperv_hypervisor_enabled = false;
        let report = PreflightDoctor.check(&input);
        assert_eq!(level_of(&report, "whpx"), Some(Level::Warning));
        assert!(
            !codes(&report).contains(&"hyperv_hypervisor"),
            "unknown WHPX state must not invent the Hyper-V blocker"
        );
    }

    #[test]
    fn nvidia_map_count_and_mglru_are_advisory() {
        let mut input = input(HostOs::Linux);
        input.gpu.nvidia_gpu = true;
        input.linux.vm_max_map_count = Some(65_536);
        input.linux.min_ttl_ms = Some(100);
        let report = PreflightDoctor.check(&input);
        assert!(!report.has_blocker());
        for code in ["vm.max_map_count", "lru_gen min_ttl_ms"] {
            assert_eq!(level_of(&report, code), Some(Level::Warning), "{code}");
        }
    }

    #[test]
    fn missing_vulkan_loader_blocks_the_vm() {
        let mut no_loader = input(HostOs::Windows);
        no_loader.vulkan.vulkan_loader = false;
        assert!(PreflightDoctor.check(&no_loader).has_blocker());
        let mut no_gpu = input(HostOs::Windows);
        no_gpu.vulkan.gpu_count = 0;
        assert!(PreflightDoctor.check(&no_gpu).has_blocker());
        // No vulkaninfo tool must not be read as "no GPU".
        let mut unprobed = input(HostOs::Windows);
        unprobed.vulkan.vulkan_probed = false;
        unprobed.vulkan.gpu_count = 0;
        let report = PreflightDoctor.check(&unprobed);
        assert!(!report.has_blocker());
        assert_eq!(level_of(&report, "vulkan"), Some(Level::Warning));
    }

    #[test]
    fn whpx_without_firmware_virtualization_blocks() {
        let mut input = input(HostOs::Windows);
        input.host.whpx = WhpxState::NoHypervisor;
        let report = PreflightDoctor.check(&input);
        assert!(report.has_blocker());
        assert_eq!(level_of(&report, "whpx"), Some(Level::Blocker));
    }

    /// WHPX needs the Hyper-V hypervisor feature itself; HypervisorPlatform
    /// alone is not enough (QEMU fails to create virtual processors).
    #[test]
    fn whpx_without_hyperv_hypervisor_blocks() {
        let mut host = input(HostOs::Windows);
        host.host.hyperv_hypervisor_enabled = false;
        let report = PreflightDoctor.check(&host);
        assert!(report.has_blocker());
        assert_eq!(level_of(&report, "hyperv_hypervisor"), Some(Level::Blocker));
        // A disabled WHPX feature does not need the hypervisor present.
        let mut disabled = input(HostOs::Windows);
        disabled.host.whpx = WhpxState::Disabled;
        disabled.host.hyperv_hypervisor_enabled = false;
        let report = PreflightDoctor.check(&disabled);
        assert_eq!(level_of(&report, "hyperv_hypervisor"), None);
    }

    /// A hybrid host gets an advisory note; the pinning itself happens at VM
    /// start, so the Doctor never blocks on it.
    #[test]
    fn hybrid_cpu_is_reported_as_advisory() {
        let mut input = input(HostOs::Windows);
        input.host.hybrid_cpu = Some(CpuTopology {
            logical_cpus: 16,
            p_cores: 6,
            e_cores: 8,
            lpe_cores: 2,
            has_hybrid: true,
            p_mask: Some(0x3F),
            non_lpe_mask: Some(0x3FFF),
        });
        let report = PreflightDoctor.check(&input);
        assert_eq!(level_of(&report, "cpu_hybrid"), Some(Level::Ok));
        assert!(!report.has_blocker());
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.code == "cpu_hybrid")
            .expect("hybrid finding");
        assert!(finding.message.contains("6P+8E+2LP-E"));
    }

    #[test]
    fn homogeneous_hosts_get_no_hybrid_note() {
        let report = PreflightDoctor.check(&input(HostOs::Windows));
        assert_eq!(level_of(&report, "cpu_hybrid"), None);
    }

    /// Windows 10 builds without WHvResetPartition need the cold-reboot
    /// workaround; Linux has no such knob.
    #[test]
    fn missing_whpx_reset_warns_on_windows_only() {
        let mut windows = input(HostOs::Windows);
        windows.host.whpx_reset_partition = Some(false);
        let report = PreflightDoctor.check(&windows);
        assert_eq!(level_of(&report, "whpx_reset"), Some(Level::Warning));
        assert!(!report.has_blocker());

        let linux = input(HostOs::Linux);
        let report = PreflightDoctor.check(&linux);
        assert_eq!(level_of(&report, "whpx_reset"), None);
    }

    #[test]
    fn present_whpx_reset_is_silent() {
        let report = PreflightDoctor.check(&input(HostOs::Windows));
        assert_eq!(level_of(&report, "whpx_reset"), None);
    }

    /// winit dlopens `libxkbcommon-x11.so.0` at GUI init on both render
    /// paths, so a missing library is fatal before any window opens — a
    /// Blocker on Linux, never a warning with a fallback. Non-Linux hosts
    /// have no such library; the rule stays silent there whatever the
    /// (probe-set-to-`true`) field says.
    #[test]
    fn missing_xkbcommon_x11_blocks_linux_only() {
        let mut missing = input(HostOs::Linux);
        missing.host.xkbcommon_x11 = false;
        let report = PreflightDoctor.check(&missing);
        assert!(report.has_blocker());
        assert_eq!(level_of(&report, "xkbcommon_x11"), Some(Level::Blocker));
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.code == "xkbcommon_x11")
            .expect("xkbcommon_x11 finding");
        assert!(
            finding.message.contains("libxkbcommon-x11.so.0"),
            "{}",
            finding.message
        );
        assert!(
            finding.message.contains("libxkbcommon-x11-0"),
            "{}",
            finding.message
        );

        let present = PreflightDoctor.check(&input(HostOs::Linux));
        assert_eq!(level_of(&present, "xkbcommon_x11"), Some(Level::Ok));
        assert!(!present.has_blocker());

        for present_on_windows in [true, false] {
            let mut windows = input(HostOs::Windows);
            windows.host.xkbcommon_x11 = present_on_windows;
            let report = PreflightDoctor.check(&windows);
            assert_eq!(
                level_of(&report, "xkbcommon_x11"),
                None,
                "Windows must not report the Linux-only library (present={present_on_windows})"
            );
            assert!(!report.has_blocker());
        }
    }

    #[test]
    fn counts_agree_with_the_findings() {
        let mut input = input(HostOs::Windows);
        input.host.filesystem = String::from("exFAT");
        let report = PreflightDoctor.check(&input);
        let (blockers, warnings, ok) = report.counts();
        assert_eq!(blockers + warnings + ok, report.findings.len());
        assert_eq!(blockers, 0);
        assert_eq!(
            warnings,
            report
                .findings
                .iter()
                .filter(|f| f.level == Level::Warning)
                .count()
        );
        assert!(!report.has_blocker());
    }

    #[test]
    fn distinct_gpus_use_loader_variable() {
        let mut input = input(HostOs::Windows);
        input.vulkan.gpu_count = 2;
        let report = PreflightDoctor.check(&input);
        assert_eq!(report.gpu_selection, GpuSelection::LoaderVariable);
        assert_eq!(level_of(&report, "gpu"), Some(Level::Ok));
    }

    #[test]
    fn old_loader_falls_back_to_layer() {
        let mut input = input(HostOs::Windows);
        input.vulkan.gpu_count = 2;
        input.vulkan.old_vulkan_loader = true;
        let report = PreflightDoctor.check(&input);
        assert_eq!(report.gpu_selection, GpuSelection::FallbackLayer);
        assert_eq!(level_of(&report, "gpu"), Some(Level::Warning));
    }

    /// The audio, desktop and USB advisory rules, one row per input state.
    #[test]
    fn sound_desktop_usb_warning_table() {
        let base = input(HostOs::Linux);

        let mut sound = base.clone();
        for (audio_enabled, sound_output, sound_input, level) in [
            (true, Some(true), Some(true), Level::Ok),
            (true, Some(true), Some(false), Level::Warning),
            (true, Some(false), Some(true), Level::Warning),
            (true, Some(false), Some(false), Level::Warning),
            (false, Some(true), Some(true), Level::Warning),
            // Unknown is probed-honest, not a pass: the Windows facts batch
            // reports output but not recording devices.
            (true, Some(true), None, Level::Warning),
            (true, None, None, Level::Warning),
        ] {
            sound.audio = AudioInput {
                audio_enabled,
                sound_output,
                sound_input,
            };
            assert_eq!(
                sound_check(&sound).level,
                level,
                "audio enabled={audio_enabled} out={sound_output:?} in={sound_input:?}"
            );
        }

        let mut desktop = base.clone();
        for (session, windowed_vms, level) in [
            (true, 0, Level::Ok),
            (true, 2, Level::Ok),
            (false, 0, Level::Warning),
            (false, 2, Level::Blocker),
        ] {
            desktop.host.desktop_session = session;
            desktop.host.windowed_vms = windowed_vms;
            assert_eq!(
                desktop_check(&desktop).level,
                level,
                "session={session} windowed={windowed_vms}"
            );
        }

        let mut usb = base;
        for (udev_rule_present, usb_devices_usable, level) in [
            (true, true, Level::Ok),
            (false, true, Level::Warning),
            (true, false, Level::Warning),
            (false, false, Level::Warning),
        ] {
            usb.linux.udev_rule_present = udev_rule_present;
            usb.linux.usb_devices_usable = usb_devices_usable;
            assert_eq!(
                usb_check(&usb).level,
                level,
                "udev={udev_rule_present} devices={usb_devices_usable}"
            );
        }
    }

    #[test]
    fn low_memory_warns_but_disabled_virtualization_blocks() {
        let mut input = input(HostOs::Windows);
        input.host.available_memory_mib = 4095;
        let report = PreflightDoctor.check(&input);
        assert!(!report.has_blocker());
        assert_eq!(level_of(&report, "memory"), Some(Level::Warning));
        input.host.virtualization_enabled = Some(false);
        let report = PreflightDoctor.check(&input);
        assert_eq!(report.counts().0, 1);
        assert_eq!(level_of(&report, "memory"), Some(Level::Warning));
        assert_eq!(level_of(&report, "virtualization"), Some(Level::Blocker));
    }

    /// A firmware probe that returns nothing is not evidence that VT-x is off.
    #[test]
    fn unconfirmed_virtualization_warns_without_blocking() {
        let mut input = input(HostOs::Windows);
        input.host.virtualization_enabled = None;
        let report = PreflightDoctor.check(&input);
        assert!(!report.has_blocker());
        assert_eq!(level_of(&report, "virtualization"), Some(Level::Warning));
    }

    #[test]
    fn kernel_boundaries_and_garbage() {
        for (release, blocked) in [
            ("7.2.0-generic", false),
            ("7.2", false),
            ("8.0.1-generic", false),
            ("7.1.99-generic", true),
            ("6.15.4-generic", true),
            ("garbage", true),
            ("", true),
        ] {
            let mut input = input(HostOs::Linux);
            input.linux.kernel_release = Some(String::from(release));
            let report = PreflightDoctor.check(&input);
            assert_eq!(report.has_blocker(), blocked, "kernel {release:?}");
        }
        let mut unknown = input(HostOs::Linux);
        unknown.linux.kernel_release = None;
        assert!(PreflightDoctor.check(&unknown).has_blocker());
    }

    /// The grouped constructor states the same facts the flat one did, so the
    /// whole report, not only the verdict, must be identical.
    #[test]
    fn grouped_input_reproduces_the_flat_scenario() {
        let grouped = PreflightInput {
            host: HostInput {
                os: HostOs::Linux,
                filesystem: String::from("NTFS"),
                available_memory_mib: 16_384,
                virtualization_enabled: Some(true),
                hyperv_hypervisor_enabled: true,
                whpx: WhpxState::Active,
                color_depth: Some(32),
                elevated: false,
                cpu_vendor: CpuVendor::Amd,
                desktop_session: true,
                windowed_vms: 0,
                hybrid_cpu: Some(CpuTopology::homogeneous_fallback()),
                whpx_reset_partition: Some(true),
                xkbcommon_x11: true,
            },
            linux: LinuxInput {
                kernel_release: Some(String::from("7.2.0-generic")),
                kvm_accessible: true,
                kvm_ignore_msrs: Some(true),
                udmabuf_accessible: true,
                vm_max_map_count: Some(1_048_576),
                min_ttl_ms: Some(0),
                udev_rule_present: true,
                usb_devices_usable: true,
                amd_debug_kernel: false,
            },
            vulkan: VulkanInput {
                gpu_count: 1,
                identical_gpu_ids: false,
                old_vulkan_loader: false,
                vulkan_loader: true,
                vulkan_probed: true,
                vulkan_ge_13: Some(true),
                vulkan_min_version: Some((1, 3, 0)),
            },
            gpu: GpuInput {
                nvidia_gpu: false,
                amd_gpu: Some(true),
                planned_memory_mib: 8192,
                wayland_nvidia: false,
            },
            audio: AudioInput {
                audio_enabled: true,
                sound_output: Some(true),
                sound_input: Some(true),
            },
            network: NetworkInput {
                npcap_available: Some(true),
                linux_iproute2: Some(true),
                linux_tun_device: Some(true),
                linux_bridge_present: Some(true),
                linux_bridge_vms: 0,
            },
        };
        let report = PreflightDoctor.check(&grouped);
        assert_eq!(report, PreflightDoctor.check(&input(HostOs::Linux)));
        assert!(!report.has_blocker());
        assert!(report.allow_wgpu);
        assert!(!report.disable_video_decode);
        assert_eq!(report.gpu_selection, GpuSelection::Default);
    }

    /// Windows-only and Linux-only tables must not leak into each other.
    #[test]
    fn os_specific_rules_do_not_leak() {
        let linux = codes(&PreflightDoctor.check(&input(HostOs::Linux)));
        assert!(!linux.contains(&"whpx"), "Linux report has a WHPX finding");

        let windows = codes(&PreflightDoctor.check(&input(HostOs::Windows)));
        for code in [
            "kernel",
            "kvm",
            "kvm_ignore_msrs",
            "udmabuf",
            "vm.max_map_count",
            "lru_gen min_ttl_ms",
            "usb",
            "xkbcommon_x11",
        ] {
            assert!(
                !windows.contains(&code),
                "Windows report has a Linux finding: {code}"
            );
        }

        // The same isolation holds when the Linux facts say "broken".
        let mut broken_linux = input(HostOs::Linux);
        broken_linux.linux.kvm_accessible = false;
        broken_linux.linux.udmabuf_accessible = false;
        broken_linux.linux.kernel_release = None;
        broken_linux.linux.usb_devices_usable = false;
        broken_linux.linux.udev_rule_present = false;
        let windows = codes(&PreflightDoctor.check(&PreflightInput {
            host: HostInput {
                os: HostOs::Windows,
                ..broken_linux.host.clone()
            },
            ..broken_linux
        }));
        for code in [
            "kernel",
            "kvm",
            "kvm_ignore_msrs",
            "udmabuf",
            "usb",
            "xkbcommon_x11",
        ] {
            assert!(
                !windows.contains(&code),
                "Windows report has a Linux finding: {code}"
            );
        }
    }

    /// Rule order is part of the report, so the tables are pinned here.
    #[test]
    fn rule_tables_keep_the_finding_order() {
        assert_eq!(
            codes(&PreflightDoctor.check(&input(HostOs::Windows))),
            [
                "host",
                "filesystem",
                "memory",
                "virtualization",
                "whpx",
                "color_depth",
                "vulkan",
                "vulkan_ge_13",
                "audio",
                "desktop",
                "gpu",
            ]
        );
        assert_eq!(
            codes(&PreflightDoctor.check(&input(HostOs::Linux))),
            [
                "host",
                "filesystem",
                "memory",
                "virtualization",
                "xkbcommon_x11",
                "kernel",
                "kvm",
                "kvm_ignore_msrs",
                "udmabuf",
                "color_depth",
                "vulkan",
                "vulkan_ge_13",
                "vm.max_map_count",
                "lru_gen min_ttl_ms",
                "usb",
                "audio",
                "desktop",
                "gpu",
            ]
        );
    }

    /// The advisory rules stay reachable from the last phase.
    #[test]
    fn advisory_rules_run_last() {
        let mut input = input(HostOs::Linux);
        input.host.cpu_vendor = CpuVendor::Intel;
        input.gpu.wayland_nvidia = true;
        input.linux.amd_debug_kernel = true;
        let report = PreflightDoctor.check(&input);
        assert!(!report.disable_video_decode);
        let codes = codes(&report);
        assert_eq!(
            &codes[codes.len() - 2..],
            ["wayland_nvidia", "amd_debug_kernel"]
        );
    }

    /// A GPU below Vulkan 1.3 warns (reims-vgpu unusable) but never blocks:
    /// the VM still boots on VMware SVGA.
    #[test]
    fn vulkan_below_1_3_warns_not_blocks() {
        let mut input = input(HostOs::Windows);
        input.vulkan.vulkan_ge_13 = Some(false);
        input.vulkan.vulkan_min_version = Some((1, 2, 154));
        let report = PreflightDoctor.check(&input);
        assert!(!report.has_blocker());
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.code == "vulkan_ge_13")
            .expect("vulkan_ge_13 finding is missing");
        assert_eq!(finding.level, Level::Warning);
        assert!(finding.message.contains("1.2.154"), "{}", finding.message);
        assert!(finding.message.contains("1.3"), "{}", finding.message);
    }

    /// Npcap backs bridge mode only: missing or unknown warns on Windows
    /// (never blocks — NAT/off VMs must still start), present stays
    /// silent like the WHPX-reset note, and Linux never reports it.
    #[test]
    fn npcap_missing_warns_on_windows_without_blocking() {
        let mut missing = input(HostOs::Windows);
        missing.network.npcap_available = Some(false);
        let report = PreflightDoctor.check(&missing);
        assert_eq!(level_of(&report, "npcap"), Some(Level::Warning));
        assert!(
            !report.has_blocker(),
            "missing Npcap must not block NAT VMs"
        );
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.code == "npcap")
            .expect("npcap finding");
        assert_eq!(finding.variant, "missing");
        assert!(
            finding.message.contains("Npcap is not installed"),
            "{}",
            finding.message
        );

        let mut unknown = input(HostOs::Windows);
        unknown.network.npcap_available = None;
        let report = PreflightDoctor.check(&unknown);
        assert_eq!(level_of(&report, "npcap"), Some(Level::Warning));
        assert!(!report.has_blocker());
        assert_eq!(
            report
                .findings
                .iter()
                .find(|finding| finding.code == "npcap")
                .expect("npcap unknown finding")
                .variant,
            "unknown"
        );

        // Present: silent, so the pinned healthy-host order stands.
        let present = PreflightDoctor.check(&input(HostOs::Windows));
        assert_eq!(level_of(&present, "npcap"), None);

        // Linux: Npcap is a Windows capture stack; the rule stays silent
        // whatever the injected fact says.
        for available in [Some(true), Some(false), None] {
            let mut linux = input(HostOs::Linux);
            linux.network.npcap_available = available;
            let report = PreflightDoctor.check(&linux);
            assert_eq!(
                level_of(&report, "npcap"),
                None,
                "Linux must not report npcap ({available:?})"
            );
        }
    }

    /// Linux TAP bridge prerequisites: silent without bridge VMs or
    /// when everything is present; one Warning naming every missing
    /// piece (never a blocker — NAT/off still start); Windows never
    /// reports it.
    #[test]
    fn bridge_linux_rule_warns_only_for_bridge_vms_with_missing_prerequisites() {
        let ready = |input: &mut PreflightInput| {
            input.network.linux_bridge_vms = 2;
            input.network.linux_iproute2 = Some(true);
            input.network.linux_tun_device = Some(true);
            input.network.linux_bridge_present = Some(true);
        };

        // No bridge VM: silent even with everything missing.
        let mut no_bridge_vm = input(HostOs::Linux);
        no_bridge_vm.network.linux_iproute2 = Some(false);
        no_bridge_vm.network.linux_tun_device = Some(false);
        no_bridge_vm.network.linux_bridge_present = Some(false);
        assert_eq!(
            level_of(&PreflightDoctor.check(&no_bridge_vm), "bridge-linux"),
            None
        );

        // Bridge VMs + every prerequisite present: silent (like a
        // present Npcap on Windows).
        let mut all_ready = input(HostOs::Linux);
        ready(&mut all_ready);
        assert_eq!(
            level_of(&PreflightDoctor.check(&all_ready), "bridge-linux"),
            None
        );

        // Bridge VMs + no bridge interface: the actionable warning.
        let mut no_bridge = input(HostOs::Linux);
        ready(&mut no_bridge);
        no_bridge.network.linux_bridge_present = Some(false);
        let report = PreflightDoctor.check(&no_bridge);
        assert!(
            !report.has_blocker(),
            "missing bridge must not block NAT VMs"
        );
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.code == "bridge-linux")
            .expect("bridge-linux finding");
        assert_eq!(finding.level, Level::Warning);
        assert_eq!(finding.variant, "missing");
        assert!(
            finding.message.contains("2 VM(s)") && finding.message.contains("reimsbr0"),
            "{}",
            finding.message
        );
        assert_eq!(
            finding.params,
            vec![
                (String::from("count"), String::from("2")),
                (
                    String::from("missing"),
                    String::from("a bridge interface (the bridge-prepare fix creates reimsbr0)")
                ),
            ]
        );

        // Everything missing (including unprobed None): all three named.
        let mut bare = input(HostOs::Linux);
        bare.network.linux_bridge_vms = 1;
        bare.network.linux_iproute2 = None;
        bare.network.linux_tun_device = Some(false);
        bare.network.linux_bridge_present = None;
        let report = PreflightDoctor.check(&bare);
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.code == "bridge-linux")
            .expect("bridge-linux finding");
        assert!(finding.message.contains("iproute2"), "{}", finding.message);
        assert!(
            finding.message.contains("/dev/net/tun"),
            "{}",
            finding.message
        );
        assert!(finding.message.contains("reimsbr0"), "{}", finding.message);

        // Windows: the Linux rule never runs, whatever the facts say.
        let mut windows = input(HostOs::Windows);
        ready(&mut windows);
        windows.network.linux_bridge_present = Some(false);
        assert_eq!(
            level_of(&PreflightDoctor.check(&windows), "bridge-linux"),
            None
        );
    }

    /// The first surface of the feature: 1.3 is a green check.
    #[test]
    fn vulkan_1_3_is_ok() {
        let input = input(HostOs::Windows);
        let report = PreflightDoctor.check(&input);
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.code == "vulkan_ge_13")
            .expect("vulkan_ge_13 finding is missing");
        assert_eq!(finding.level, Level::Ok);
    }
}
