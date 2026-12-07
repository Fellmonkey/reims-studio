//! Host tuning that the upstream install scripts apply, surfaced as explicit
//! actions in the launcher. Elevation is unavoidable here: a GUI application
//! cannot write sysctl, udev rules or Windows optional features as a normal
//! user. Each action shows the exact command it runs.

use std::path::Path;
use std::process::Command;

use reims_core::prelude::HostOs;
use reims_platform::map_count_target;

use crate::host_facts::{MIN_TTL_FILE, UDEV_FILE, UDEV_RULE, udev_rule_present};

// Compatibility path for existing `host_setup::no_console_window` callers;
// the definition lives in the `output` leaf so probe modules do not have
// to depend on this one for a process-spawn detail.
pub(crate) use crate::output::no_console_window;

/// Bundled reims-util expects an MSYS2-style environment: it reads `$HOME`
/// and `$XDG_CACHE_HOME` for its pinned-asset cache. A GUI launch on Windows
/// has neither, so point every bundled tool at the portable folder.
pub(crate) fn set_portable_env(command: &mut Command, root: &Path) {
    command
        .env("HOME", root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_DATA_HOME", root.join("data"));
    no_console_window(command);
}

/// One host-side fix, computed from the current machine state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFix {
    /// Doctor finding this fix belongs to.
    pub code: &'static str,
    /// Short name shown in the UI (English; the UI re-renders it from
    /// `code`/`variant`/`params` when a translation exists).
    pub title: String,
    /// Why the fix matters, and what happens after it.
    pub detail: String,
    /// Detail sub-variant (the WHPX fix reads differently once enabled),
    /// or empty when code alone identifies the text.
    pub variant: &'static str,
    /// Interpolation values for the localized detail rendering.
    pub params: Vec<(String, String)>,
    /// Command run with elevated privileges.
    pub command: String,
    /// Whether the desired state is already present.
    pub done: bool,
    /// Whether a restart is needed after the command succeeds.
    pub restart: bool,
}

const MIN_TTL_TMPFILES: &str = "w /sys/kernel/mm/lru_gen/min_ttl_ms - - - - 0";

/// Host fixes for this OS, in the order the upstream scripts handle them.
pub fn fixes(os: HostOs, memory_mib: u64) -> Vec<HostFix> {
    match os {
        HostOs::Windows => vec![whpx_fix()],
        HostOs::Linux => linux_fixes(memory_mib),
        #[allow(unreachable_patterns, reason = "future host operating systems")]
        _ => Vec::new(),
    }
}

fn whpx_fix() -> HostFix {
    let mut probe = Command::new("powershell.exe");
    probe.args([
        "-NoProfile",
        "-Command",
        "(Get-CimInstance Win32_OptionalFeature -Filter \"Name='HypervisorPlatform'\").InstallState",
    ]);
    no_console_window(&mut probe);
    let state = probe
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| crate::output::stdout(&output).parse::<u32>().ok());
    let done = state == Some(1);
    // Only this step is elevated; Windows asks for administrator rights and
    // the feature takes effect at the next restart.
    let inner = "try { Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -All -NoRestart -ErrorAction Stop | Out-Null; exit 0 } catch { exit 1 }";
    let command = format!(
        "Start-Process powershell.exe -Verb RunAs -Wait -ArgumentList '-NoProfile','-Command','{inner}' | Out-Null"
    );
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

fn linux_fixes(memory_mib: u64) -> Vec<HostFix> {
    linux_fixes_for(memory_mib, &linux_state())
}

/// Host state the Linux fixes react to, probed once per call.
struct LinuxState {
    udmabuf: bool,
    kvm: bool,
    maps: u64,
    min_ttl: u64,
    udev: bool,
}

fn linux_state() -> LinuxState {
    LinuxState {
        udmabuf: Path::new("/dev/udmabuf").exists(),
        kvm: std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .is_ok(),
        maps: crate::output::read_trim_parse::<u64>("/proc/sys/vm/max_map_count").unwrap_or(0),
        min_ttl: crate::output::read_trim_parse::<u64>(MIN_TTL_FILE).unwrap_or(0),
        udev: udev_rule_present(),
    }
}

