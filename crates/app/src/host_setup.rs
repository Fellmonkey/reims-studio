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

/// Every code a [`HostFix`] can carry, for the help-entry ratchet:
/// `fixes` per OS plus the restart action. A new fix code must add its
/// `ui::help` entry (and its Fluent keys) here deliberately.
#[cfg(test)]
pub(crate) const FIX_CODES: &[&str] = &[
    "whpx",
    "hyperv_hypervisor",
    "udmabuf",
    "kvm",
    "vm.max_map_count",
    "lru_gen min_ttl_ms",
    "usb",
    "restart",
];

const MIN_TTL_TMPFILES: &str = "w /sys/kernel/mm/lru_gen/min_ttl_ms - - - - 0";

/// Host fixes for this OS, in the order the upstream scripts handle them.
pub fn fixes(os: HostOs, memory_mib: u64) -> Vec<HostFix> {
    match os {
        HostOs::Windows => vec![whpx_fix(), hyperv_hypervisor_fix()],
        HostOs::Linux => linux_fixes(memory_mib),
        #[allow(unreachable_patterns, reason = "future host operating systems")]
        _ => Vec::new(),
    }
}

/// The PowerShell probe reading one Windows optional feature's
/// `InstallState` (`1` = enabled). `feature` is an internal constant,
/// never user input.
fn windows_feature_probe_command(feature: &str) -> String {
    format!("(Get-CimInstance Win32_OptionalFeature -Filter \"Name='{feature}'\").InstallState")
}

fn windows_feature_state(feature: &str) -> Option<u32> {
    let mut probe = Command::new("powershell.exe");
    probe.args([
        "-NoProfile",
        "-Command",
        &windows_feature_probe_command(feature),
    ]);
    no_console_window(&mut probe);
    probe
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| crate::output::stdout(&output).parse::<u32>().ok())
}

