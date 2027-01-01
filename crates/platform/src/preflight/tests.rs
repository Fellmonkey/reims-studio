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
use crate::preflight::{desktop_check, sound_check, usb_check};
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
            udmabuf_list_limit: Some(32_768),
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
            capture_available: Some(true),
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
        // Unknown recording with a proven output passes: the
        // Windows facts batch reports output but not recording
        // devices, and a proven absence (`Some(false)`, row above)
        // is what warns.
        (true, Some(true), None, Level::Ok),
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
            udmabuf_list_limit: Some(32_768),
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
            capture_available: Some(true),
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
            "udmabuf.list_limit",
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

/// The capture driver (TAP-Windows or Npcap) backs bridge mode only:
/// missing or unknown warns on Windows (never blocks — NAT/off VMs
/// must still start), present stays silent like the WHPX-reset note,
/// and Linux never reports it.
#[test]
fn capture_missing_warns_on_windows_without_blocking() {
    let mut missing = input(HostOs::Windows);
    missing.network.capture_available = Some(false);
    let report = PreflightDoctor.check(&missing);
    assert_eq!(level_of(&report, "capture-driver"), Some(Level::Warning));
    assert!(
        !report.has_blocker(),
        "missing capture driver must not block NAT VMs"
    );
    let finding = report
        .findings
        .iter()
        .find(|finding| finding.code == "capture-driver")
        .expect("capture-driver finding");
    assert_eq!(finding.variant, "missing");
    assert!(
        finding.message.contains("No capture driver is installed"),
        "{}",
        finding.message
    );

    let mut unknown = input(HostOs::Windows);
    unknown.network.capture_available = None;
    let report = PreflightDoctor.check(&unknown);
    assert_eq!(level_of(&report, "capture-driver"), Some(Level::Warning));
    assert!(!report.has_blocker());
    assert_eq!(
        report
            .findings
            .iter()
            .find(|finding| finding.code == "capture-driver")
            .expect("capture-driver unknown finding")
            .variant,
        "unknown"
    );

    // Present: silent, so the pinned healthy-host order stands.
    let present = PreflightDoctor.check(&input(HostOs::Windows));
    assert_eq!(level_of(&present, "capture-driver"), None);

    // Linux: the capture driver is a Windows stack; the rule stays
    // silent whatever the injected fact says.
    for available in [Some(true), Some(false), None] {
        let mut linux = input(HostOs::Linux);
        linux.network.capture_available = available;
        let report = PreflightDoctor.check(&linux);
        assert_eq!(
            level_of(&report, "capture-driver"),
            None,
            "Linux must not report capture-driver ({available:?})"
        );
    }
}

/// The TAP backend needs the TAP adapter in the Windows network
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
