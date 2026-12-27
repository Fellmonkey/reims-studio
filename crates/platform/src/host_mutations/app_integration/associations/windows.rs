//! Windows per-user registry file associations and `.app` folder verb.

use crate::proc::powershell_single_quoted;

use super::super::super::spec::MutationSpec;
use super::super::super::types::HostProbe;

/// Per-user ProgID registered for `.dmg` disk images.
pub(crate) const WINDOWS_DISKIMAGE_PROGID: &str = "ReimsStudio.MacDiskImage";
/// Per-user ProgID registered for `.pkg` installer packages.
pub(crate) const WINDOWS_PACKAGE_PROGID: &str = "ReimsStudio.MacPackage";
/// Directory context-menu verb key under `HKCU\Software\Classes`.
pub(crate) const WINDOWS_APP_VERB_KEY: &str = "ReimsStudioInstallMacApp";
/// Label of the `.app` folder context-menu verb.
pub(crate) const WINDOWS_APP_VERB_LABEL: &str = "Install in Reims Studio";

const DMG_EXT_KEY: &str = r"Software\Classes\.dmg";
const PKG_EXT_KEY: &str = r"Software\Classes\.pkg";
const DMG_PROGID_KEY: &str = r"Software\Classes\ReimsStudio.MacDiskImage";
const PKG_PROGID_KEY: &str = r"Software\Classes\ReimsStudio.MacPackage";

fn verb_key_path() -> String {
    format!(r"Software\Classes\Directory\shell\{WINDOWS_APP_VERB_KEY}")
}

