//! Pure revert scripts and probe scripts for the local runner.

use crate::proc::powershell_single_quoted;

use super::commands::elevated_powershell;
use super::constants::{
    BRIDGE_NAME, DISK_UDEV_FILE, KVM_IGNORE_MSRS_FILE, KVM_IGNORE_MSRS_MODPROBE_FILE, MIN_TTL_FILE,
    MIN_TTL_TMPFILES_FILE, SYSCTL_FILE, UDEV_FILE, UDMABUF_LIST_LIMIT_FILE,
    UDMABUF_LIST_LIMIT_MODPROBE_FILE, UDMABUF_LOAD_FILE,
};
use super::runner::probe::feature_was_enabled;

const WHPX_REMOVE_INNER: &str = "try { $f = Get-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -ErrorAction Stop; if ($f.State -eq 'Disabled') { exit 0 }; Disable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -NoRestart -ErrorAction Stop | Out-Null; exit 0 } catch { exit 1 }";

const HYPERV_REMOVE_INNER: &str = "try { foreach ($n in 'HypervisorPlatform','Microsoft-Hyper-V-Hypervisor') { $f = Get-WindowsOptionalFeature -Online -FeatureName $n -ErrorAction Stop; if ($f.State -ne 'Disabled') { Disable-WindowsOptionalFeature -Online -FeatureName $n -NoRestart -ErrorAction Stop | Out-Null } }; exit 0 } catch { exit 1 }";

fn hyperv_remove_inner_for(names: &[&str]) -> String {
    let names = names
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "try {{ foreach ($n in {names}) {{ $f = Get-WindowsOptionalFeature -Online -FeatureName $n -ErrorAction Stop; if ($f.State -ne 'Disabled') {{ Disable-WindowsOptionalFeature -Online -FeatureName $n -NoRestart -ErrorAction Stop | Out-Null }} }}; exit 0 }} catch {{ exit 1 }}"
    )
}

const TAP_WINDOWS_TARGET_REMOVE_INNER: &str = r#"try { $guid = __GUID__; $a = Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object { $_.InterfaceGuid -eq $guid } | Select-Object -First 1; if ($a) { $row = (netsh bridge show adapter | Where-Object { $_ -match [regex]::Escape($guid) } | Select-Object -First 1); if ($row) { $list = (netsh bridge list) -join "`n"; $m = [regex]::Matches($list, '\{[0-9A-Fa-f-]+\}') | Select-Object -First 1; if ($m) { netsh bridge remove "$guid" from "$($m.Value)" | Out-Null } }; $pnp = $a.PnPDeviceID; Remove-NetAdapter -Name $a.Name -Confirm:$false -ErrorAction SilentlyContinue; if ($pnp) { Get-PnpDevice -InstanceId $pnp -ErrorAction SilentlyContinue | Remove-PnpDevice -Confirm:$false -ErrorAction SilentlyContinue } }; if (Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object { $_.InterfaceGuid -eq $guid }) { exit 1 }; exit 0 } catch { exit 1 }"#;

/// Elevated command disabling HypervisorPlatform when it is enabled.
#[must_use]
pub(crate) fn whpx_remove_command() -> String {
    elevated_powershell(WHPX_REMOVE_INNER)
}

/// Elevated command disabling HypervisorPlatform and Hyper-V Hypervisor idempotently.
#[must_use]
pub(crate) fn hyperv_remove_command() -> String {
    elevated_powershell(HYPERV_REMOVE_INNER)
}

/// Scoped Hyper-V cleanup: disables only the features that were not already
/// enabled before the recorded apply, and returns `None` when nothing owned
/// remains to disable.
#[must_use]
pub(crate) fn hyperv_remove_command_for(previous: Option<&str>) -> Option<String> {
    let disable_platform = !feature_was_enabled(previous, "HypervisorPlatform");
    let disable_hypervisor = !feature_was_enabled(previous, "Microsoft-Hyper-V-Hypervisor");
    match (disable_platform, disable_hypervisor) {
        (true, true) => Some(hyperv_remove_command()),
        (false, false) => None,
        (true, false) => Some(elevated_powershell(&hyperv_remove_inner_for(&[
            "HypervisorPlatform",
        ]))),
        (false, true) => Some(elevated_powershell(&hyperv_remove_inner_for(&[
            "Microsoft-Hyper-V-Hypervisor",
        ]))),
    }
}

