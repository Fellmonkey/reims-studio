//! Apply implementations for the local runner.

use std::path::Path;

use super::super::commands::{
    bridge_prepare_command, content_fingerprint, hyperv_hypervisor_command, kvm_group_command,
    kvm_ignore_msrs_command, linux_tap_commands, max_map_count_command, min_ttl_command,
    raw_disks_command, tap_bridge_command, tap_install_command, udmabuf_command, usb_udev_command,
    whpx_command,
};
use super::super::constants::{
    KVM_IGNORE_MSRS_FILE, MAX_MAP_COUNT_FILE, MIN_TTL_FILE, disk_udev_content,
    kvm_ignore_msrs_modprobe_content, min_ttl_tmpfiles_content, sysctl_content,
    udmabuf_load_content, usb_udev_content,
};
use super::super::spec::MutationSpec;
use super::super::types::{RunnerError, RunnerEvidence};
use super::{autostart, exec, probe};

/// Applies a supported mutation and returns ownership evidence.
pub(super) fn apply(spec: &MutationSpec) -> Result<RunnerEvidence, RunnerError> {
    spec.validate().map_err(RunnerError)?;
    match spec {
        MutationSpec::Autostart { exe, workdir } => autostart::apply(exe, workdir),
        MutationSpec::Whpx => {
            exec::run_elevated_windows(&whpx_command())?;
            Ok(RunnerEvidence::default())
        }
        MutationSpec::HypervHypervisor => {
            exec::run_elevated_windows(&hyperv_hypervisor_command())?;
            Ok(RunnerEvidence::default())
        }
        MutationSpec::TapWindows {
            driver_dir,
            launcher_exe,
        } => {
            exec::run_elevated_windows(&tap_install_command(driver_dir, launcher_exe))?;
            Ok(RunnerEvidence {
                fingerprint: None,
                previous: probe::tap_adapter_guid(),
            })
        }
        MutationSpec::TapBridge { tap_guid } => {
            exec::run_elevated_windows(&tap_bridge_command(tap_guid))?;
            Ok(RunnerEvidence::default())
        }
        MutationSpec::Udmabuf => {
            exec::run_linux_elevated(&udmabuf_command())?;
            Ok(RunnerEvidence {
                fingerprint: Some(content_fingerprint(udmabuf_load_content().as_bytes())),
                previous: None,
            })
        }
        MutationSpec::KvmGroup { user } => {
            let previous = if probe::system_group_has_member("kvm", user) {
                "member"
            } else {
                "absent"
            };
            exec::run_linux_elevated(&kvm_group_command(user))?;
            Ok(RunnerEvidence {
                fingerprint: None,
                previous: Some(previous.to_owned()),
            })
        }
        MutationSpec::MaxMapCount { target } => {
            let previous =
                exec::read_u64(Path::new(MAX_MAP_COUNT_FILE)).map(|value| value.to_string());
            exec::run_linux_elevated(&max_map_count_command(*target))?;
            Ok(RunnerEvidence {
                fingerprint: Some(content_fingerprint(sysctl_content(*target).as_bytes())),
                previous,
            })
        }
        MutationSpec::MinTtl => {
            let previous = exec::read_u64(Path::new(MIN_TTL_FILE)).map(|value| value.to_string());
            exec::run_linux_elevated(&min_ttl_command())?;
            Ok(RunnerEvidence {
                fingerprint: Some(content_fingerprint(min_ttl_tmpfiles_content().as_bytes())),
                previous,
            })
        }
        MutationSpec::KvmIgnoreMsrs => {
            let previous = exec::read_text(Path::new(KVM_IGNORE_MSRS_FILE))
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| String::from("N"));
            exec::run_linux_elevated(&kvm_ignore_msrs_command())?;
            Ok(RunnerEvidence {
                fingerprint: Some(content_fingerprint(
                    kvm_ignore_msrs_modprobe_content().as_bytes(),
                )),
                previous: Some(previous),
            })
        }
        MutationSpec::UsbUdev => {
            exec::run_linux_elevated(&usb_udev_command())?;
            Ok(RunnerEvidence {
                fingerprint: Some(content_fingerprint(usb_udev_content().as_bytes())),
                previous: None,
            })
        }
        MutationSpec::RawDisks { user } => {
            let previous = if probe::system_group_has_member("disk", user) {
                "member"
            } else {
                "absent"
            };
            exec::run_linux_elevated(&raw_disks_command(user))?;
            Ok(RunnerEvidence {
                fingerprint: Some(content_fingerprint(disk_udev_content().as_bytes())),
                previous: Some(previous.to_owned()),
            })
        }
        MutationSpec::BridgePrepare => {
            exec::run_linux_elevated(&bridge_prepare_command())?;
            Ok(RunnerEvidence::default())
        }
        MutationSpec::LinuxTap { .. } => {
            let shell = linux_tap_commands(spec).join(" && ");
            if !shell.is_empty() {
                exec::run_linux_elevated(&shell)?;
            }
            Ok(RunnerEvidence::default())
        }
    }
}
