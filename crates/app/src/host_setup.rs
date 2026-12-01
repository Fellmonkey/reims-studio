//! Host tuning that the upstream install scripts apply, surfaced as explicit
//! actions in the launcher. Elevation is unavoidable here: a GUI application
//! cannot write sysctl, udev rules or Windows optional features as a normal
//! user. Each action shows the exact command it runs.

use std::path::Path;
use std::process::Command;

use reims_core::prelude::HostOs;
use reims_platform::map_count_target;

use crate::host_facts;

/// One host-side fix, computed from the current machine state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFix {
    /// Doctor finding this fix belongs to.
    pub code: &'static str,
    /// Short name shown in the UI.
    pub title: String,
    /// Why the fix matters, and what happens after it.
    pub detail: String,
    /// Command run with elevated privileges.
    pub command: String,
    /// Whether the desired state is already present.
    pub done: bool,
    /// Whether a restart is needed after the command succeeds.
    pub restart: bool,
}

/// Hides the console for child processes started from a GUI application.
pub(crate) fn no_console_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(not(windows))]
    // The parameter only matters for the Windows console flag above.
    let _ = command;
}

const UDEV_RULE: &str = "SUBSYSTEM==\"usb\", ENV{DEVTYPE}==\"usb_device\", ATTR{bDeviceClass}!=\"09\", GROUP=\"kvm\", MODE=\"0664\", TAG+=\"uaccess\"";
const UDEV_FILE: &str = "/etc/udev/rules.d/70-reims-ctl-usb.rules";
pub const MIN_TTL_FILE: &str = "/sys/kernel/mm/lru_gen/min_ttl_ms";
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
        maps: host_facts::read_trim_parse::<u64>("/proc/sys/vm/max_map_count").unwrap_or(0),
        min_ttl: host_facts::read_trim_parse::<u64>(MIN_TTL_FILE).unwrap_or(0),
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
            command: format!(
                "printf '# reims-studio: USB devices for VMs\\n%s\\n' '{UDEV_RULE}' > {UDEV_FILE} && udevadm control --reload && udevadm trigger --subsystem-match=usb"
            ),
            done: false,
            restart: false,
        });
    }
    out
}

/// Whether upstream's USB passthrough rule is installed.
pub fn udev_rule_present() -> bool {
    std::fs::read_to_string(UDEV_FILE)
        .is_ok_and(|text| text.lines().any(|line| line.trim() == UDEV_RULE))
}

/// The name of the node's owning group, for the Doctor's /dev/udmabuf hint.
pub fn group_name(meta: &std::fs::Metadata) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let gid = meta.gid().to_string();
        std::fs::read_to_string("/etc/group")
            .ok()
            .and_then(|text| {
                text.lines().find_map(|line| {
                    let mut fields = line.split(':');
                    let name = fields.next()?;
                    fields.next()?;
                    (fields.next()? == gid).then(|| name.to_owned())
                })
            })
            .or(Some(gid))
    }
    #[cfg(not(unix))]
    {
        // No gid is exposed on this host, and callers treat `None` as unknown.
        let _ = meta;
        None
    }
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
    use super::*;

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
