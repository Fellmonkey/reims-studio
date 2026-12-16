//! Host tuning that the upstream install scripts apply, surfaced as explicit
//! actions in the launcher. Elevation is unavoidable here: a GUI application
//! cannot write sysctl, udev rules or Windows optional features as a normal
//! user. Each action shows the exact command it runs.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use reims_core::prelude::HostOs;
use reims_platform::map_count_target;

use crate::host_facts::{
    KVM_IGNORE_MSRS_FILE, MIN_TTL_FILE, UDEV_FILE, UDEV_RULE, udev_rule_present,
};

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
    "tap-windows",
    "udmabuf",
    "kvm",
    "vm.max_map_count",
    "lru_gen min_ttl_ms",
    "kvm_ignore_msrs",
    "usb",
    "raw-disks",
    "bridge-prepare",
    "restart",
];

/// The raw-disk udev rule file (the USB rule's sibling; see
/// `host_facts::UDEV_FILE`): disk devices join the `disk` group with
/// read/write for the group, so the account added to that group by
/// the `raw-disks` fix can open them without root.
pub(crate) const DISK_UDEV_FILE: &str = "/etc/udev/rules.d/71-reims-ctl-disk.rules";

/// The raw-disk udev rule itself (mirrors the USB rule's shape):
/// block devices of the disk families, group `disk`, mode `0660`,
/// plus the session `uaccess` tag.
pub(crate) const DISK_UDEV_RULE: &str = "SUBSYSTEM==\"block\", KERNEL==\"sd*|hd*|nvme*|mmcblk*\", \
     GROUP=\"disk\", MODE=\"0660\", TAG+=\"uaccess\"";

/// Whether the raw-disk udev rule is installed (same line-equality
/// check the USB rule uses).
fn disk_udev_rule_present() -> bool {
    std::fs::read_to_string(DISK_UDEV_FILE)
        .is_ok_and(|text| text.lines().any(|line| line.trim() == DISK_UDEV_RULE))
}

const MIN_TTL_TMPFILES: &str = "w /sys/kernel/mm/lru_gen/min_ttl_ms - - - - 0";

/// The modprobe.d line persisting `kvm.ignore_msrs=Y` across reboots
/// (the min_ttl fix's tmpfiles.d persistence, in its modprobe.d form).
const KVM_IGNORE_MSRS_MODPROBE: &str = "options kvm ignore_msrs=Y";

/// Host fixes for this OS, in the order the upstream scripts handle them.
/// `root` is the portable root (the TAP-Windows fix stages its
/// bundled driver files under it at apply time).
pub fn fixes(os: HostOs, memory_mib: u64, root: &Path) -> Vec<HostFix> {
    match os {
        HostOs::Windows => {
            let (hypervisor_platform, hyperv_hypervisor) = windows_feature_states();
            vec![
                whpx_fix(hypervisor_platform == Some(1)),
                hyperv_hypervisor_fix(hyperv_hypervisor == Some(1)),
                tap_fix(root, tap_done()),
            ]
        }
        HostOs::Linux => linux_fixes(memory_mib),
        #[allow(unreachable_patterns, reason = "future host operating systems")]
        _ => Vec::new(),
    }
}

/// The PowerShell probe reading both Windows optional features'
/// `InstallState` (`1` = enabled) in one process: one cold
/// PowerShell start serves the whole fixes list instead of one
/// start per feature. Feature names are internal constants, never
/// user input.
fn windows_feature_probe_command() -> String {
    String::from(
        "(Get-CimInstance Win32_OptionalFeature -Filter \"Name='HypervisorPlatform' OR Name='Microsoft-Hyper-V-Hypervisor'\") | ForEach-Object { \"$($_.Name)=$($_.InstallState)\" }",
    )
}

