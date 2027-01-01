//! Pure command builders and content helpers shared by specs and runners.
//!
//! Every builder returns the exact elevated command string the launcher shows
//! to the user and executes. Nothing here spawns a process.

use std::path::{Path, PathBuf};

use crate::proc::powershell_single_quoted;

use super::constants::{
    BRIDGE_NAME, DISK_UDEV_FILE, DISK_UDEV_RULE, KVM_IGNORE_MSRS_FILE, KVM_IGNORE_MSRS_MODPROBE,
    KVM_IGNORE_MSRS_MODPROBE_FILE, MIN_TTL_FILE, MIN_TTL_TMPFILES_FILE, MIN_TTL_TMPFILES_LINE,
    SYSCTL_FILE, UDEV_FILE, UDEV_RULE, UDMABUF_LIST_LIMIT_FILE, UDMABUF_LIST_LIMIT_MODPROBE_FILE,
    UDMABUF_LOAD_FILE,
};
use super::spec::MutationSpec;

/// Validates a login name for safe interpolation into elevated shell commands.
///
/// Usernames are practically `[a-z0-9_-]`; anything else (spaces, quotes,
/// shell metacharacters, a leading `-` that `usermod` would read as an
/// option) is rejected so quoted interpolation stays inert.
#[must_use]
pub fn validated_username(raw: Option<&str>) -> Option<String> {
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

/// Whether `name` is safe to interpolate into an `ip link` command: a kernel
/// interface name (1-15 bytes of `[A-Za-z0-9_.-]`, never starting with `-`,
/// never `.` or `..`).
#[must_use]
pub(crate) fn validated_interface_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && !name.starts_with('-')
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
}

/// Stable deterministic fingerprint of target bytes used for ownership checks.
///
/// This is a 128-bit FNV-1a digest, not a cryptographic hash: it detects
/// accidental or casual modification of a persisted file across runs.
#[must_use]
pub fn content_fingerprint(bytes: &[u8]) -> String {
    const OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = OFFSET;
    for byte in bytes {
        hash ^= u128::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:032x}")
}

/// The per-user Startup shortcut path under an `%APPDATA%` root.
#[must_use]
pub(crate) fn windows_shortcut_path(appdata: &Path) -> PathBuf {
    appdata
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("Startup")
        .join("ReimsStudio.lnk")
}

/// The PowerShell script that creates/refreshes the Startup shortcut for
/// `exe` with `--background` arguments and `workdir` as working directory.
#[must_use]
pub(crate) fn windows_autostart_script(exe: &Path, workdir: &Path, shortcut: &Path) -> String {
    let exe_text = exe.to_string_lossy();
    format!(
        "$shortcutPath = {}\n\
         $shell = New-Object -ComObject WScript.Shell\n\
         $shortcut = $shell.CreateShortcut($shortcutPath)\n\
         $shortcut.TargetPath = {}\n\
         $shortcut.Arguments = '--background'\n\
         $shortcut.WorkingDirectory = {}\n\
         $shortcut.IconLocation = {}\n\
         $shortcut.Save()\n",
        powershell_single_quoted(&shortcut.to_string_lossy()),
        powershell_single_quoted(&exe_text),
        powershell_single_quoted(&workdir.to_string_lossy()),
        powershell_single_quoted(&format!("{exe_text},0")),
    )
}

/// One `Exec` token for a desktop entry: always double-quoted, with reserved
/// characters backslash-escaped. Newlines fold to spaces so one token cannot
/// smuggle a second entry line.
#[must_use]
pub(crate) fn desktop_exec_token(value: &str) -> String {
    let mut token = String::with_capacity(value.len() + 2);
    token.push('"');
    for ch in value.chars() {
        match ch {
            '"' | '`' | '$' | '\\' => {
                token.push('\\');
                token.push(ch);
            }
            '\n' | '\r' => token.push(' '),
            other => token.push(other),
        }
    }
    token.push('"');
    token
}

