//! Pure revert scripts and probe scripts for the local runner.

use crate::proc::powershell_single_quoted;

use super::commands::elevated_powershell;
use super::constants::{
    BRIDGE_NAME, DISK_UDEV_FILE, KVM_IGNORE_MSRS_FILE, KVM_IGNORE_MSRS_MODPROBE_FILE, MIN_TTL_FILE,
    MIN_TTL_TMPFILES_FILE, SYSCTL_FILE, UDEV_FILE, UDMABUF_LOAD_FILE,
};

const WHPX_REMOVE_INNER: &str = "try { $f = Get-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -ErrorAction Stop; if ($f.State -eq 'Disabled') { exit 0 }; Disable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -NoRestart -ErrorAction Stop | Out-Null; exit 0 } catch { exit 1 }";

const HYPERV_REMOVE_INNER: &str = "try { foreach ($n in 'HypervisorPlatform','Microsoft-Hyper-V-Hypervisor') { $f = Get-WindowsOptionalFeature -Online -FeatureName $n -ErrorAction Stop; if ($f.State -ne 'Disabled') { Disable-WindowsOptionalFeature -Online -FeatureName $n -NoRestart -ErrorAction Stop | Out-Null } }; exit 0 } catch { exit 1 }";

const TAP_WINDOWS_REMOVE_INNER: &str = "try { Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object { $_.InterfaceDescription -like '*TAP-Windows*' } | Remove-NetAdapter -Confirm:$false -ErrorAction SilentlyContinue } catch { }; try { Get-PnpDevice -Class Net -ErrorAction SilentlyContinue | Where-Object { $_.FriendlyName -like '*TAP-Windows*' } | Remove-PnpDevice -Confirm:$false -ErrorAction SilentlyContinue } catch { }; exit 0";

const TAP_WINDOWS_TARGET_REMOVE_INNER: &str = r#"try { $guid = __GUID__; $a = Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object { $_.InterfaceGuid -eq $guid } | Select-Object -First 1; if ($a) { $row = (netsh bridge show adapter | Where-Object { $_ -match [regex]::Escape($guid) } | Select-Object -First 1); if ($row) { $list = (netsh bridge list) -join "`n"; $m = [regex]::Matches($list, '\{[0-9A-Fa-f-]+\}') | Select-Object -First 1; if ($m) { netsh bridge remove "$guid" from "$($m.Value)" | Out-Null } }; $pnp = $a.PnPDeviceID; Remove-NetAdapter -Name $a.Name -Confirm:$false -ErrorAction SilentlyContinue; if ($pnp) { Get-PnpDevice -InstanceId $pnp -ErrorAction SilentlyContinue | Remove-PnpDevice -Confirm:$false -ErrorAction SilentlyContinue } }; exit 0 } catch { exit 1 }"#;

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

/// Elevated command removing TAP-Windows adapters and PnP devices best-effort.
///
/// DriverStore packages are deliberately left alone because other software may
/// share them.
#[must_use]
pub(crate) fn tap_windows_remove_command() -> String {
    elevated_powershell(TAP_WINDOWS_REMOVE_INNER)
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
    format!("rm -f {UDMABUF_LOAD_FILE}; modprobe -r udmabuf 2>/dev/null || true")
}

/// Command removing a validated user from the kvm group.
#[must_use]
pub(crate) fn kvm_group_remove_command(user: &str) -> String {
    format!("gpasswd -d '{user}' kvm")
}

/// Script removing the sysctl persistence file and restoring the previous
/// numeric runtime value when one was recorded.
#[must_use]
pub(crate) fn max_map_count_remove_script(previous: Option<&str>) -> String {
    let previous = previous
        .filter(|value| value.parse::<u64>().is_ok())
        .unwrap_or("");
    format!(
        "rm -f {SYSCTL_FILE}; if [ -n '{previous}' ]; then sysctl -w vm.max_map_count='{previous}'; fi"
    )
}

/// Script removing the min_ttl tmpfiles persistence and restoring a recorded
/// numeric runtime value best-effort.
#[must_use]
pub(crate) fn min_ttl_remove_script(previous: Option<&str>) -> String {
    let previous = previous.filter(|value| value.parse::<u64>().is_ok());
    match previous {
        Some(value) => {
            format!(
                "rm -f {MIN_TTL_TMPFILES_FILE}; printf {value} > {MIN_TTL_FILE} 2>/dev/null || true"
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
        "rm -f {KVM_IGNORE_MSRS_MODPROBE_FILE}; printf N > {KVM_IGNORE_MSRS_FILE} 2>/dev/null || true"
    )
}

/// Script removing the USB udev rule and retriggering USB devices.
#[must_use]
pub(crate) fn usb_udev_remove_script() -> String {
    format!(
        "rm -f {UDEV_FILE} && udevadm control --reload && udevadm trigger --subsystem-match=usb"
    )
}

/// Script removing the raw-disk udev rule and retriggering block devices,
/// optionally removing the user from the disk group best-effort.
#[must_use]
pub(crate) fn raw_disks_remove_script(user: &str, previous: Option<&str>) -> String {
    let base = format!(
        "rm -f {DISK_UDEV_FILE} && udevadm control --reload && udevadm trigger --subsystem-match=block"
    );
    if previous == Some("member") {
        base
    } else {
        format!("{base} && {{ gpasswd -d '{user}' disk 2>/dev/null || true; }}")
    }
}

/// Script deleting the shared bridge best-effort.
#[must_use]
pub(crate) fn bridge_prepare_remove_script() -> String {
    format!("ip link del dev {BRIDGE_NAME} 2>/dev/null || true")
}

/// Script deleting a TAP device; cleanup mode additionally detaches the uplink
/// when this mutation attached it to the bridge.
#[must_use]
pub(crate) fn linux_tap_remove_script(
    tap: &str,
    uplink: &str,
    cleanup: bool,
    attach_uplink: bool,
) -> String {
    let mut script = format!("ip link del dev {tap} 2>/dev/null || true");
    if cleanup && attach_uplink {
        script.push_str(&format!(
            "; ip link set {uplink} nomaster 2>/dev/null || true"
        ));
    }
    script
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
