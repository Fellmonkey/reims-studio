//! Windows host fixes: Windows Hypervisor Platform, the Hyper-V hypervisor
//! feature and the TAP-Windows driver/bridge commands.

use std::path::Path;
use std::time::Duration;

#[cfg(not(target_os = "linux"))]
use reims_platform::host_mutations::HostMutations;
use reims_platform::host_mutations::MutationSpec;

use super::HostFix;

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
    let spec = MutationSpec::Whpx;
    let command = spec.command_preview();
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
        mutation: Some(spec),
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
    MutationSpec::HypervHypervisor.command_preview()
}

pub(super) fn hyperv_hypervisor_fix(done: bool) -> HostFix {
    let spec = MutationSpec::HypervHypervisor;
    let command = hyperv_hypervisor_command();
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
        command,
        mutation: Some(spec),
        done,
        restart: true,
    }
}

/// Whether a packet-capture backend is already usable on Windows:
/// Npcap present or a TAP-Windows adapter registered (the same
/// probe packetbridge's `available()` runs), so the fix's done
/// state and the bridge plan can never disagree.
pub(super) fn tap_done() -> bool {
    reims_packetbridge::available().is_ok()
}

/// The elevated command joining `tap_guid` to the physical adapter
/// in the Windows network bridge, pinned by tests against the
/// platform mutation preview.
#[cfg(test)]
pub(super) fn tap_bridge_command(tap_guid: &str) -> String {
    MutationSpec::TapBridge {
        tap_guid: tap_guid.to_owned(),
    }
    .command_preview()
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
pub(crate) fn ensure_tap_bridged(root: &Path, tap_guid: &str) -> Result<(), String> {
    let spec = MutationSpec::TapBridge {
        tap_guid: tap_guid.to_owned(),
    };
    HostMutations::new(root)
        .apply(&spec)
        .map(|_| ())
        .map_err(|error| format!("TAP-Windows network membership failed: {error}"))
}

/// The bundled TAP-Windows 9.24.2 driver package (OpenVPN
/// tap-windows6, GPLv2 — see NOTICE), embedded so the fix needs no
/// download at apply time.
const TAP_INF: &[u8] = include_bytes!("../../assets/tap0901/oemvista.inf");
pub(super) const TAP_SYS: &[u8] = include_bytes!("../../assets/tap0901/tap0901.sys");
pub(super) const TAP_CAT: &[u8] = include_bytes!("../../assets/tap0901/tap0901.cat");

/// Stages the bundled TAP-Windows driver files under
/// `<root>/cache/tap0901/` for the TAP-Windows mutation. Idempotent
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
    let spec = MutationSpec::TapWindows {
        driver_dir: root.join("cache").join("tap0901"),
        launcher_exe: std::env::current_exe().unwrap_or_default(),
    };
    let command = spec.command_preview();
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
        command,
        mutation: Some(spec),
        done,
        restart: false,
    }
}
