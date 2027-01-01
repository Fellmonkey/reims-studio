//! Revert implementations for the local runner.

use std::path::Path;

use super::super::constants::{
    DISK_UDEV_FILE, KVM_IGNORE_MSRS_MODPROBE_FILE, MIN_TTL_TMPFILES_FILE, SYSCTL_FILE, UDEV_FILE,
    UDMABUF_LIST_LIMIT_MODPROBE_FILE, UDMABUF_LOAD_FILE, disk_udev_content,
    kvm_ignore_msrs_modprobe_content, min_ttl_tmpfiles_content, sysctl_content,
    udmabuf_list_limit_modprobe_content, udmabuf_load_content, usb_udev_content,
};
use super::super::revert_scripts::{
    bridge_prepare_remove_script, hyperv_remove_command_for, kvm_group_remove_command,
    kvm_ignore_msrs_remove_script, linux_tap_remove_script, max_map_count_remove_script,
    min_ttl_remove_script, raw_disks_remove_script, tap_bridge_remove_command,
    tap_windows_target_remove_command, udmabuf_list_limit_remove_script, udmabuf_remove_script,
    usb_udev_remove_script, whpx_remove_command,
};
use super::super::spec::MutationSpec;
use super::super::types::{HostMutationRecord, RevertMode, RunnerError};
use super::{autostart, exec, probe};

/// Reverts a supported mutation, verifying recorded file fingerprints first.
pub(super) fn revert(
    spec: &MutationSpec,
    record: Option<&HostMutationRecord>,
    mode: RevertMode,
) -> Result<(), RunnerError> {
    spec.validate_for_remove().map_err(RunnerError)?;
    let previous = record.and_then(|record| record.previous.as_deref());
    match spec {
        MutationSpec::Autostart { .. } => autostart::revert(spec, record),
        MutationSpec::Whpx => {
            // A failed apply (no record) already rolled back the exact
            // features it touched inside `apply`, because only that path
            // still holds the pre-apply snapshot.
            if record.is_none() || probe::feature_was_enabled(previous, "HypervisorPlatform") {
                return Ok(());
            }
            exec::run_elevated_windows(&whpx_remove_command())
        }
        MutationSpec::HypervHypervisor => {
            if record.is_none() {
                return Ok(());
            }
            match hyperv_remove_command_for(previous) {
                Some(command) => exec::run_elevated_windows(&command),
                None => Ok(()),
            }
        }
        MutationSpec::TapWindows { .. } => match record {
            Some(record) => match record
                .previous
                .as_deref()
                .filter(|guid| !guid.trim().is_empty())
            {
                Some(guid) => exec::run_elevated_windows(&tap_windows_target_remove_command(guid)),
                None => Err(RunnerError(String::from(
                    "stale: TAP-Windows adapter identity was not recorded",
                ))),
            },
            // A failed new apply already removed the adapter it created
            // inside the runner; never sweep unrelated TAP-Windows adapters.
            None => Ok(()),
        },
        MutationSpec::TapBridge { tap_guid } => {
            exec::run_elevated_windows(&tap_bridge_remove_command(tap_guid))
        }
        MutationSpec::Udmabuf => {
            let expected = udmabuf_load_content();
            if !exec::recorded_file_allows_revert(Path::new(UDMABUF_LOAD_FILE), record, &expected)?
            {
                return Ok(());
            }
            exec::run_linux_elevated(&udmabuf_remove_script())
        }
        MutationSpec::UdmabufListLimit { target } => {
            let expected = udmabuf_list_limit_modprobe_content(*target);
            if !exec::recorded_file_allows_revert(
                Path::new(UDMABUF_LIST_LIMIT_MODPROBE_FILE),
                record,
                &expected,
            )? {
                return Ok(());
            }
            let previous = record.and_then(|record| record.previous.as_deref());
            exec::run_linux_elevated(&udmabuf_list_limit_remove_script(previous))
        }
        MutationSpec::KvmGroup { user } => {
            let previous = record.and_then(|record| record.previous.as_deref());
            if record.is_none() || previous == Some("member") {
                return Ok(());
            }
            exec::run_linux_elevated(&kvm_group_remove_command(user))
        }
        MutationSpec::MaxMapCount { target } => {
            if record.is_none() {
                return Ok(());
            }
            let expected = sysctl_content(*target);
            if !exec::recorded_file_allows_revert(Path::new(SYSCTL_FILE), record, &expected)? {
                return Ok(());
            }
            let previous = record.and_then(|record| record.previous.as_deref());
            exec::run_linux_elevated(&max_map_count_remove_script(previous))
        }
        MutationSpec::MinTtl => {
            if record.is_none() {
                return Ok(());
            }
            let expected = min_ttl_tmpfiles_content();
            if !exec::recorded_file_allows_revert(
                Path::new(MIN_TTL_TMPFILES_FILE),
                record,
                &expected,
            )? {
                return Ok(());
            }
            let previous = record.and_then(|record| record.previous.as_deref());
            exec::run_linux_elevated(&min_ttl_remove_script(previous))
        }
        MutationSpec::KvmIgnoreMsrs => {
            let expected = kvm_ignore_msrs_modprobe_content();
            if !exec::recorded_file_allows_revert(
                Path::new(KVM_IGNORE_MSRS_MODPROBE_FILE),
                record,
                &expected,
            )? {
                return Ok(());
            }
            exec::run_linux_elevated(&kvm_ignore_msrs_remove_script())
        }
        MutationSpec::UsbUdev => {
            let expected = usb_udev_content();
            if !exec::recorded_file_allows_revert(Path::new(UDEV_FILE), record, &expected)? {
                return Ok(());
            }
            exec::run_linux_elevated(&usb_udev_remove_script())
        }
        MutationSpec::RawDisks { user } => {
            if record.is_none() {
                return Ok(());
            }
            let expected = disk_udev_content();
            if !exec::recorded_file_allows_revert(Path::new(DISK_UDEV_FILE), record, &expected)? {
                return Ok(());
            }
            let previous = match record {
                Some(record) => record.previous.as_deref(),
                None => Some("member"),
            };
            exec::run_linux_elevated(&raw_disks_remove_script(user, previous))
        }
        MutationSpec::BridgePrepare => exec::run_linux_elevated(&bridge_prepare_remove_script()),
        MutationSpec::LinuxTap {
            tap,
            uplink,
            create_tap,
            attach_uplink,
            ..
        } => {
            // A failed new apply rolls back without a record and must undo the
            // uplink enrollment too; stopping a recorded VM (record present,
            // Remove mode) deletes only an owned TAP and leaves shared topology.
            let cleanup =
                matches!(mode, RevertMode::Cleanup) || (record.is_none() && *attach_uplink);
            exec::run_linux_elevated(&linux_tap_remove_script(
                tap,
                uplink,
                *create_tap,
                cleanup,
                *attach_uplink,
            ))
        }
        MutationSpec::AppShortcut { .. } => super::app_shortcut::revert(spec, record),
        MutationSpec::AppFileAssociations { .. } => super::app_associations::revert(spec, record),
    }
}
