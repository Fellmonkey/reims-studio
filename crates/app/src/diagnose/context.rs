//! Preflight input mapping and the DNS context of one Doctor run.

use crate::Studio;
use crate::gpu_probe;
use crate::host_facts;
use reims_core::prelude::HostOs;
use reims_platform::AudioInput;
use reims_platform::GpuInput;
use reims_platform::HostInput;
use reims_platform::LinuxInput;
use reims_platform::NetworkInput;
use reims_platform::PreflightInput;
use reims_platform::VulkanInput;
use std::path::Path;

/// Builds the Pre-Flight input from facts that were already probed.
///
/// Kept apart from [`diagnose`] so the mapping is a pure transformation: the
/// probes stay in one place and the translation into [`PreflightInput`] can be
/// checked without touching the host.
pub(crate) fn preflight_input(
    os: HostOs,
    facts: &host_facts::Facts,
    gpu: &gpu_probe::Probe,
    planned_memory: Option<u64>,
    available_memory_mib: u64,
    windowed_vms: usize,
) -> PreflightInput {
    let nvidia = facts.nvidia
        || gpu
            .gpus
            .iter()
            .any(|device| device.label.to_ascii_lowercase().contains("nvidia"));
    // Vendor scope for the /dev/udmabuf rule: confirmed AMD (vendor id
    // 0x1002, or a Radeon label) blocks, a fully probed non-AMD list clears,
    // anything else stays unknown and only warns.
    let amd_gpu = if gpu.gpus.iter().any(|device| {
        device.vendor_id == 0x1002 || device.label.to_ascii_lowercase().contains("radeon")
    }) {
        Some(true)
    } else if gpu.answered && !gpu.gpus.is_empty() {
        Some(false)
    } else {
        None
    };
    PreflightInput {
        host: HostInput {
            os,
            filesystem: facts.filesystem.clone(),
            available_memory_mib,
            virtualization_enabled: facts.virtualization_enabled,
            hyperv_hypervisor_enabled: facts.hyperv_hypervisor_enabled,
            whpx: facts.whpx,
            color_depth: facts.color_depth,
            elevated: facts.elevated,
            cpu_vendor: facts.cpu_vendor,
            desktop_session: facts.desktop_session,
            windowed_vms,
            hybrid_cpu: None,
            whpx_reset_partition: None,
            xkbcommon_x11: facts.xkbcommon_x11_present,
        },
        linux: LinuxInput {
            kernel_release: facts.kernel_release.clone(),
            kvm_accessible: facts.kvm_accessible,
            kvm_ignore_msrs: facts.kvm_ignore_msrs,
            udmabuf_accessible: facts.udmabuf_accessible,
            udmabuf_list_limit: facts.udmabuf_list_limit,
            vm_max_map_count: facts.vm_max_map_count,
            min_ttl_ms: facts.min_ttl_ms,
            udev_rule_present: facts.udev_rule_present,
            usb_devices_usable: facts.usb_devices_usable,
            amd_debug_kernel: facts
                .kernel_release
                .as_deref()
                .is_some_and(|release| release.contains("debug")),
        },
        vulkan: VulkanInput {
            gpu_count: if facts.vulkan_probed {
                // Direct ash enumeration is authoritative; an empty result here
                // really means no visible physical device.
                facts.gpu_count
            } else if gpu.answered {
                gpu.gpus.len()
            } else {
                facts.gpu_count
            },
            identical_gpu_ids: if gpu.answered {
                gpu.identical_ids
            } else {
                facts.identical_gpu_ids
            },
            old_vulkan_loader: facts.old_vulkan_loader || gpu.old_loader,
            vulkan_loader: facts.vulkan_loader || gpu.answered,
            vulkan_probed: gpu.answered || facts.vulkan_probed,
            vulkan_ge_13: facts.vulkan_ge_13,
            vulkan_min_version: facts.vulkan_min_version,
        },
        gpu: GpuInput {
            nvidia_gpu: nvidia,
            amd_gpu,
            planned_memory_mib: planned_memory.unwrap_or(0),
            wayland_nvidia: nvidia
                && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty()),
        },
        audio: AudioInput {
            audio_enabled: true,
            sound_output: facts.sound_output,
            sound_input: facts.sound_input,
        },
        network: NetworkInput {
            // The probe answers only on Windows; elsewhere the fact is
            // `false` by construction and the gated rule never reads it,
            // so map it to unknown instead of a confident "missing".
            capture_available: (os == HostOs::Windows).then_some(facts.capture_available),
            // The Linux TAP prerequisites mirror the same convention:
            // probed facts on Linux, unknown elsewhere (the rule counts
            // non-true as missing, but it only runs on Linux). The
            // bridge-VM count is left 0 here — the diagnose caller,
            // which owns the VM list and the engine fact, stamps it in
            // (see `diagnose_with_dns`).
            linux_iproute2: (os == HostOs::Linux).then_some(facts.linux_iproute2_present),
            linux_tun_device: (os == HostOs::Linux).then_some(facts.linux_tun_present),
            linux_bridge_present: (os == HostOs::Linux).then_some(facts.linux_bridge_present),
            linux_bridge_vms: 0,
        },
    }
}