/// The autostart `.desktop` content following the shipped template with an
/// absolute quoted `Exec` and the `--background` flag.
#[must_use]
pub(crate) fn linux_desktop_content(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Reims Studio\n\
         GenericName=macOS VM launcher\n\
         Comment=Run macOS Tahoe on Windows and Linux without building anything\n\
         Exec={} --background\n\
         Icon=reims-studio\n\
         Terminal=false\n\
         Categories=Utility;System;Emulator;\n\
         StartupNotify=false\n",
        desktop_exec_token(&exe.to_string_lossy())
    )
}

/// `$XDG_CONFIG_HOME/autostart/reims-studio.desktop` when the XDG value is
/// absolute, else the `~/.config` fallback under `home`.
#[must_use]
pub(crate) fn linux_autostart_path(
    xdg_config_home: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    let base = match xdg_config_home.filter(|path| path.is_absolute()) {
        Some(path) => path.to_path_buf(),
        None => home?.join(".config"),
    };
    Some(base.join("autostart").join("reims-studio.desktop"))
}

/// Resolves the current user's autostart entry path from the environment.
pub(crate) fn autostart_path() -> Result<PathBuf, String> {
    if cfg!(windows) {
        let appdata = std::env::var_os("APPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| String::from("APPDATA is not set"))?;
        Ok(windows_shortcut_path(&appdata))
    } else if cfg!(target_os = "linux") {
        let xdg = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        linux_autostart_path(xdg.as_deref(), home.as_deref())
            .ok_or_else(|| String::from("neither XDG_CONFIG_HOME nor HOME is set"))
    } else {
        Err(String::from(
            "launch at login is not supported on this platform",
        ))
    }
}

/// Preview string for the autostart mutation: the Windows shortcut script on
/// Windows, the `.desktop` content on Linux.
#[must_use]
pub(crate) fn autostart_preview(exe: &Path, workdir: &Path) -> String {
    if cfg!(windows) {
        let shortcut = autostart_path().unwrap_or_else(|_| PathBuf::from("ReimsStudio.lnk"));
        windows_autostart_script(exe, workdir, &shortcut)
    } else {
        linux_desktop_content(exe)
    }
}

/// Wraps `inner` in the single elevated PowerShell prompt used by Windows fixes.
///
/// The wrapper waits for the elevated child and exits with its exit code, so a
/// failed inner command or a cancelled UAC prompt fails the outer process too.
#[must_use]
pub(crate) fn elevated_powershell(inner: &str) -> String {
    format!(
        "try {{ $p = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -ArgumentList '-NoProfile','-Command',{}; if ($null -eq $p) {{ exit 1 }}; exit $p.ExitCode }} catch {{ exit 1 }}",
        powershell_single_quoted(inner)
    )
}

const WHPX_INNER: &str = "try { Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -All -NoRestart -ErrorAction Stop | Out-Null; exit 0 } catch { exit 1 }";

const HYPERV_INNER: &str = "try { & dism.exe /online /enable-feature /featurename:HypervisorPlatform /all /norestart; if ($LASTEXITCODE -ne 0 -and $LASTEXITCODE -ne 3010) { exit 1 }; & dism.exe /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all /norestart; if ($LASTEXITCODE -ne 0 -and $LASTEXITCODE -ne 3010) { exit 1 }; exit 0 } catch { exit 1 }";

const TAP_BRIDGE_BODY: &str = r#"function Test-Bridged { $row = (netsh bridge show adapter | Where-Object { $_ -match [regex]::Escape($tap) } | Select-Object -First 1); if (-not $row) { return $false }; $t = ($row -split '\s+'); return ($t[$t.Count-3] -eq 'Yes') }; if (Test-Bridged) { exit 0 }; $phys = Get-NetRoute -DestinationPrefix '0.0.0.0/0' -AddressFamily IPv4 | Sort-Object RouteMetric | Select-Object -First 1; if (-not $phys) { exit 1 }; $adapter = Get-NetAdapter -InterfaceIndex $phys.InterfaceIndex; if (-not $adapter.HardwareInterface -or $adapter.MediaType -ne '802.3') { $adapter = Get-NetAdapter | Where-Object { $_.HardwareInterface -and $_.Status -eq 'Up' -and $_.MediaType -eq '802.3' } | Select-Object -First 1 }; if (-not $adapter) { exit 1 }; $pg = $adapter.InterfaceGuid; if (-not $pg) { exit 1 }; netsh bridge create "$tap" "$pg" | Out-Null; if ($LASTEXITCODE -ne 0) { $list = (netsh bridge list) -join "`n"; $m = [regex]::Matches($list, '\{[0-9A-Fa-f-]+\}') | Select-Object -First 1; if (-not $m) { exit 1 }; netsh bridge add "$tap" to "$($m.Value)" | Out-Null; if ($LASTEXITCODE -ne 0) { exit 1 } }; if (Test-Bridged) { } else { exit 1 }"#;

/// Elevated command enabling the Windows Hypervisor Platform feature.
#[must_use]
pub(crate) fn whpx_command() -> String {
    elevated_powershell(WHPX_INNER)
}

/// Elevated command enabling HypervisorPlatform and Hyper-V Hypervisor.
#[must_use]
pub(crate) fn hyperv_hypervisor_command() -> String {
    elevated_powershell(HYPERV_INNER)
}

/// PowerShell body that joins a TAP adapter (preset `$tap`) to the network bridge.
#[must_use]
pub(crate) fn tap_bridge_command(tap_guid: &str) -> String {
    let inner = format!(
        "try {{ $tap = {}; {TAP_BRIDGE_BODY} }} catch {{ exit 1 }}",
        powershell_single_quoted(tap_guid)
    );
    elevated_powershell(&inner)
}

/// Elevated command staging the TAP-Windows driver, creating the adapter and
/// joining it to the physical network bridge.
#[must_use]
pub(crate) fn tap_install_command(driver_dir: &Path, launcher_exe: &Path) -> String {
    let inner = format!(
        "try {{ $d = {}; pnputil.exe /add-driver \"$d\\oemvista.inf\" /install | Out-Null; if ($LASTEXITCODE -ne 0) {{ exit 1 }}; & {} --tap-create \"$d\\oemvista.inf\"; if ($LASTEXITCODE -ne 0) {{ exit 1 }}; $ta = Get-NetAdapter | Where-Object {{ $_.InterfaceDescription -like '*TAP-Windows*' }} | Select-Object -First 1; if (-not $ta) {{ exit 1 }}; $tap = $ta.InterfaceGuid; {TAP_BRIDGE_BODY} exit 0 }} catch {{ exit 1 }}",
        powershell_single_quoted(&driver_dir.to_string_lossy()),
        powershell_single_quoted(&launcher_exe.to_string_lossy())
    );
    elevated_powershell(&inner)
}

/// Command loading udmabuf and persisting it through modules-load.d.
#[must_use]
pub(crate) fn udmabuf_command() -> String {
    format!("modprobe udmabuf && printf 'udmabuf\\n' > {UDMABUF_LOAD_FILE}")
}

/// Command raising udmabuf's list_limit at runtime when the parameter is
/// present, and persisting it through a dedicated modprobe.d file.
#[must_use]
pub(crate) fn udmabuf_list_limit_command(target: u64) -> String {
    format!(
        "if [ -e {UDMABUF_LIST_LIMIT_FILE} ]; then printf {target} > {UDMABUF_LIST_LIMIT_FILE}; fi && \
         printf 'options udmabuf list_limit={target}\\n' > {UDMABUF_LIST_LIMIT_MODPROBE_FILE}"
    )
}

/// Command adding the invoking user to `group` via the shared kvm form.
fn usermod_group_command(user: &str, group: &str) -> String {
    format!(
        "invoking_user=$(getent passwd \"$PKEXEC_UID\" | cut -d: -f1); [ -n \"$invoking_user\" ] || invoking_user='{user}'; usermod -aG {group} \"$invoking_user\""
    )
}

/// Command adding the invoking user to the kvm group.
#[must_use]
pub(crate) fn kvm_group_command(user: &str) -> String {
    usermod_group_command(user, "kvm")
}

/// Command raising and persisting vm.max_map_count.
#[must_use]
pub(crate) fn max_map_count_command(target: u64) -> String {
    format!(
        "sysctl -w vm.max_map_count={target} && printf 'vm.max_map_count={target}\\n' > {SYSCTL_FILE}"
    )
}

/// Command disabling the MGLRU thrashing guard and persisting it via tmpfiles.
#[must_use]
pub(crate) fn min_ttl_command() -> String {
    format!(
        "printf 0 > {MIN_TTL_FILE} && printf '{MIN_TTL_TMPFILES_LINE}\\n' > {MIN_TTL_TMPFILES_FILE}"
    )
}

/// Command enabling kvm.ignore_msrs and persisting it via modprobe.d.
#[must_use]
pub(crate) fn kvm_ignore_msrs_command() -> String {
    format!(
        "printf Y > {KVM_IGNORE_MSRS_FILE} && printf '{KVM_IGNORE_MSRS_MODPROBE}\\n' > {KVM_IGNORE_MSRS_MODPROBE_FILE}"
    )
}

/// Command installing the USB passthrough udev rule and reloading USB devices.
#[must_use]
pub(crate) fn usb_udev_command() -> String {
    format!(
        "printf '# reims-studio: USB devices for VMs\\n%s\\n' '{UDEV_RULE}' > {UDEV_FILE} && udevadm control --reload && udevadm trigger --subsystem-match=usb"
    )
}

/// Command adding the invoking user to the disk group, installing the raw-disk
/// udev rule and retriggering block devices.
#[must_use]
pub(crate) fn raw_disks_command(user: &str) -> String {
    format!(
        "invoking_user=$(getent passwd \"$PKEXEC_UID\" | cut -d: -f1); [ -n \"$invoking_user\" ] || invoking_user='{user}'; usermod -aG disk \"$invoking_user\" && printf '# reims-studio: raw disks for VMs\\n%s\\n' '{DISK_UDEV_RULE}' > {DISK_UDEV_FILE} && udevadm control --reload && udevadm trigger --subsystem-match=block"
    )
}

/// Command creating and bringing up the shared kernel bridge.
#[must_use]
pub(crate) fn bridge_prepare_command() -> String {
    format!(
        "ip link add name {BRIDGE_NAME} type bridge 2>/dev/null || true; ip link set {BRIDGE_NAME} up"
    )
}

/// The Linux TAP `ip` commands in execution order for a [`MutationSpec::LinuxTap`].
#[must_use]
pub(crate) fn linux_tap_commands(spec: &MutationSpec) -> Vec<String> {
    let MutationSpec::LinuxTap {
        tap,
        bridge,
        uplink,
        user,
        create_tap,
        attach_uplink,
        bridge_up,
        attach_tap,
        tap_up,
        ..
    } = spec
    else {
        return Vec::new();
    };
    let mut commands = Vec::new();
    if *create_tap {
        commands.push(format!("ip tuntap add dev {tap} mode tap user {user}"));
    }
    if *attach_uplink {
        commands.push(format!("ip link set {uplink} master {bridge}"));
    }
    if *bridge_up {
        commands.push(format!("ip link set {bridge} up"));
    }
    if *attach_tap {
        commands.push(format!("ip link set {tap} master {bridge}"));
    }
    if *tap_up {
        commands.push(format!("ip link set {tap} up"));
    }
    commands
}