fn linux_fixes_for(memory_mib: u64, state: &LinuxState) -> Vec<HostFix> {
    let mut out = Vec::new();

    out.push(HostFix {
        code: "udmabuf",
        title: String::from("Load udmabuf"),
        detail: String::from(
            "The guest's memory reaches the GPU through /dev/udmabuf; without it the guest can crash at 4K.",
        ),
        variant: "",
        params: Vec::new(),
        command: String::from(
            "modprobe udmabuf && printf 'udmabuf\\n' > /etc/modules-load.d/reims-studio.conf",
        ),
        done: state.udmabuf,
        restart: false,
    });

    if !state.kvm {
        out.push(HostFix {
            code: "kvm",
            title: String::from("Add this user to kvm"),
            detail: String::from("Log in again after this change for /dev/kvm access."),
            variant: "",
            params: Vec::new(),
            command: String::from("usermod -aG kvm \"$USER\""),
            done: false,
            restart: false,
        });
    }

    let (want, raise) = map_count_target(memory_mib);
    let maps = state.maps;
    if maps < want {
        out.push(HostFix {
            code: "vm.max_map_count",
            title: String::from("Raise vm.max_map_count"),
            detail: format!(
                "Current {maps}, want at least {want}: on an NVIDIA GPU the guest's views are otherwise copied."
            ),
            variant: "",
            params: vec![
                (String::from("current"), maps.to_string()),
                (String::from("want"), want.to_string()),
            ],
            command: format!(
                "sysctl -w vm.max_map_count={raise} && printf 'vm.max_map_count={raise}\\n' > /etc/sysctl.d/99-reims-studio.conf"
            ),
            done: false,
            restart: false,
        });
    }

    let min_ttl = state.min_ttl;
    if min_ttl > 0 {
        out.push(HostFix {
            code: "lru_gen min_ttl_ms",
            title: String::from("Disable MGLRU thrashing guard"),
            detail: format!(
                "min_ttl_ms is {min_ttl}: the kernel can kill QEMU with RAM still free. 0 turns the guard off."
            ),
            variant: "",
            params: vec![(String::from("value"), min_ttl.to_string())],
            command: format!(
                "printf 0 > {MIN_TTL_FILE} && printf '{MIN_TTL_TMPFILES}\\n' > /etc/tmpfiles.d/reims-studio-min-ttl.conf"
            ),
            done: false,
            restart: false,
        });
    }

    if !state.udev {
        out.push(HostFix {
            code: "usb",
            title: String::from("USB passthrough rule"),
            detail: String::from(
                "Lets QEMU open the host's USB devices without root; relog or replug applies it.",
            ),
            variant: "",
            params: Vec::new(),
            command: format!(
                "printf '# reims-studio: USB devices for VMs\\n%s\\n' '{UDEV_RULE}' > {UDEV_FILE} && udevadm control --reload && udevadm trigger --subsystem-match=usb"
            ),
            done: false,
            restart: false,
        });
    }
    out
}

/// Restarts the host after a fix that needs it. Windows asks for elevation
/// again: a restart must never happen silently.
///
/// # Errors
///
/// Returns the elevated command's failure text when the privilege prompt is
/// dismissed or the restart cannot be scheduled.
pub fn restart_host(os: HostOs) -> Result<(), String> {
    let command = if os == HostOs::Windows {
        String::from(
            "Start-Process shutdown.exe -Verb RunAs -ArgumentList '/r','/t','10','/c','Reims Studio: applying host settings' | Out-Null",
        )
    } else {
        String::from("reboot")
    };
    let fix = HostFix {
        code: "restart",
        title: String::from("Restart PC"),
        detail: String::from("Restart so the new host settings take effect."),
        variant: "",
        params: Vec::new(),
        command,
        done: false,
        restart: false,
    };
    apply(os, &fix).map(|_| ())
}

