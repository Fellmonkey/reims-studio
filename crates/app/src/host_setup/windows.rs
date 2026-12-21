//! Windows host fixes: Windows Hypervisor Platform, the Hyper-V hypervisor
//! feature and the TAP-Windows driver/bridge commands.

use std::path::Path;
use std::time::Duration;

use super::HostFix;
#[cfg(not(target_os = "linux"))]
use super::apply;
#[cfg(not(target_os = "linux"))]
use reims_core::prelude::HostOs;

/// The PowerShell probe reading both Windows optional features'
/// `InstallState` (`1` = enabled) in one process: one cold
/// PowerShell start serves the whole fixes list instead of one
/// start per feature. Feature names are internal constants, never
/// user input.
pub(super) fn windows_feature_probe_command() -> String {
    String::from(
        "(Get-CimInstance Win32_OptionalFeature -Filter \"Name='HypervisorPlatform' OR Name='Microsoft-Hyper-V-Hypervisor'\") | ForEach-Object { \"$($_.Name)=$($_.InstallState)\" }",
    )
}

/// `(HypervisorPlatform, Microsoft-Hyper-V-Hypervisor)` install
/// states from one bounded PowerShell probe.
pub(super) fn windows_feature_states() -> (Option<u32>, Option<u32>) {
    // Bounded like every other host probe: a wedged PowerShell must
    // not stall the Doctor worker forever. `run_bounded_output` also
    // carries the no-console-window flag on Windows, so no separate
    // `no_console_window` step is needed. 15 s covers a cold
    // PowerShell start plus the CIM query with room to spare.
    let Some(output) = reims_platform::run_bounded_output(
        "powershell.exe",
        &["-NoProfile", "-Command", &windows_feature_probe_command()],
        Duration::from_secs(15),
    ) else {
        return (None, None);
    };
    if !output.status.success() {
        return (None, None);
    }
    let mut states = (None, None);
    for line in crate::output::stdout(&output).lines() {
        let Some((name, state)) = line.trim().split_once('=') else {
            continue;
        };
        let parsed = state.trim().parse::<u32>().ok();
        match name.trim() {
            "HypervisorPlatform" => states.0 = parsed,
            "Microsoft-Hyper-V-Hypervisor" => states.1 = parsed,
            _ => {}
        }
    }
    states
}

pub(super) fn whpx_fix(done: bool) -> HostFix {
    // Only this step is elevated; Windows asks for administrator rights and
    // the feature takes effect at the next restart.
    let inner = "try { Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -All -NoRestart -ErrorAction Stop | Out-Null; exit 0 } catch { exit 1 }";
    let command = elevated_powershell(inner);
    HostFix {
        code: "whpx",
        title: String::from("Windows Hypervisor Platform"),
        detail: if done {
            String::from("Already enabled. VMs run on WHPX.")
        } else {
            String::from("Windows will ask for administrator rights; restart after enabling.")
        },
        variant: if done { "done" } else { "pending" },
        params: Vec::new(),
        command,
        done,
        restart: true,
    }
}

/// The elevated command answering the `hyperv_hypervisor` preflight
/// blocker. WHPX runs on the Microsoft Hyper-V Hypervisor itself, so
/// enabling `HypervisorPlatform` alone (the `whpx` fix) is not enough
/// when that feature is off; this enables both, in the DISM syntax the
/// finding itself prescribes (`dism /online /enable-feature
/// /featurename:<feature> /all /norestart`). DISM exit `3010` means
/// "enabled, reboot required" with `/norestart` and counts as success.
/// Elevation mirrors [`whpx_fix`]: one UAC prompt, effect at restart.
pub(super) fn hyperv_hypervisor_command() -> String {
    let inner = "try { & dism.exe /online /enable-feature /featurename:HypervisorPlatform /all /norestart; if ($LASTEXITCODE -ne 0 -and $LASTEXITCODE -ne 3010) { exit 1 }; & dism.exe /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all /norestart; if ($LASTEXITCODE -ne 0 -and $LASTEXITCODE -ne 3010) { exit 1 }; exit 0 } catch { exit 1 }";
    elevated_powershell(inner)
}

