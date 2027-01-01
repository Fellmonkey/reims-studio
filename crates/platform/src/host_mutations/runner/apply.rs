//! Apply implementations for the local runner.

use std::path::Path;

use super::super::commands::{
    bridge_prepare_command, content_fingerprint, hyperv_hypervisor_command, kvm_group_command,
    kvm_ignore_msrs_command, linux_tap_commands, max_map_count_command, min_ttl_command,
    raw_disks_command, tap_bridge_command, tap_install_command, udmabuf_command,
    udmabuf_list_limit_command, usb_udev_command, whpx_command,
};
use super::super::constants::{
    KVM_IGNORE_MSRS_FILE, MAX_MAP_COUNT_FILE, MIN_TTL_FILE, UDMABUF_LIST_LIMIT_FILE,
    disk_udev_content, kvm_ignore_msrs_modprobe_content, min_ttl_tmpfiles_content, sysctl_content,
    udmabuf_list_limit_modprobe_content, udmabuf_load_content, usb_udev_content,
};
use super::super::revert_scripts::{
    hyperv_remove_command_for, max_map_count_remove_script, min_ttl_remove_script,
    raw_disks_remove_script, whpx_remove_command,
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
            let previous = probe::windows_feature_states()
                .ok_or_else(|| {
                    RunnerError(String::from(
                        "cannot read Windows optional feature state before apply",
                    ))
                })
                .map(probe::feature_states_previous)?;
            if let Err(error) = exec::run_elevated_windows(&whpx_command()) {
                if !probe::feature_was_enabled(Some(&previous), "HypervisorPlatform") {
                    let _ = exec::run_elevated_windows(&whpx_remove_command());
                }
                return Err(error);
            }
            Ok(RunnerEvidence {
                fingerprint: None,
                previous: Some(previous),
            })
        }
        MutationSpec::HypervHypervisor => {
            let previous = probe::windows_feature_states()
                .ok_or_else(|| {
                    RunnerError(String::from(
                        "cannot read Windows optional feature state before apply",
                    ))
                })
                .map(probe::feature_states_previous)?;
            if let Err(error) = exec::run_elevated_windows(&hyperv_hypervisor_command()) {
                if let Some(command) = hyperv_remove_command_for(Some(&previous)) {
                    let _ = exec::run_elevated_windows(&command);
                }
                return Err(error);
            }
            Ok(RunnerEvidence {
                fingerprint: None,
                previous: Some(previous),
            })
        }
        MutationSpec::TapWindows {
            driver_dir,
            launcher_exe,
        } => {
            if let Err(error) =
                exec::run_elevated_windows(&tap_install_command(driver_dir, launcher_exe))
            {
                if let Some(Some(guid)) = probe::tap_adapter_guid_probe() {
                    let _ = exec::run_elevated_windows(
                        &super::super::revert_scripts::tap_windows_target_remove_command(&guid),
                    );
                }
                return Err(error);
            }
            let guid = probe::tap_adapter_guid_probe()
                .ok_or_else(|| {
                    RunnerError(String::from(
                        "cannot inspect TAP-Windows adapters after installation",
                    ))
                })?
                .ok_or_else(|| {
                    RunnerError(String::from(
                        "TAP-Windows adapter identity was not found after installation",
                    ))
                })?;
            Ok(RunnerEvidence {
                fingerprint: None,
                previous: Some(guid),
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
        MutationSpec::UdmabufListLimit { target } => {
            let previous =
                exec::read_u64(Path::new(UDMABUF_LIST_LIMIT_FILE)).map(|value| value.to_string());
            if let Err(error) = exec::run_linux_elevated(&udmabuf_list_limit_command(*target)) {
                let _ = exec::run_linux_elevated(
                    &super::super::revert_scripts::udmabuf_list_limit_remove_script(
                        previous.as_deref(),
                    ),
                );
                return Err(error);
            }
            Ok(RunnerEvidence {
                fingerprint: Some(content_fingerprint(
                    udmabuf_list_limit_modprobe_content(*target).as_bytes(),
                )),
                previous,
            })
        }
        MutationSpec::KvmGroup { user } => {
            let previous = if probe::system_group_has_member("kvm", user) {
                "member"
            } else {
                "absent"
            };
            if let Err(error) = exec::run_linux_elevated(&kvm_group_command(user)) {
                if previous == "absent" {
                    let _ = exec::run_linux_elevated(
                        &super::super::revert_scripts::kvm_group_remove_command(user),
                    );
                }
                return Err(error);
            }
            Ok(RunnerEvidence {
                fingerprint: None,
                previous: Some(previous.to_owned()),
            })
        }
        MutationSpec::MaxMapCount { target } => {
            let previous =
                exec::read_u64(Path::new(MAX_MAP_COUNT_FILE)).map(|value| value.to_string());
            if let Err(error) = exec::run_linux_elevated(&max_map_count_command(*target)) {
                let _ = exec::run_linux_elevated(&max_map_count_remove_script(previous.as_deref()));
                return Err(error);
            }
            Ok(RunnerEvidence {
                fingerprint: Some(content_fingerprint(sysctl_content(*target).as_bytes())),
                previous,
            })
        }
        MutationSpec::MinTtl => {
            let previous = exec::read_u64(Path::new(MIN_TTL_FILE)).map(|value| value.to_string());
            if let Err(error) = exec::run_linux_elevated(&min_ttl_command()) {
                let _ = exec::run_linux_elevated(&min_ttl_remove_script(previous.as_deref()));
                return Err(error);
            }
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
            if let Err(error) = exec::run_linux_elevated(&raw_disks_command(user)) {
                let _ = exec::run_linux_elevated(&raw_disks_remove_script(user, Some(previous)));
                return Err(error);
            }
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
        MutationSpec::AppShortcut { .. } => super::app_shortcut::apply(spec),
        MutationSpec::AppFileAssociations { .. } => super::app_associations::apply(spec),
    }
}