/// Quotes one Windows command-line argument using the `CommandLineToArgvW`
/// rules. Empty values and values with spaces, tabs or quotes get quoted.
#[must_use]
pub(crate) fn windows_quote_argument(value: &str) -> String {
    if value.is_empty() {
        return String::from("\"\"");
    }
    if !value.chars().any(|ch| matches!(ch, ' ' | '\t' | '"')) {
        return value.to_owned();
    }
    let mut out = String::from("\"");
    let mut pending_backslashes = 0usize;
    for ch in value.chars() {
        match ch {
            '\\' => pending_backslashes += 1,
            '"' => {
                for _ in 0..=(pending_backslashes * 2) {
                    out.push('\\');
                }
                pending_backslashes = 0;
                out.push('"');
            }
            other => {
                for _ in 0..pending_backslashes {
                    out.push('\\');
                }
                pending_backslashes = 0;
                out.push(other);
            }
        }
    }
    for _ in 0..(pending_backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

fn quoted_program(launcher_exe: &std::path::Path) -> String {
    format!("\"{}\"", launcher_exe.to_string_lossy())
}

fn launcher_and_args(spec: &MutationSpec) -> Option<String> {
    let MutationSpec::AppFileAssociations {
        launcher_exe,
        install_args,
    } = spec
    else {
        return None;
    };
    let mut parts = vec![quoted_program(launcher_exe)];
    for arg in install_args {
        parts.push(windows_quote_argument(arg));
    }
    Some(parts.join(" "))
}

/// Registry command for the `.dmg`/`.pkg` open verbs (`%1` is substituted
/// by the shell with the selected file).
#[must_use]
pub(crate) fn windows_association_command(spec: &MutationSpec) -> String {
    let Some(mut command) = launcher_and_args(spec) else {
        return String::new();
    };
    command.push_str(" \"%1\"");
    command
}

/// Registry command for the `.app` folder context-menu verb. A folder is a
/// directory rather than a file extension, so the command checks the `.app`
/// suffix before invoking the launcher.
#[must_use]
pub(crate) fn windows_app_verb_command(spec: &MutationSpec) -> String {
    let Some(prefix) = launcher_and_args(spec) else {
        return String::new();
    };
    format!("cmd.exe /d /c for %I in (\"%1\") do @if /i \"%~xI\"==\".app\" ({prefix} \"%~I\")")
}

/// Snapshot of the registry values the file-association mutation manages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct WindowsAssociationsState {
    /// Default value of `HKCU\Software\Classes\.dmg`.
    pub(crate) dmg_default: String,
    /// Default value of `HKCU\Software\Classes\.pkg`.
    pub(crate) pkg_default: String,
    /// `shell\open\command` default value of the `.dmg` ProgID.
    pub(crate) dmg_progid_command: String,
    /// `shell\open\command` default value of the `.pkg` ProgID.
    pub(crate) pkg_progid_command: String,
    /// Default value of the `.app` folder verb key.
    pub(crate) verb_default: String,
    /// Command value of the `.app` folder verb.
    pub(crate) verb_command: String,
}

impl WindowsAssociationsState {
    /// Whether none of the managed values exist.
    #[must_use]
    pub(crate) fn is_absent(&self) -> bool {
        self.dmg_default.is_empty()
            && self.pkg_default.is_empty()
            && self.dmg_progid_command.is_empty()
            && self.pkg_progid_command.is_empty()
            && self.verb_default.is_empty()
            && self.verb_command.is_empty()
    }

    /// Canonical line-oriented text used for hashing and comparison.
    #[must_use]
    pub(crate) fn canonical_text(&self) -> String {
        format!(
            "dmg_default={}\npkg_default={}\ndmg_progid_command={}\npkg_progid_command={}\nverb_default={}\nverb_command={}\n",
            self.dmg_default,
            self.pkg_default,
            self.dmg_progid_command,
            self.pkg_progid_command,
            self.verb_default,
            self.verb_command,
        )
    }
}

/// Parses the output lines of [`windows_associations_probe_script`].
#[must_use]
pub(crate) fn parse_windows_associations_state(text: &str) -> WindowsAssociationsState {
    let mut state = WindowsAssociationsState::default();
    for line in text.split('\n') {
        let line = line.trim_end_matches('\r');
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.to_owned();
        match key.trim() {
            "dmg_default" => state.dmg_default = value,
            "pkg_default" => state.pkg_default = value,
            "dmg_progid_command" => state.dmg_progid_command = value,
            "pkg_progid_command" => state.pkg_progid_command = value,
            "verb_default" => state.verb_default = value,
            "verb_command" => state.verb_command = value,
            _ => {}
        }
    }
    state
}

/// Registry state created by a successful apply of `spec`.
#[must_use]
pub(crate) fn expected_windows_associations_state(spec: &MutationSpec) -> WindowsAssociationsState {
    let open_command = windows_association_command(spec);
    WindowsAssociationsState {
        dmg_default: String::from(WINDOWS_DISKIMAGE_PROGID),
        pkg_default: String::from(WINDOWS_PACKAGE_PROGID),
        dmg_progid_command: open_command.clone(),
        pkg_progid_command: open_command,
        verb_default: String::from(WINDOWS_APP_VERB_LABEL),
        verb_command: windows_app_verb_command(spec),
    }
}

/// Classifies live registry state when no manifest record owns it.
#[must_use]
pub(crate) fn classify_windows_associations_unowned(state: &WindowsAssociationsState) -> HostProbe {
    if state.is_absent() {
        return HostProbe::Absent;
    }
    for (extension, current, our_progid) in [
        (".dmg", state.dmg_default.as_str(), WINDOWS_DISKIMAGE_PROGID),
        (".pkg", state.pkg_default.as_str(), WINDOWS_PACKAGE_PROGID),
    ] {
        if !current.is_empty() && current != our_progid {
            return HostProbe::Stale(format!(
                "existing {extension} file association belongs to another handler"
            ));
        }
    }
    HostProbe::Present
}

/// Classifies live registry state against the recorded mutation.
#[must_use]
pub(crate) fn classify_windows_associations_owned(
    state: &WindowsAssociationsState,
    expected: &WindowsAssociationsState,
) -> HostProbe {
    if state.is_absent() {
        HostProbe::Absent
    } else if state == expected {
        HostProbe::Owned
    } else {
        HostProbe::Stale(String::from("file association registry entries changed"))
    }
}

/// PowerShell script printing the managed registry values as `key=value`.
#[must_use]
pub(crate) fn windows_associations_probe_script() -> String {
    String::from(
        r#"$ErrorActionPreference = 'Stop'
function Read-DefaultValue([string]$subKey) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($subKey)
    if ($null -eq $key) { return '' }
    try {
        $value = $key.GetValue('')
        if ($null -eq $value) { return '' }
        return (([string]$value) -replace "`r|`n", ' ')
    } finally {
        $key.Close()
    }
}
Write-Output ('dmg_default=' + (Read-DefaultValue 'Software\Classes\.dmg'))
Write-Output ('pkg_default=' + (Read-DefaultValue 'Software\Classes\.pkg'))
Write-Output ('dmg_progid_command=' + (Read-DefaultValue 'Software\Classes\ReimsStudio.MacDiskImage\shell\open\command'))
Write-Output ('pkg_progid_command=' + (Read-DefaultValue 'Software\Classes\ReimsStudio.MacPackage\shell\open\command'))
Write-Output ('verb_default=' + (Read-DefaultValue 'Software\Classes\Directory\shell\ReimsStudioInstallMacApp'))
Write-Output ('verb_command=' + (Read-DefaultValue 'Software\Classes\Directory\shell\ReimsStudioInstallMacApp\command'))
"#,
    )
}

