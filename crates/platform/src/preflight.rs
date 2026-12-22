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
//!         capture_available: Some(true),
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
/// through a capture driver on the selected uplink, so the Windows-only
/// `capture-driver` rule judges it; every other mode (NAT, off) runs
/// without it, which is why a missing capture driver only warns here —
/// the bridge *plan* refuses at VM start instead of the Doctor blocking
/// every VM.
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
    pub capture_available: Option<bool>,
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
    capture_rule,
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
    /// Evaluates `input` and returns the report.
    ///
    /// Mostly pure over the injected facts, but two rules fall back to a
    /// live host probe when their input field is `None`: the CPU topology
    /// ([`HostInput::hybrid_cpu`]) and the `WinHvPlatform.dll` export check
    /// ([`HostInput::whpx_reset_partition`]). Callers that need a host-free
    /// evaluation fill both fields; callers that leave them `None` must run
    /// this off the UI thread (the app does: it is called inside
    /// `spawn_blocking`).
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
#[expect(
    unsafe_code,
    reason = "the WHPX LoadLibraryW/GetProcAddress probe below is the only unsafe call in this pure-policy module; the module handle is intentionally never freed and the proc address is only checked for presence, never called"
)]
fn probe_whpx_reset_partition() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    // SAFETY: `LoadLibraryW` loads `WinHvPlatform.dll` by literal name
    // (the `w!` wide string is NUL-terminated and alive for the call);
    // the returned module handle is deliberately never freed, so it
    // and any proc address read from it stay valid for the probe's
    // whole use — which is only a presence check: `GetProcAddress`
    // below is never transmuted or called. A null handle (library
    // absent) answers "present" so the caller stays silent where
    // WHPX is not installed at all.
    unsafe {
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
fn capture_rule(input: &PreflightInput, context: &mut CheckContext) {
    if input.host.os != HostOs::Windows {
        return;
    }
    match input.network.capture_available {
        Some(true) => {}
        Some(false) => context.push(Finding::keyed(
            "capture-driver",
            Level::Warning,
            "missing",
            "No capture driver is installed (Npcap or TAP-Windows): bridge \
             networking mode is unavailable (NAT and off modes are \
             unaffected). Install a capture driver to bridge a guest to \
             a physical uplink.",
            Vec::new(),
        )),
        None => context.push(Finding::keyed(
            "capture-driver",
            Level::Warning,
            "unknown",
            "Capture driver presence could not be verified (Npcap or \
             TAP-Windows): bridge networking mode may be unavailable. \
             NAT and off modes are unaffected.",
            Vec::new(),
        )),
    }
}

/// Linux bridge networking runs the guest NIC over a kernel TAP device
/// attached to a host bridge — no capture stack, hence no `capture-driver` rule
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
    // Unknown recording is not a failure: the Windows probe cannot
    // classify `Win32_SoundDevice` into input/output, so it always
    // reports `sound_input: None` there. Warning on that alone would
    // flag every healthy Windows host, while a proven absence above
    // (`Some(false)`) still warns. Only an unknown output — the
    // device class every VM needs — stays unverified.
    if input.audio.sound_output.is_none() {
        return Finding::keyed(
            "audio",
            Level::Warning,
            "unknown",
            "Audio devices are unknown: the host probe could not enumerate them.",
            Vec::new(),
        );
    }
    if input.audio.sound_input == Some(true) {
        Finding::new("audio", Level::Ok, "Output and recording devices found.")
    } else {
        Finding::new("audio", Level::Ok, "Output devices found.")
    }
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

/// Returns available memory in MiB from the host, delegating to
/// [`crate::metrics::available_memory_mib`] (the public name the app
/// already imports from here stays).
pub fn available_memory_mib() -> u64 {
    crate::metrics::available_memory_mib()
}

#[cfg(test)]
mod tests;
