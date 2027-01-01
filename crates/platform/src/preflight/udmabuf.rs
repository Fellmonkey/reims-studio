//! udmabuf checks: device access and the list_limit tuning parameter.

use crate::host_mutations::UDMABUF_LIST_LIMIT_TARGET;

use super::{CheckContext, Finding, Level, PreflightInput};

pub(super) fn udmabuf_rule(input: &PreflightInput, context: &mut CheckContext) {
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

/// `udmabuf`'s `list_limit` caps how many memory lists the module tracks before
/// falling back to copies. When the module is not loaded the sysfs parameter is
/// absent (`None`), which is unknown rather than a problem, so no finding is
/// emitted. A value at or above [`UDMABUF_LIST_LIMIT_TARGET`] passes; below it
/// the guest's larger buffers are copied, which costs gigabytes of memory
/// traffic, so the Doctor warns and Host tuning offers the persistent fix.
pub(super) fn udmabuf_list_limit_rule(input: &PreflightInput, context: &mut CheckContext) {
    let Some(value) = input.linux.udmabuf_list_limit else {
        return;
    };
    let target = UDMABUF_LIST_LIMIT_TARGET;
    if value < target {
        context.push(Finding::keyed(
            "udmabuf.list_limit",
            Level::Warning,
            "low",
            format!(
                "udmabuf list_limit is {value}, below {target}: guest buffers past the limit are \
                 copied, which can cost gigabytes of memory traffic. Raise it to {target} in Host \
                 tuning."
            ),
            vec![
                (String::from("value"), value.to_string()),
                (String::from("target"), target.to_string()),
            ],
        ));
    } else {
        context.push(Finding::new(
            "udmabuf.list_limit",
            Level::Ok,
            format!("{value}: udmabuf list_limit is sufficient for this host."),
        ));
    }
}

#[cfg(test)]
mod tests {
    use crate::preflight::{
        AudioInput, GpuInput, HostInput, LinuxInput, NetworkInput, PreflightDoctor, PreflightInput,
        VulkanInput,
    };
    use crate::{Level, WhpxState};
    use reims_core::contracts::{CpuVendor, HostOs};

    fn input(limit: Option<u64>) -> PreflightInput {
        PreflightInput {
            host: HostInput {
                os: HostOs::Linux,
                filesystem: String::from("ext4"),
                available_memory_mib: 16_384,
                virtualization_enabled: Some(true),
                hyperv_hypervisor_enabled: false,
                whpx: WhpxState::Unknown,
                color_depth: Some(32),
                elevated: false,
                cpu_vendor: CpuVendor::Amd,
                desktop_session: true,
                windowed_vms: 0,
                hybrid_cpu: Some(crate::CpuTopology::homogeneous_fallback()),
                whpx_reset_partition: None,
                xkbcommon_x11: true,
            },
            linux: LinuxInput {
                kernel_release: Some(String::from("7.2.0-generic")),
                kvm_accessible: true,
                kvm_ignore_msrs: Some(true),
                udmabuf_accessible: true,
                udmabuf_list_limit: limit,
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
                capture_available: None,
                linux_iproute2: Some(true),
                linux_tun_device: Some(true),
                linux_bridge_present: Some(true),
                linux_bridge_vms: 0,
            },
        }
    }

    #[test]
    fn udmabuf_list_limit_warns_below_target_passes_at_or_above_and_skips_unknown() {
        let unknown = PreflightDoctor.check(&input(None));
        assert!(
            unknown
                .findings
                .iter()
                .all(|finding| finding.code != "udmabuf.list_limit"),
            "absent parameter must not produce a finding"
        );

        let low_input = input(Some(64));
        let low = PreflightDoctor.check(&low_input);
        let finding = low
            .findings
            .iter()
            .find(|finding| finding.code == "udmabuf.list_limit")
            .expect("low list_limit warns");
        assert_eq!(finding.level, Level::Warning);
        assert_eq!(finding.variant, "low");
        assert!(finding.message.contains("32768"), "{}", finding.message);
        assert!(!low.has_blocker());

        for value in [32_768, 65_536] {
            let report = PreflightDoctor.check(&input(Some(value)));
            assert!(
                report
                    .findings
                    .iter()
                    .any(|finding| finding.code == "udmabuf.list_limit"
                        && finding.level == Level::Ok),
                "value {value} passes"
            );
        }

        let mut windows = input(Some(64));
        windows.host.os = HostOs::Windows;
        let report = PreflightDoctor.check(&windows);
        assert!(
            report
                .findings
                .iter()
                .all(|finding| finding.code != "udmabuf.list_limit"),
            "Windows must not report the Linux-only parameter"
        );
    }

    #[test]
    fn moved_udmabuf_rule_still_blocks_missing_device_for_amd() {
        let mut check = input(Some(32_768));
        check.linux.udmabuf_accessible = false;
        let report = PreflightDoctor.check(&check);
        assert_eq!(
            report
                .findings
                .iter()
                .find(|finding| finding.code == "udmabuf")
                .map(|finding| finding.level),
            Some(Level::Blocker)
        );
    }
}