/// `(HypervisorPlatform, Microsoft-Hyper-V-Hypervisor)` install
/// states from one bounded PowerShell probe.
fn windows_feature_states() -> (Option<u32>, Option<u32>) {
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

fn whpx_fix(done: bool) -> HostFix {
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

fn hyperv_hypervisor_fix(done: bool) -> HostFix {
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

/// Whether a packet-capture backend is already usable on Windows:
/// Npcap present or a TAP-Windows adapter registered (the same
/// probe packetbridge's `available()` runs), so the fix's done
/// state and the bridge plan can never disagree.
fn tap_done() -> bool {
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
fn tap_bridge_command(tap_guid: &str) -> String {
    let inner = format!("try {{ $tap = \"{tap_guid}\"; {TAP_BRIDGE_BODY} }} catch {{ exit 1 }}");
    format!(
        "Start-Process powershell.exe -Verb RunAs -Wait -ArgumentList '-NoProfile','-Command','{inner}' | Out-Null"
    )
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
        "try {{ $d = \"{}\"; pnputil.exe /add-driver \"$d\\oemvista.inf\" /install | Out-Null; if ($LASTEXITCODE -ne 0) {{ exit 1 }}; & \"{}\" --tap-create \"$d\\oemvista.inf\"; if ($LASTEXITCODE -ne 0) {{ exit 1 }}; $ta = Get-NetAdapter | Where-Object {{ $_.InterfaceDescription -like '*TAP-Windows*' }} | Select-Object -First 1; if (-not $ta) {{ exit 1 }}; $tap = $ta.InterfaceGuid; {TAP_BRIDGE_BODY} exit 0 }} catch {{ exit 1 }}",
        dir.display(),
        exe.display()
    );
    format!(
        "Start-Process powershell.exe -Verb RunAs -Wait -ArgumentList '-NoProfile','-Command','{inner}' | Out-Null"
    )
}

/// The bundled TAP-Windows 9.24.2 driver package (OpenVPN
/// tap-windows6, GPLv2 — see NOTICE), embedded so the fix needs no
/// download at apply time.
const TAP_INF: &[u8] = include_bytes!("../assets/tap0901/oemvista.inf");
const TAP_SYS: &[u8] = include_bytes!("../assets/tap0901/tap0901.sys");
const TAP_CAT: &[u8] = include_bytes!("../assets/tap0901/tap0901.cat");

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

fn tap_fix(root: &Path, done: bool) -> HostFix {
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
pub(crate) fn validated_username(raw: Option<&str>) -> Option<String> {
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

/// Builds the elevated raw-disk access command for a pre-elevation
/// captured user name: resolve the invoking user exactly like
/// [`kvm_group_command`], add it to the `disk` group, install
/// [`DISK_UDEV_RULE`] (which gives that group read/write on disk
/// devices), reload udev and re-trigger block devices so the rule
/// applies without a replug. `None` when no safely validated name
/// is available (the caller then offers the manual step instead).
fn disk_group_command(captured_user: Option<&str>) -> Option<String> {
    let user = validated_username(captured_user)?;
    // `validated_username` admits no `'`, so single-quoting is inert;
    // the rule constant carries no `'` either.
    Some(format!(
        "invoking_user=$(getent passwd \"$PKEXEC_UID\" | cut -d: -f1); \
         [ -n \"$invoking_user\" ] || invoking_user='{user}'; \
         usermod -aG disk \"$invoking_user\" && \
         printf '# reims-studio: raw disks for VMs\\n%s\\n' '{DISK_UDEV_RULE}' \
         > {DISK_UDEV_FILE} && udevadm control --reload && \
         udevadm trigger --subsystem-match=block"
    ))
}

/// Host state the Linux fixes react to, probed once per call.
struct LinuxState {
    udmabuf: bool,
    kvm: bool,
    maps: u64,
    min_ttl: u64,
    /// The `kvm.ignore_msrs` module parameter; `None` unreadable.
    kvm_ignore_msrs: Option<bool>,
    udev: bool,
    disk_udev: bool,
    /// Whether the shared `reimsbr0` bridge already exists (the
    /// `bridge-prepare` fix creates it empty; a bridge VM's start
    /// attaches its chosen uplink and TAP to it).
    reims_bridge: bool,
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
        kvm_ignore_msrs: crate::host_facts::kvm_ignore_msrs(),
        udev: udev_rule_present(),
        disk_udev: disk_udev_rule_present(),
        reims_bridge: Path::new("/sys/class/net/reimsbr0").exists(),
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

    // The twin of the min_ttl fix above, for the `kvm.ignore_msrs`
    // Doctor finding (same code, so the finding's Apply button finds
    // this fix directly — no alias needed): write `Y` to the sysfs
    // module parameter now and persist `options kvm ignore_msrs=Y`
    // in modprobe.d for the next boot. Offered only on a proven
    // `Some(false)` — on `None` (module not loaded or sysfs hidden)
    // the write could not land, so an unverifiable host gets no fix
    // to fail halfway.
    if state.kvm_ignore_msrs == Some(false) {
        out.push(HostFix {
            code: "kvm_ignore_msrs",
            title: String::from("Enable kvm.ignore_msrs"),
            detail: String::from(
                "kvm.ignore_msrs is off: USB passthrough can fail when the kernel \
                 meets an MSR it does not handle. The fix writes Y to the module \
                 parameter and persists options kvm ignore_msrs=Y in modprobe.d.",
            ),
            variant: "",
            params: Vec::new(),
            command: format!(
                "printf Y > {KVM_IGNORE_MSRS_FILE} && printf '{KVM_IGNORE_MSRS_MODPROBE}\\n' > /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf"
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

    if !state.disk_udev {
        // The `raw-disks` Doctor finding's one-click cure (fix and
        // finding share the code, so the finding's Apply button finds
        // it): without the disk-group rule QEMU cannot open raw disk
        // devices as this account and the candidate listing stays
        // empty. Without a validated invoking user the command stays
        // empty and the detail spells out the manual step, mirroring
        // the kvm fix above.
        match disk_group_command(captured_user) {
            Some(command) => out.push(HostFix {
                code: "raw-disks",
                title: String::from("Raw disk access rule"),
                detail: String::from(
                    "Lets QEMU open raw disks without root: adds your account to the \
                     disk group and installs a udev rule for disk devices. Log in \
                     again after this change.",
                ),
                variant: "",
                params: Vec::new(),
                command,
                done: false,
                restart: false,
            }),
            None => out.push(HostFix {
                code: "raw-disks",
                title: String::from("Raw disk access rule"),
                detail: format!(
                    "No validated invoking user name could be captured, so the launcher \
                     cannot grant access automatically. Run manually: \
                     sudo usermod -aG disk <your-user-name>, write '{DISK_UDEV_RULE}' \
                     to {DISK_UDEV_FILE}, run sudo udevadm control --reload && \
                     sudo udevadm trigger --subsystem-match=block, then log in again."
                ),
                variant: "",
                params: Vec::new(),
                command: String::new(),
                done: false,
                restart: false,
            }),
        }
    }

    if !state.reims_bridge {
        // The `bridge-linux` Doctor finding's one-click cure (the
        // finding's Apply button resolves here through the alias in
        // `diagnose::doctor_fix`): create the shared empty bridge
        // `reimsbr0` and bring it up. Attaching the chosen uplink to
        // it is deliberately NOT part of the fix — that is a per-VM
        // choice the bridge start makes once (see the Linux lifecycle
        // in `vm.rs`), so one host-wide fix stays valid for every VM.
        // The `add` tolerates an existing device (a race with another
        // launcher instance); the `set up` is the success signal.
        out.push(HostFix {
            code: "bridge-prepare",
            title: String::from("Create bridge reimsbr0"),
            detail: String::from(
                "Creates the empty kernel bridge reimsbr0 that Linux bridge-mode \
                 VMs attach their TAP device to. Starting a bridge VM attaches \
                 its chosen uplink to this bridge once. Needs iproute2 (the ip \
                 command).",
            ),
            variant: "",
            params: Vec::new(),
            command: String::from(
                "ip link add name reimsbr0 type bridge 2>/dev/null || true; \
                 ip link set reimsbr0 up",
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
    let output = if os == HostOs::Windows {
        // Bounded like every other spawn: the budget is generous
        // (300 s) because the elevated child waits on the user's UAC
        // answer and feature installs (DISM) run inside it — an expiry
        // here means the prompt sat unanswered, not a wedged tool.
        // `run_bounded_output` carries the no-console-window flag.
        reims_platform::run_bounded_output(
            "powershell.exe",
            &["-NoProfile", "-Command", &fix.command],
            Duration::from_secs(300),
        )
        .ok_or_else(|| {
            format!(
                "cannot start {}: the elevated prompt timed out after 300 seconds",
                fix.title
            )
        })?
    } else {
        // pkexec shows a graphical prompt; `sudo` without one cannot work
        // from a GUI process. Fall back only for environments with askpass.
        // The elevated shell runs as root: `pkexec` sets `USER=root` and
        // exposes the invoking uid as `$PKEXEC_UID`, so a fix command must
        // never rely on `$USER` under elevation (the kvm fix resolves
        // `$PKEXEC_UID` first, with the pre-elevation name as fallback).
        let helper = reims_platform::elevation_helper();
        // Bounded like the Windows branch: the budget is generous
        // (300 s) because the elevated child waits on the user's
        // pkexec answer; an unbounded `Command::output` here could
        // hang the fix worker forever on a wedged helper.
        reims_platform::run_bounded_output(
            helper,
            &["sh", "-c", &fix.command],
            Duration::from_secs(300),
        )
        .ok_or_else(|| {
            format!(
                "cannot start {}: the elevated prompt timed out after 300 seconds",
                fix.title
            )
        })?
    };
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
    use crate::host_setup::DISK_UDEV_FILE;
    use crate::host_setup::DISK_UDEV_RULE;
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
    fn tap_fix_installs_the_driver_silently() {
        let root = std::path::Path::new("C:/portable");
        let fix = crate::host_setup::tap_fix(root, false);
        assert_eq!(fix.code, "tap-windows");
        assert!(!fix.done);
        assert!(
            fix.command.contains("pnputil.exe /add-driver"),
            "silent driver staging, no wizard: {}",
            fix.command
        );
        assert!(
            fix.command.contains("oemvista.inf"),
            "bundled driver package: {}",
            fix.command
        );
        assert!(
            fix.command.contains("--tap-create"),
            "adapter creation via the launcher helper: {}",
            fix.command
        );
        assert!(
            fix.command.contains("netsh bridge create"),
            "the same elevated run joins the adapter to the physical one: {}",
            fix.command
        );
        assert!(
            fix.command
                .contains("Start-Process powershell.exe -Verb RunAs -Wait"),
            "one elevated UAC prompt, like the whpx fix: {}",
            fix.command
        );
        assert!(
            crate::host_setup::FIX_CODES.contains(&"tap-windows"),
            "the new fix code must be registered for the help ratchet"
        );
        // Extraction stages exactly the three catalog-bound files.
        let directory = tempfile::tempdir().expect("temp dir");
        crate::host_setup::extract_tap_driver(directory.path()).expect("extract");
        let dir = directory.path().join("cache/tap0901");
        assert!(dir.join("oemvista.inf").is_file());
        assert_eq!(
            std::fs::read(dir.join("tap0901.sys")).expect("sys"),
            crate::host_setup::TAP_SYS
        );
        assert_eq!(
            std::fs::read(dir.join("tap0901.cat")).expect("cat"),
            crate::host_setup::TAP_CAT
        );
    }

    #[test]
    fn tap_bridge_command_joins_via_netsh_idempotently() {
        let command =
            crate::host_setup::tap_bridge_command("{12345678-9ABC-DEF0-1122-334455667788}");
        assert!(
            command.contains("netsh bridge create"),
            "silent membership creation: {command}"
        );
        assert!(
            command.contains("netsh bridge add"),
            "fallback into an existing bridge: {command}"
        );
        assert!(
            command.contains("netsh bridge show adapter"),
            "idempotence + verification probe: {command}"
        );
        assert!(
            command.contains("12345678-9ABC-DEF0-1122-334455667788"),
            "the TAP GUID is interpolated: {command}"
        );
        assert!(
            command.contains("Start-Process powershell.exe -Verb RunAs -Wait"),
            "one elevated UAC prompt, like the other fixes: {command}"
        );
    }

    #[test]
    fn windows_feature_probe_names_the_requested_feature() {
        let probe = crate::host_setup::windows_feature_probe_command();
        assert!(
            probe.contains("Name='Microsoft-Hyper-V-Hypervisor'"),
            "{probe}"
        );
        assert!(probe.contains("Name='HypervisorPlatform'"), "{probe}");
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
            kvm_ignore_msrs: Some(false),
            udev: false,
            disk_udev: false,
            reims_bridge: false,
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
                "kvm_ignore_msrs",
                "usb",
                "raw-disks",
                "bridge-prepare"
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
        // The kvm.ignore_msrs fix mirrors min_ttl exactly: the sysfs
        // switch now, the persistence file for the next boot.
        assert_eq!(
            fixes[4].command,
            "printf Y > /sys/module/kvm/parameters/ignore_msrs && printf 'options kvm ignore_msrs=Y\\n' > /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf"
        );
        assert!(
            crate::host_setup::FIX_CODES.contains(&"kvm_ignore_msrs"),
            "the new fix code must be registered for the help ratchet"
        );
        assert_eq!(
            fixes[5].command,
            format!(
                "printf '# reims-studio: USB devices for VMs\\n%s\\n' '{UDEV_RULE}' > {UDEV_FILE} && udevadm control --reload && udevadm trigger --subsystem-match=usb"
            )
        );
        // The raw-disk rule mirrors the USB one: the invoking user
        // (resolved under elevation, never `$USER`) joins the disk
        // group, the rule lands in its own file, udev reloads and the
        // block subsystem re-triggers.
        assert_eq!(
            fixes[6].command,
            format!(
                "invoking_user=$(getent passwd \"$PKEXEC_UID\" | cut -d: -f1); \
                 [ -n \"$invoking_user\" ] || invoking_user='alice'; \
                 usermod -aG disk \"$invoking_user\" && \
                 printf '# reims-studio: raw disks for VMs\\n%s\\n' '{DISK_UDEV_RULE}' \
                 > {DISK_UDEV_FILE} && udevadm control --reload && \
                 udevadm trigger --subsystem-match=block"
            )
        );
        assert!(
            crate::host_setup::FIX_CODES.contains(&"raw-disks"),
            "the new fix code must be registered for the help ratchet"
        );
        assert_eq!(
            fixes[7].command,
            "ip link add name reimsbr0 type bridge 2>/dev/null || true; \
             ip link set reimsbr0 up"
        );
        assert!(
            crate::host_setup::FIX_CODES.contains(&"bridge-prepare"),
            "the new fix code must be registered for the help ratchet"
        );

        let healthy = LinuxState {
            udmabuf: true,
            kvm: true,
            maps: want,
            min_ttl: 0,
            kvm_ignore_msrs: Some(true),
            udev: true,
            disk_udev: true,
            reims_bridge: true,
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
            kvm_ignore_msrs: Some(true),
            udev: true,
            disk_udev: true,
            reims_bridge: true,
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
    fn raw_disk_fix_renders_the_disk_group_udev_rule() {
        use crate::host_setup::disk_group_command;
        // The rule gives the disk group read/write on the disk device
        // families (whole disks and their partitions alike).
        assert!(
            DISK_UDEV_RULE.contains("SUBSYSTEM==\"block\""),
            "{DISK_UDEV_RULE}"
        );
        assert!(DISK_UDEV_RULE.contains("KERNEL==\"sd*"), "{DISK_UDEV_RULE}");
        assert!(
            DISK_UDEV_RULE.contains("GROUP=\"disk\""),
            "{DISK_UDEV_RULE}"
        );
        assert!(DISK_UDEV_RULE.contains("MODE=\"0660\""), "{DISK_UDEV_RULE}");
        assert_eq!(DISK_UDEV_FILE, "/etc/udev/rules.d/71-reims-ctl-disk.rules");

        let command = disk_group_command(Some("alice")).expect("valid user");
        assert!(
            command.contains("usermod -aG disk \"$invoking_user\""),
            "{command}"
        );
        assert!(command.contains("invoking_user='alice'"), "{command}");
        assert!(command.contains(DISK_UDEV_RULE), "{command}");
        assert!(command.contains(DISK_UDEV_FILE), "{command}");
        assert!(command.contains("udevadm control --reload"), "{command}");
        assert!(
            command.contains("udevadm trigger --subsystem-match=block"),
            "{command}"
        );
        assert!(!command.contains("\"$USER\""), "{command}");
        // No safely validated name: no automated command at all.
        assert_eq!(disk_group_command(None), None);
        assert_eq!(disk_group_command(Some("a;id")), None);

        // Through `linux_fixes_for` without a captured name the fix
        // degrades to the manual-guidance row (empty command).
        let (want, _) = map_count_target(8192);
        let broken = LinuxState {
            udmabuf: true,
            kvm: true,
            maps: want,
            min_ttl: 0,
            kvm_ignore_msrs: Some(true),
            udev: true,
            disk_udev: false,
            reims_bridge: true,
        };
        let fixes = linux_fixes_for(8192, &broken, None);
        let manual = fixes
            .iter()
            .find(|fix| fix.code == "raw-disks")
            .expect("raw-disks fix present");
        assert!(manual.command.is_empty() && !manual.done, "{manual:?}");
        assert!(
            manual.detail.contains("usermod -aG disk"),
            "manual fix must show the manual step: {}",
            manual.detail
        );
        // With the rule installed the fix is not offered at all.
        let installed = LinuxState {
            disk_udev: true,
            ..broken
        };
        assert!(
            linux_fixes_for(8192, &installed, Some("alice"))
                .iter()
                .all(|fix| fix.code != "raw-disks")
        );
    }

    #[test]
    fn bridge_prepare_fix_creates_the_empty_shared_bridge() {
        let (want, _) = map_count_target(8192);
        let missing = LinuxState {
            udmabuf: true,
            kvm: true,
            maps: want,
            min_ttl: 0,
            kvm_ignore_msrs: Some(true),
            udev: true,
            disk_udev: true,
            reims_bridge: false,
        };
        let fixes = linux_fixes_for(8192, &missing, Some("alice"));
        let fix = fixes
            .iter()
            .find(|fix| fix.code == "bridge-prepare")
            .expect("bridge-prepare fix present when reimsbr0 is missing");
        assert!(!fix.done && !fix.restart, "{fix:?}");
        assert_eq!(
            fix.command,
            "ip link add name reimsbr0 type bridge 2>/dev/null || true; \
             ip link set reimsbr0 up"
        );
        assert!(
            fix.detail.contains("reimsbr0") && fix.detail.contains("iproute2"),
            "the detail names the bridge and its tool: {}",
            fix.detail
        );

        let present = LinuxState {
            reims_bridge: true,
            ..missing
        };
        assert!(
            linux_fixes_for(8192, &present, Some("alice"))
                .iter()
                .all(|fix| fix.code != "bridge-prepare"),
            "an existing reimsbr0 needs no fix"
        );
    }

    /// The `kvm_ignore_msrs` fix (the min_ttl twin): offered only on
    /// a proven `Some(false)`, writing `Y` to the sysfs parameter and
    /// persisting `options kvm ignore_msrs=Y` in modprobe.d. Its code
    /// is the Doctor finding's code, so the finding's Apply button
    /// resolves it directly through `diagnose::doctor_fix`.
    #[test]
    fn kvm_ignore_msrs_fix_writes_y_and_persists_in_modprobe() {
        let (want, _) = map_count_target(8192);
        let off = LinuxState {
            udmabuf: true,
            kvm: true,
            maps: want,
            min_ttl: 0,
            kvm_ignore_msrs: Some(false),
            udev: true,
            disk_udev: true,
            reims_bridge: true,
        };
        let fixes = linux_fixes_for(8192, &off, Some("alice"));
        let fix = fixes
            .iter()
            .find(|fix| fix.code == "kvm_ignore_msrs")
            .expect("kvm_ignore_msrs fix present when the parameter is off");
        assert!(!fix.done && !fix.restart, "{fix:?}");
        assert_eq!(
            fix.command,
            "printf Y > /sys/module/kvm/parameters/ignore_msrs && printf 'options kvm ignore_msrs=Y\\n' > /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf"
        );
        assert!(
            fix.detail.contains("kvm.ignore_msrs is off"),
            "the detail names the proven state: {}",
            fix.detail
        );
        assert!(
            crate::host_setup::FIX_CODES.contains(&"kvm_ignore_msrs"),
            "the fix code must be registered for the help ratchet"
        );

        for value in [Some(true), None] {
            let state = LinuxState {
                kvm_ignore_msrs: value,
                ..off
            };
            assert!(
                linux_fixes_for(8192, &state, Some("alice"))
                    .iter()
                    .all(|fix| fix.code != "kvm_ignore_msrs"),
                "value {value:?} needs no fix (already on, or unreadable)"
            );
        }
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