const APPLY_TEMPLATE: &str = r#"try {
    $base = [Microsoft.Win32.Registry]::CurrentUser
    $dmgKey = $base.OpenSubKey('__DMG_EXT__')
    $dmgCur = ''
    if ($null -ne $dmgKey) { $dmgCur = [string]$dmgKey.GetValue(''); $dmgKey.Close() }
    if ($dmgCur -ne '' -and $dmgCur -ne '__DMG_PROGID__') { [Console]::Error.WriteLine('existing .dmg file association belongs to another handler'); exit 3 }
    $pkgKey = $base.OpenSubKey('__PKG_EXT__')
    $pkgCur = ''
    if ($null -ne $pkgKey) { $pkgCur = [string]$pkgKey.GetValue(''); $pkgKey.Close() }
    if ($pkgCur -ne '' -and $pkgCur -ne '__PKG_PROGID__') { [Console]::Error.WriteLine('existing .pkg file association belongs to another handler'); exit 3 }
    $k = $base.CreateSubKey('__DMG_EXT__')
    $k.SetValue('', '__DMG_PROGID__')
    $k.Close()
    $k = $base.CreateSubKey('__DMG_PROGID_KEY__\shell\open\command')
    $k.SetValue('', __DMG_OPEN__)
    $k.Close()
    $k = $base.CreateSubKey('__PKG_EXT__')
    $k.SetValue('', '__PKG_PROGID__')
    $k.Close()
    $k = $base.CreateSubKey('__PKG_PROGID_KEY__\shell\open\command')
    $k.SetValue('', __PKG_OPEN__)
    $k.Close()
    $k = $base.CreateSubKey('__VERB_KEY__')
    $k.SetValue('', '__VERB_LABEL__')
    $k.Close()
    $k = $base.CreateSubKey('__VERB_KEY__\command')
    $k.SetValue('', __VERB_COMMAND__)
    $k.Close()
    exit 0
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
"#;