pub(super) fn hyperv_hypervisor_fix(done: bool) -> HostFix {
    HostFix {
        code: "hyperv_hypervisor",
        title: String::from("Microsoft Hyper-V Hypervisor"),
        detail: if done {
            String::from("Already enabled. WHPX has its hypervisor.")
        } else {
            String::from("Windows will ask for administrator rights; restart after enabling.")
        },
        variant: if done { "done" } else { "pending" },
        params: Vec::new(),
        command: hyperv_hypervisor_command(),
        done,
        restart: true,
    }
}

/// The elevated runner shared by every Windows fix: one UAC prompt that
/// executes `inner` in an elevated PowerShell. `inner` is embedded as a
/// single-quoted literal (`reims_platform::powershell_single_quoted`),
/// never as bare script text.
fn elevated_powershell(inner: &str) -> String {
    format!(
        "Start-Process powershell.exe -Verb RunAs -Wait -ArgumentList '-NoProfile','-Command',{} | Out-Null",
        reims_platform::powershell_single_quoted(inner)
    )
}

/// Whether a packet-capture backend is already usable on Windows:
/// Npcap present or a TAP-Windows adapter registered (the same
/// probe packetbridge's `available()` runs), so the fix's done
/// state and the bridge plan can never disagree.
pub(super) fn tap_done() -> bool {
    reims_packetbridge::available().is_ok()
}

/// PowerShell body (with `$tap` preset to the TAP adapter GUID)
/// joining that adapter to the physical adapter carrying the
/// default IPv4 route in the Windows network bridge: `netsh bridge
/// create`, falling back to `netsh bridge add` into the first
/// existing bridge when create refuses (the physical side already
/// bridged). Idempotent — an already-bridged TAP exits 0 untouched —
/// and success is re-verified against `netsh bridge show adapter`
/// before the script may exit 0. Failure exits 1. This is an
/// invisible implementation detail of the TAP paths (the install
/// fix and the first bridge-mode start), never a separate user step.
const TAP_BRIDGE_BODY: &str = r#"function Test-Bridged { $row = (netsh bridge show adapter | Where-Object { $_ -match [regex]::Escape($tap) } | Select-Object -First 1); if (-not $row) { return $false }; $t = ($row -split '\s+'); return ($t[$t.Count-3] -eq 'Yes') }; if (Test-Bridged) { exit 0 }; $phys = Get-NetRoute -DestinationPrefix '0.0.0.0/0' -AddressFamily IPv4 | Sort-Object RouteMetric | Select-Object -First 1; if (-not $phys) { exit 1 }; $adapter = Get-NetAdapter -InterfaceIndex $phys.InterfaceIndex; if (-not $adapter.HardwareInterface -or $adapter.MediaType -ne '802.3') { $adapter = Get-NetAdapter | Where-Object { $_.HardwareInterface -and $_.Status -eq 'Up' -and $_.MediaType -eq '802.3' } | Select-Object -First 1 }; if (-not $adapter) { exit 1 }; $pg = $adapter.InterfaceGuid; if (-not $pg) { exit 1 }; netsh bridge create "$tap" "$pg" | Out-Null; if ($LASTEXITCODE -ne 0) { $list = (netsh bridge list) -join "`n"; $m = [regex]::Matches($list, '\{[0-9A-Fa-f-]+\}') | Select-Object -First 1; if (-not $m) { exit 1 }; netsh bridge add "$tap" to "$($m.Value)" | Out-Null; if ($LASTEXITCODE -ne 0) { exit 1 } }; if (Test-Bridged) { } else { exit 1 }"#;

/// The elevated command joining `tap_guid` to the physical adapter
/// (see [`TAP_BRIDGE_BODY`]), for the start-time prepare below.
#[cfg(any(not(target_os = "linux"), test))]
pub(super) fn tap_bridge_command(tap_guid: &str) -> String {
    let inner = format!(
        "try {{ $tap = {}; {TAP_BRIDGE_BODY} }} catch {{ exit 1 }}",
        reims_platform::powershell_single_quoted(tap_guid)
    );
    elevated_powershell(&inner)
}