/// Elevated command removing only the TAP-Windows adapter recorded at apply
/// time (and its bridge membership and PnP device); driver packages stay.
#[must_use]
pub(crate) fn tap_windows_target_remove_command(guid: &str) -> String {
    let inner =
        TAP_WINDOWS_TARGET_REMOVE_INNER.replace("__GUID__", &powershell_single_quoted(guid));
    elevated_powershell(&inner)
}

/// PowerShell script printing the first TAP-Windows adapter's interface GUID.
#[must_use]
pub(crate) fn tap_windows_adapter_guid_script() -> String {
    String::from(
        "$ta = Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object { $_.InterfaceDescription -like '*TAP-Windows*' } | Select-Object -First 1; if ($ta) { $ta.InterfaceGuid }",
    )
}

/// Elevated command detaching `tap_guid` from its Windows network bridge.
#[must_use]
pub(crate) fn tap_bridge_remove_command(tap_guid: &str) -> String {
    let inner = format!(
        "try {{ $tap = {}; function Test-Bridged {{ $row = (netsh bridge show adapter | Where-Object {{ $_ -match [regex]::Escape($tap) }} | Select-Object -First 1); if (-not $row) {{ return $false }}; $t = ($row -split '\\s+'); return ($t[$t.Count-3] -eq 'Yes') }}; if (-not (Test-Bridged)) {{ exit 0 }}; $list = (netsh bridge list) -join \"`n\"; $m = [regex]::Matches($list, '\\{{[0-9A-Fa-f-]+\\}}') | Select-Object -First 1; if (-not $m) {{ exit 1 }}; netsh bridge remove \"$tap\" from \"$($m.Value)\" | Out-Null; if (Test-Bridged) {{ exit 1 }} else {{ exit 0 }} }} catch {{ exit 1 }}",
        powershell_single_quoted(tap_guid)
    );
    elevated_powershell(&inner)
}

/// Script removing the udmabuf modules-load file and unloading the module best-effort.
#[must_use]
pub(crate) fn udmabuf_remove_script() -> String {
    format!("rm -f {UDMABUF_LOAD_FILE} && {{ modprobe -r udmabuf 2>/dev/null || true; }}")
}

/// Script removing the owned udmabuf list_limit modprobe file and restoring the
/// previous runtime value when one was recorded as numeric.
#[must_use]
pub(crate) fn udmabuf_list_limit_remove_script(previous: Option<&str>) -> String {
    let previous = previous.filter(|value| value.parse::<u64>().is_ok());
    match previous {
        Some(value) => format!(
            "rm -f {UDMABUF_LIST_LIMIT_MODPROBE_FILE} && {{ printf {value} > {UDMABUF_LIST_LIMIT_FILE} 2>/dev/null || true; }}"
        ),
        None => format!("rm -f {UDMABUF_LIST_LIMIT_MODPROBE_FILE}"),
    }
}

/// Conditional group-member removal shared by kvm and disk-group cleanup.
fn group_member_remove_statement(user: &str, group: &str) -> String {
    format!(
        "if getent group {group} 2>/dev/null | cut -d: -f4 | tr ',' '\\n' | grep -qx '{user}'; then gpasswd -d '{user}' {group}; fi"
    )
}

/// Command removing a validated user from the kvm group when still a member.
#[must_use]
pub(crate) fn kvm_group_remove_command(user: &str) -> String {
    group_member_remove_statement(user, "kvm")
}

/// Script removing the sysctl persistence file and restoring the previous
/// numeric runtime value when one was recorded.
#[must_use]
pub(crate) fn max_map_count_remove_script(previous: Option<&str>) -> String {
    let previous = previous
        .filter(|value| value.parse::<u64>().is_ok())
        .unwrap_or("");
    if previous.is_empty() {
        format!("rm -f {SYSCTL_FILE}")
    } else {
        format!(
            "rm -f {SYSCTL_FILE} && {{ sysctl -w vm.max_map_count='{previous}' 2>/dev/null || true; }}"
        )
    }
}

/// Script removing the min_ttl tmpfiles persistence and restoring a recorded
/// numeric runtime value best-effort.
#[must_use]
pub(crate) fn min_ttl_remove_script(previous: Option<&str>) -> String {
    let previous = previous.filter(|value| value.parse::<u64>().is_ok());
    match previous {
        Some(value) => {
            format!(
                "rm -f {MIN_TTL_TMPFILES_FILE} && {{ printf {value} > {MIN_TTL_FILE} 2>/dev/null || true; }}"
            )
        }
        None => format!("rm -f {MIN_TTL_TMPFILES_FILE}"),
    }
}