fn whpx_fix() -> HostFix {
    let done = windows_feature_state("HypervisorPlatform") == Some(1);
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

/// The elevated command answering the `hyperv_hypervisor` preflight
/// blocker. WHPX runs on the Microsoft Hyper-V Hypervisor itself, so
/// enabling `HypervisorPlatform` alone (the `whpx` fix) is not enough
/// when that feature is off; this enables both, in the DISM syntax the
/// finding itself prescribes (`dism /online /enable-feature
/// /featurename:<feature> /all /norestart`). DISM exit `3010` means
/// "enabled, reboot required" with `/norestart` and counts as success.
/// Elevation mirrors [`whpx_fix`]: one UAC prompt, effect at restart.
fn hyperv_hypervisor_command() -> String {
    let inner = "try { & dism.exe /online /enable-feature /featurename:HypervisorPlatform /all /norestart; if ($LASTEXITCODE -ne 0 -and $LASTEXITCODE -ne 3010) { exit 1 }; & dism.exe /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all /norestart; if ($LASTEXITCODE -ne 0 -and $LASTEXITCODE -ne 3010) { exit 1 }; exit 0 } catch { exit 1 }";
    format!(
        "Start-Process powershell.exe -Verb RunAs -Wait -ArgumentList '-NoProfile','-Command','{inner}' | Out-Null"
    )
}

fn hyperv_hypervisor_fix() -> HostFix {
    let done = windows_feature_state("Microsoft-Hyper-V-Hypervisor") == Some(1);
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

fn linux_fixes(memory_mib: u64) -> Vec<HostFix> {
    // Capture the invoking user before any elevation: under `pkexec` the
    // elevated shell runs as root (`$USER` is `root`), so the name added to
    // the `kvm` group has to be resolved from this pre-elevation value (or
    // from `$PKEXEC_UID` inside the elevated shell; see `kvm_group_command`).
    let captured_user = std::env::var("USER").ok();
    linux_fixes_for(memory_mib, &linux_state(), captured_user.as_deref())
}

/// Validates a login name for safe interpolation into the elevated shell.
///
/// Usernames are practically `[a-z0-9_-]`; anything else (spaces, quotes,
/// shell metacharacters, a leading `-` that `usermod` would read as an
/// option) is rejected so the quoted interpolation stays inert. Returns
/// the name unchanged when valid.
fn validated_username(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    if raw.is_empty()
        || raw.starts_with('-')
        || !raw
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return None;
    }
    Some(raw.to_owned())
}

/// Builds the elevated `kvm`-group command for a pre-elevation captured
/// user name. Inside the elevated shell the invoking user is resolved
/// first from `$PKEXEC_UID` (`getent passwd` -> login name); the captured
/// name, single-quoted after validation, is only the fallback for helpers
/// that set no `PKEXEC_UID` (the `sudo` fallback in [`apply`]). Returns
/// `None` when no safely validated name is available.
fn kvm_group_command(captured_user: Option<&str>) -> Option<String> {
    let user = validated_username(captured_user)?;
    // `validated_username` admits no `'`, so single-quoting cannot break out.
    Some(format!(
        "invoking_user=$(getent passwd \"$PKEXEC_UID\" | cut -d: -f1); \
         [ -n \"$invoking_user\" ] || invoking_user='{user}'; \
         usermod -aG kvm \"$invoking_user\""
    ))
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

fn linux_fixes_for(
    memory_mib: u64,
    state: &LinuxState,
    captured_user: Option<&str>,
) -> Vec<HostFix> {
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
        // Never emit `usermod -aG kvm "$USER"`: the elevated shell runs as
        // root under pkexec, so `$USER` there is `root`, not the caller.
        // Without a safely validated captured name there is no honest fix
        // to offer, so the fix is skipped (and logged) instead of adding
        // the wrong account to the group.
        match kvm_group_command(captured_user) {
            Some(command) => out.push(HostFix {
                code: "kvm",
                title: String::from("Add this user to kvm"),
                detail: String::from("Log in again after this change for /dev/kvm access."),
                variant: "",
                params: Vec::new(),
                command,
                done: false,
                restart: false,
            }),
            // No validated name: offer a manual-guidance row instead of an
            // automated fix. The empty command marks it non-actionable —
            // the UI hides the Apply button for empty commands and
            // `apply` refuses them — so the user sees the exact manual
            // step instead of a silent omission.
            None => out.push(HostFix {
                code: "kvm",
                title: String::from("Add this user to kvm"),
                detail: String::from(
                    "No validated invoking user name could be captured, so the launcher \
                     cannot add you automatically. Run manually: \
                     sudo usermod -aG kvm <your-user-name>, then log in again.",
                ),
                variant: "",
                params: Vec::new(),
                command: String::new(),
                done: false,
                restart: false,
            }),
        }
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
    if fix.command.is_empty() {
        return Err(format!(
            "{} has no automated command; follow the manual step shown.",
            fix.title
        ));
    }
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
        // The elevated shell runs as root: `pkexec` sets `USER=root` and
        // exposes the invoking uid as `$PKEXEC_UID`, so a fix command must
        // never rely on `$USER` under elevation (the kvm fix resolves
        // `$PKEXEC_UID` first, with the pre-elevation name as fallback).
        let helper = if reims_platform::find_executable(&["pkexec"]).is_some() {
            "pkexec"
        } else {
            "sudo"
        };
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

#[cfg(test)]
mod tests {
    use crate::host_setup::LinuxState;
    use crate::host_setup::UDEV_FILE;
    use crate::host_setup::UDEV_RULE;
    use crate::host_setup::kvm_group_command;
    use crate::host_setup::linux_fixes_for;
    use crate::host_setup::validated_username;
    use reims_platform::map_count_target;

    /// The `hyperv_hypervisor` blocker is answered by enabling both
    /// Windows features elevated, in the DISM syntax the finding
    /// prescribes: `HypervisorPlatform` first (the `whpx` fix's feature),
    /// then `Microsoft-Hyper-V-Hypervisor` itself.
    #[test]
    fn hyperv_hypervisor_command_enables_both_features_elevated() {
        let command = crate::host_setup::hyperv_hypervisor_command();
        let platform =
            "dism.exe /online /enable-feature /featurename:HypervisorPlatform /all /norestart";
        let hypervisor = "dism.exe /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all /norestart";
        let platform_at = command
            .find(platform)
            .expect("HypervisorPlatform DISM line");
        let hypervisor_at = command
            .find(hypervisor)
            .expect("Microsoft-Hyper-V-Hypervisor DISM line");
        assert!(
            platform_at < hypervisor_at,
            "HypervisorPlatform must be enabled first: {command}"
        );
        assert!(
            command.contains("Start-Process powershell.exe -Verb RunAs -Wait"),
            "one elevated UAC prompt, like the whpx fix: {command}"
        );
        assert!(
            crate::host_setup::FIX_CODES.contains(&"hyperv_hypervisor"),
            "the new fix code must be registered for the help ratchet"
        );
    }

    #[test]
    fn windows_feature_probe_names_the_requested_feature() {
        let probe =
            crate::host_setup::windows_feature_probe_command("Microsoft-Hyper-V-Hypervisor");
        assert!(
            probe.contains("Name='Microsoft-Hyper-V-Hypervisor'"),
            "{probe}"
        );
        assert!(probe.contains("InstallState"), "{probe}");
    }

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
        let fixes = linux_fixes_for(memory_mib, &broken, Some("alice"));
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
        // Elevated, `$USER` is `root` under pkexec: the command resolves
        // the invoking user from `$PKEXEC_UID` and only falls back to the
        // pre-elevation captured (validated, quoted) name.
        assert_eq!(
            fixes[1].command,
            "invoking_user=$(getent passwd \"$PKEXEC_UID\" | cut -d: -f1); \
             [ -n \"$invoking_user\" ] || invoking_user='alice'; \
             usermod -aG kvm \"$invoking_user\""
        );
        assert!(!fixes[1].command.contains("\"$USER\""));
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
        let fixes = linux_fixes_for(memory_mib, &healthy, Some("alice"));
        assert_eq!(fixes.len(), 1);
        assert_eq!(fixes[0].code, "udmabuf");
        assert!(fixes[0].done);
        assert!(!fixes[0].restart);
    }

    #[test]
    fn kvm_fix_is_skipped_without_a_validated_invoking_user() {
        let memory_mib = 8192;
        let (want, _) = map_count_target(memory_mib);
        let broken = LinuxState {
            udmabuf: false,
            kvm: false,
            maps: want,
            min_ttl: 0,
            udev: true,
        };
        for captured in [None, Some(""), Some("alice; rm -rf /"), Some("a b")] {
            let fixes = linux_fixes_for(memory_mib, &broken, captured);
            let manual = fixes
                .iter()
                .find(|fix| fix.code == "kvm")
                .unwrap_or_else(|| panic!("captured {captured:?} must produce a manual kvm fix"));
            assert!(
                manual.command.is_empty() && !manual.done,
                "captured {captured:?} must not produce an automated kvm fix: {manual:?}"
            );
            assert!(
                manual.detail.contains("usermod -aG kvm"),
                "manual kvm fix must show the manual step: {}",
                manual.detail
            );
        }
        let fixes = linux_fixes_for(memory_mib, &broken, Some("alice_1-x"));
        assert!(
            fixes
                .iter()
                .any(|fix| fix.code == "kvm" && !fix.command.is_empty())
        );
    }

    #[test]
    fn invoking_user_validation_rejects_shell_unsafe_names() {
        assert_eq!(
            validated_username(Some("alice")),
            Some(String::from("alice"))
        );
        assert_eq!(
            validated_username(Some("bob_2-x")),
            Some(String::from("bob_2-x"))
        );
        for raw in [
            "",
            "-alice",
            "Alice",
            "a b",
            "a'b",
            "a\"b",
            "a;b",
            "a$(id)",
            "a/b",
            "alice\nroot",
        ] {
            assert_eq!(validated_username(Some(raw)), None, "{raw:?}");
        }
        assert_eq!(validated_username(None), None);
        assert_eq!(kvm_group_command(None), None);
        assert_eq!(kvm_group_command(Some("a;id")), None);
        let command = kvm_group_command(Some("alice")).expect("valid user");
        assert!(command.contains("getent passwd \"$PKEXEC_UID\""));
        assert!(command.contains("invoking_user='alice'"));
        assert!(command.contains("usermod -aG kvm \"$invoking_user\""));
    }
}