/// Runs one fix, asking the desktop's privilege helper for elevation.
///
/// # Errors
///
/// Returns the failure text when the helper cannot start, the user cancels the
/// prompt, or the command exits unsuccessfully.
pub fn apply(os: HostOs, fix: &HostFix) -> Result<String, String> {
    if fix.done {
        return Ok(String::from("Already applied."));
    }
    let mut command = if os == HostOs::Windows {
        let mut command = Command::new("powershell.exe");
        command.args(["-NoProfile", "-Command", &fix.command]);
        command
    } else {
        // pkexec shows a graphical prompt; `sudo` without one cannot work
        // from a GUI process. Fall back only for environments with askpass.
        let helper = if which("pkexec") { "pkexec" } else { "sudo" };
        let mut command = Command::new(helper);
        command.args(["sh", "-c", &fix.command]);
        command
    };
    no_console_window(&mut command);
    let output = command
        .output()
        .map_err(|error| format!("cannot start {}: {error}", fix.title))?;
    if output.status.success() {
        Ok(crate::output::stdout(&output))
    } else {
        Err(format!(
            "{} failed: {}",
            fix.title,
            crate::output::detail(&output)
        ))
    }
}

fn which(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
}

#[cfg(test)]
mod tests {
    use crate::host_setup::LinuxState;
    use crate::host_setup::UDEV_FILE;
    use crate::host_setup::UDEV_RULE;
    use crate::host_setup::linux_fixes_for;
    use reims_platform::map_count_target;

    #[test]
    fn map_count_uses_the_upstream_rule() {
        let (want, raise) = map_count_target(8192);
        assert_eq!(want, 8192 * 256 + 24_576);
        assert!(raise >= want);
        assert!(raise.is_power_of_two());
    }

    #[test]
    fn linux_fixes_emit_expected_commands() {
        let memory_mib = 8192;
        let (want, raise) = map_count_target(memory_mib);
        let broken = LinuxState {
            udmabuf: false,
            kvm: false,
            maps: want - 1,
            min_ttl: 1_000,
            udev: false,
        };
        let fixes = linux_fixes_for(memory_mib, &broken);
        let codes: Vec<&str> = fixes.iter().map(|fix| fix.code).collect();
        assert_eq!(
            codes,
            [
                "udmabuf",
                "kvm",
                "vm.max_map_count",
                "lru_gen min_ttl_ms",
                "usb"
            ]
        );
        assert!(fixes.iter().all(|fix| !fix.restart));
        assert!(fixes.iter().all(|fix| !fix.done));
        assert_eq!(
            fixes[0].command,
            "modprobe udmabuf && printf 'udmabuf\\n' > /etc/modules-load.d/reims-studio.conf"
        );
        assert_eq!(fixes[1].command, "usermod -aG kvm \"$USER\"");
        assert_eq!(
            fixes[2].command,
            format!(
                "sysctl -w vm.max_map_count={raise} && printf 'vm.max_map_count={raise}\\n' > /etc/sysctl.d/99-reims-studio.conf"
            )
        );
        assert_eq!(
            fixes[3].command,
            "printf 0 > /sys/kernel/mm/lru_gen/min_ttl_ms && printf 'w /sys/kernel/mm/lru_gen/min_ttl_ms - - - - 0\\n' > /etc/tmpfiles.d/reims-studio-min-ttl.conf"
        );
        assert_eq!(
            fixes[4].command,
            format!(
                "printf '# reims-studio: USB devices for VMs\\n%s\\n' '{UDEV_RULE}' > {UDEV_FILE} && udevadm control --reload && udevadm trigger --subsystem-match=usb"
            )
        );

        let healthy = LinuxState {
            udmabuf: true,
            kvm: true,
            maps: want,
            min_ttl: 0,
            udev: true,
        };
        let fixes = linux_fixes_for(memory_mib, &healthy);
        assert_eq!(fixes.len(), 1);
        assert_eq!(fixes[0].code, "udmabuf");
        assert!(fixes[0].done);
        assert!(!fixes[0].restart);
    }
}