/// Script removing the modprobe persistence and resetting the sysfs parameter
/// to `N` best-effort.
#[must_use]
pub(crate) fn kvm_ignore_msrs_remove_script() -> String {
    format!(
        "rm -f {KVM_IGNORE_MSRS_MODPROBE_FILE} && {{ printf N > {KVM_IGNORE_MSRS_FILE} 2>/dev/null || true; }}"
    )
}

/// Script removing the USB udev rule and retriggering USB devices when the
/// rule file exists.
#[must_use]
pub(crate) fn usb_udev_remove_script() -> String {
    format!(
        "if [ -e {UDEV_FILE} ]; then rm -f {UDEV_FILE} && udevadm control --reload && udevadm trigger --subsystem-match=usb; fi"
    )
}

/// Script removing the raw-disk udev rule and retriggering block devices,
/// optionally removing the user from the disk group.
#[must_use]
pub(crate) fn raw_disks_remove_script(user: &str, previous: Option<&str>) -> String {
    let mut script = format!(
        "if [ -e {DISK_UDEV_FILE} ]; then rm -f {DISK_UDEV_FILE} && udevadm control --reload && udevadm trigger --subsystem-match=block || exit 1; fi"
    );
    if previous != Some("member") {
        script.push_str(&format!(
            "; {}",
            group_member_remove_statement(user, "disk")
        ));
    }
    script
}

/// Script deleting the shared bridge when it exists; real deletion failures
/// still fail the cleanup.
#[must_use]
pub(crate) fn bridge_prepare_remove_script() -> String {
    format!(
        "if ip link show dev {BRIDGE_NAME} >/dev/null 2>&1; then ip link del dev {BRIDGE_NAME}; fi"
    )
}

/// Script deleting an owned TAP device and, during cleanup, detaching the
/// uplink when this mutation attached it to the bridge.
#[must_use]
pub(crate) fn linux_tap_remove_script(
    tap: &str,
    uplink: &str,
    create_tap: bool,
    cleanup: bool,
    attach_uplink: bool,
) -> String {
    let mut steps = Vec::new();
    if create_tap {
        steps.push(format!(
            "if ip link show dev {tap} >/dev/null 2>&1; then ip link del dev {tap}; fi"
        ));
    }
    if cleanup && attach_uplink {
        steps.push(format!(
            "if [ -e /sys/class/net/{uplink}/master ]; then ip link set {uplink} nomaster; fi"
        ));
    }
    if steps.is_empty() {
        String::from(":")
    } else {
        steps.join("; ")
    }
}

/// Probe script reporting whether `tap_guid` is actively bridged.
#[must_use]
pub(crate) fn tap_bridge_probe_script(tap_guid: &str) -> String {
    format!(
        "$tap = {}; $row = (netsh bridge show adapter | Where-Object {{ $_ -match [regex]::Escape($tap) }} | Select-Object -First 1); if (-not $row) {{ exit 1 }}; $t = ($row -split '\\s+'); if ($t[$t.Count-3] -eq 'Yes') {{ exit 0 }} else {{ exit 1 }}",
        powershell_single_quoted(tap_guid)
    )
}

/// Probe script reporting whether any TAP-Windows adapter or PnP device exists.
#[must_use]
pub(crate) fn tap_windows_probe_script() -> String {
    String::from(
        "$ta = Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object { $_.InterfaceDescription -like '*TAP-Windows*' } | Select-Object -First 1; if (-not $ta) { $ta = Get-PnpDevice -Class Net -ErrorAction SilentlyContinue | Where-Object { $_.FriendlyName -like '*TAP-Windows*' } | Select-Object -First 1 }; if ($ta) { exit 0 } else { exit 1 }",
    )
}

/// Probe command reading both Windows optional feature install states.
#[must_use]
pub(crate) fn windows_feature_probe_command() -> String {
    String::from(
        "(Get-CimInstance Win32_OptionalFeature -Filter \"Name='HypervisorPlatform' OR Name='Microsoft-Hyper-V-Hypervisor'\") | ForEach-Object { \"$($_.Name)=$($_.InstallState)\" }",
    )
}