const REVERT_TEMPLATE: &str = r#"try {
    $base = [Microsoft.Win32.Registry]::CurrentUser
    $conflict = $false
    $k = $base.OpenSubKey('__DMG_EXT__', $true)
    if ($null -ne $k) {
        $cur = [string]$k.GetValue('')
        if ($cur -eq '__DMG_PROGID__') {
            $k.DeleteValue('', $false)
            if ($k.ValueCount -eq 0 -and $k.SubKeyCount -eq 0) { $k.Close(); $base.DeleteSubKey('__DMG_EXT__', $false); $k = $null }
        } elseif ($cur -ne '') {
            $conflict = $true
        }
        if ($null -ne $k) { $k.Close() }
    }
    $k = $base.OpenSubKey('__PKG_EXT__', $true)
    if ($null -ne $k) {
        $cur = [string]$k.GetValue('')
        if ($cur -eq '__PKG_PROGID__') {
            $k.DeleteValue('', $false)
            if ($k.ValueCount -eq 0 -and $k.SubKeyCount -eq 0) { $k.Close(); $base.DeleteSubKey('__PKG_EXT__', $false); $k = $null }
        } elseif ($cur -ne '') {
            $conflict = $true
        }
        if ($null -ne $k) { $k.Close() }
    }
    $k = $base.OpenSubKey('__DMG_PROGID_KEY__')
    if ($null -ne $k) {
        $k.Close()
        $cmdKey = $base.OpenSubKey('__DMG_PROGID_KEY__\shell\open\command')
        $cmd = ''
        if ($null -ne $cmdKey) { $cmd = [string]$cmdKey.GetValue(''); $cmdKey.Close() }
        if ($cmd -eq '' -or $cmd -eq __DMG_OPEN__) {
            $base.DeleteSubKeyTree('__DMG_PROGID_KEY__', $false)
        } else {
            $conflict = $true
        }
    }
    $k = $base.OpenSubKey('__PKG_PROGID_KEY__')
    if ($null -ne $k) {
        $k.Close()
        $cmdKey = $base.OpenSubKey('__PKG_PROGID_KEY__\shell\open\command')
        $cmd = ''
        if ($null -ne $cmdKey) { $cmd = [string]$cmdKey.GetValue(''); $cmdKey.Close() }
        if ($cmd -eq '' -or $cmd -eq __PKG_OPEN__) {
            $base.DeleteSubKeyTree('__PKG_PROGID_KEY__', $false)
        } else {
            $conflict = $true
        }
    }
    $k = $base.OpenSubKey('__VERB_KEY__')
    if ($null -ne $k) {
        $label = [string]$k.GetValue('')
        $k.Close()
        $cmdKey = $base.OpenSubKey('__VERB_KEY__\command')
        $cmd = ''
        if ($null -ne $cmdKey) { $cmd = [string]$cmdKey.GetValue(''); $cmdKey.Close() }
        if (($label -eq '' -or $label -eq '__VERB_LABEL__') -and ($cmd -eq '' -or $cmd -eq __VERB_COMMAND__)) {
            $base.DeleteSubKeyTree('__VERB_KEY__', $false)
        } else {
            $conflict = $true
        }
    }
    if ($conflict) { [Console]::Error.WriteLine('stale: file association registry entries changed'); exit 4 }
    exit 0
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
"#;

fn fill_template(template: &str, spec: &MutationSpec) -> String {
    template
        .replace("__DMG_EXT__", DMG_EXT_KEY)
        .replace("__PKG_EXT__", PKG_EXT_KEY)
        .replace("__DMG_PROGID_KEY__", DMG_PROGID_KEY)
        .replace("__PKG_PROGID_KEY__", PKG_PROGID_KEY)
        .replace("__VERB_KEY__", &verb_key_path())
        .replace("__DMG_PROGID__", WINDOWS_DISKIMAGE_PROGID)
        .replace("__PKG_PROGID__", WINDOWS_PACKAGE_PROGID)
        .replace("__VERB_LABEL__", WINDOWS_APP_VERB_LABEL)
        .replace(
            "__DMG_OPEN__",
            &powershell_single_quoted(&windows_association_command(spec)),
        )
        .replace(
            "__PKG_OPEN__",
            &powershell_single_quoted(&windows_association_command(spec)),
        )
        .replace(
            "__VERB_COMMAND__",
            &powershell_single_quoted(&windows_app_verb_command(spec)),
        )
}

/// PowerShell script that refuses foreign defaults and writes the owned
/// registry values.
#[must_use]
pub(crate) fn windows_associations_apply_script(spec: &MutationSpec) -> String {
    fill_template(APPLY_TEMPLATE, spec)
}

/// PowerShell script that removes only registry values matching `spec`.
#[must_use]
pub(crate) fn windows_associations_revert_script(spec: &MutationSpec) -> String {
    fill_template(REVERT_TEMPLATE, spec)
}