/// The DNS inputs one Doctor run judges: the VM's effective DNS mode
/// and what the guest last reported about its proxy. `guest_active`
/// is `None` exactly when no guest report exists (stopped VM or
/// boot-time run — the same `Unknown` as [`crate::GuestAgentState`]),
/// and the dns finding stays silent then, like the guest-agent one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DnsDoctorContext {
    pub mode: reims_core::contracts::DnsMode,
    pub guest_active: Option<bool>,
}

/// Builds the DNS context from the live studio state (the GUI Doctor
/// paths): the loaded VM's effective mode, and the guest's
/// `dns_active` report line when a report exists.
pub(crate) fn dns_doctor_context(
    studio: &Studio,
    agent_state: &crate::GuestAgentState,
) -> DnsDoctorContext {
    let mode = studio
        .vm_config
        .as_ref()
        .map_or(reims_core::contracts::DnsMode::Off, |config| {
            reims_core::contracts::effective_dns_config(config).mode
        });
    let guest_active = match agent_state {
        crate::GuestAgentState::Unknown => None,
        _ => Some(guest_dns_active(studio.bridge.network_report.as_deref())),
    };
    DnsDoctorContext { mode, guest_active }
}

/// The guest's last `dns_active` report line (`1`/`0`); a report
/// without the line (an agent predating host DNS) reads inactive.
pub(crate) fn guest_dns_active(report: Option<&str>) -> bool {
    report.is_some_and(|report| {
        report.lines().any(|line| {
            line.trim()
                .split_once('=')
                .is_some_and(|(key, value)| key.trim() == "dns_active" && value.trim() == "1")
        })
    })
}

pub(crate) fn dns_context_from_disk(root: &Path) -> DnsDoctorContext {
    use reims_core::contracts::DnsMode;

    let mut mode = DnsMode::Off;
    if let Ok(entries) = std::fs::read_dir(root.join("vms")) {
        for entry in entries.flatten() {
            let Ok(text) = std::fs::read_to_string(entry.path().join("vm.toml")) else {
                continue;
            };
            let Ok(config) = reims_core::contracts::parse_toml::<reims_core::contracts::VmConfig>(
                &text,
                &entry.path().join("vm.toml"),
            ) else {
                continue;
            };
            match reims_core::contracts::effective_dns_config(&config).mode {
                DnsMode::System => mode = DnsMode::System,
                DnsMode::Doh if !matches!(mode, DnsMode::System) => mode = DnsMode::Doh,
                DnsMode::Doh | DnsMode::Off => {}
            }
        }
    }
    DnsDoctorContext {
        mode,
        guest_active: None,
    }
}