/// Ensures the TAP-Windows adapter named by `tap_guid` (any
/// spelling) is a member of the Windows network bridge, creating
/// the membership elevated when missing (one UAC prompt; a warm,
/// already-bridged adapter still pays the prompt because the check
/// itself runs elevated — callers probe cheaply first). This is the
/// bridge-mode start's prepare step, mirroring the Linux TAP
/// preparation: the user never bridges adapters by hand.
///
/// # Errors
///
/// Returns the elevated command's failure text (prompt cancelled,
/// timeout, or the membership could not be created/verified).
#[cfg(not(target_os = "linux"))]
pub(crate) fn ensure_tap_bridged(tap_guid: &str) -> Result<(), String> {
    let fix = HostFix {
        code: "tap-windows",
        title: String::from("TAP-Windows network membership"),
        detail: String::new(),
        variant: "pending",
        params: Vec::new(),
        command: tap_bridge_command(tap_guid),
        done: false,
        restart: false,
    };
    apply(HostOs::Windows, &fix)?;
    Ok(())
}

/// The elevated command installing the TAP-Windows driver silently:
/// stage the bundled driver package with `pnputil`, let the
/// launcher's own `--tap-create` helper (SetupAPI) create the
/// adapter instance if none exists yet, then join that adapter to
/// the physical adapter in the Windows network bridge (see
/// [`TAP_BRIDGE_BODY`]) — all behind the one elevated prompt. No
/// installer wizard, no reboot, no manual bridge step: the device
/// starts as soon as it is registered. The driver files are
/// extracted next to the command's fixed paths by
/// [`extract_tap_driver`] before this runs (see `apply` callers).
fn tap_install_command(root: &Path) -> String {
    let dir = root.join("cache").join("tap0901");
    let exe = std::env::current_exe().unwrap_or_default();
    let inner = format!(
        "try {{ $d = {}; pnputil.exe /add-driver \"$d\\oemvista.inf\" /install | Out-Null; if ($LASTEXITCODE -ne 0) {{ exit 1 }}; & {} --tap-create \"$d\\oemvista.inf\"; if ($LASTEXITCODE -ne 0) {{ exit 1 }}; $ta = Get-NetAdapter | Where-Object {{ $_.InterfaceDescription -like '*TAP-Windows*' }} | Select-Object -First 1; if (-not $ta) {{ exit 1 }}; $tap = $ta.InterfaceGuid; {TAP_BRIDGE_BODY} exit 0 }} catch {{ exit 1 }}",
        reims_platform::powershell_single_quoted(&dir.to_string_lossy()),
        reims_platform::powershell_single_quoted(&exe.to_string_lossy())
    );
    elevated_powershell(&inner)
}

/// The bundled TAP-Windows 9.24.2 driver package (OpenVPN
/// tap-windows6, GPLv2 — see NOTICE), embedded so the fix needs no
/// download at apply time.
const TAP_INF: &[u8] = include_bytes!("../../assets/tap0901/oemvista.inf");
pub(super) const TAP_SYS: &[u8] = include_bytes!("../../assets/tap0901/tap0901.sys");
pub(super) const TAP_CAT: &[u8] = include_bytes!("../../assets/tap0901/tap0901.cat");

/// Stages the bundled TAP-Windows driver files under
/// `<root>/cache/tap0901/` for [`tap_install_command`]. Idempotent
/// (atomic replace per file).
///
/// # Errors
///
/// Returns the first staging failure as text.
pub(crate) fn extract_tap_driver(root: &Path) -> Result<(), String> {
    let dir = root.join("cache").join("tap0901");
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    for (name, bytes) in [
        ("oemvista.inf", TAP_INF),
        ("tap0901.sys", TAP_SYS),
        ("tap0901.cat", TAP_CAT),
    ] {
        reims_core::fsutil::write_atomic(&dir.join(name), bytes)
            .map_err(|error| format!("cannot stage {name}: {error}"))?;
    }
    Ok(())
}

pub(super) fn tap_fix(root: &Path, done: bool) -> HostFix {
    HostFix {
        code: "tap-windows",
        title: String::from("TAP-Windows packet driver"),
        detail: if done {
            String::from(
                "A capture driver is already installed. Bridge networking can capture frames.",
            )
        } else {
            String::from(
                "Installs the TAP-Windows driver silently (driver staging, \
                 adapter creation, and joining the physical adapter; \
                 administrator rights asked once); no installer wizard.",
            )
        },
        variant: if done { "done" } else { "pending" },
        params: Vec::new(),
        command: tap_install_command(root),
        done,
        restart: false,
    }
}
