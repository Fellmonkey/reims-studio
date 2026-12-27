//! App shortcut builders and Linux file ownership helpers.
//!
//! Windows creates one Start menu `.lnk` per app through `WScript.Shell`.
//! Linux writes `<app_id>.desktop` under the XDG data directory with the
//! shared [`crate::app_identity::desktop_app_id`] identity so the Wayland
//! compositor can match the app window to its launcher entry.

use std::path::{Path, PathBuf};

use crate::app_identity::desktop_app_id;
use crate::proc::powershell_single_quoted;

use super::super::commands::content_fingerprint;
use super::super::spec::MutationSpec;
use super::super::types::{HostMutationRecord, HostProbe, RunnerError, RunnerEvidence};
use super::{MAX_ICON_BYTES, combine_fingerprints, fingerprint_part};

/// Start menu folder created under the user's Programs directory.
pub(crate) const WINDOWS_SHORTCUT_FOLDER: &str = "Reims Studio Apps";
/// Maximum characters of the sanitized application name in a shortcut file.
const MAX_SHORTCUT_NAME_CHARS: usize = 64;
/// PNG file signature checked before installing an icon on Linux.
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// Files a Linux application shortcut owns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinuxShortcutPaths {
    /// `$XDG_DATA_HOME/applications/<app_id>.desktop`.
    pub(crate) desktop: PathBuf,
    /// `$XDG_DATA_HOME/icons/hicolor/256x256/apps/<app_id>.png`.
    pub(crate) icon_target: PathBuf,
}

/// Sanitizes an application name into a Windows file-name component:
/// strips invalid characters, collapses separators, trims trailing dots
/// and spaces and caps the length. Falls back to `App` when nothing is
/// left.
#[must_use]
pub(crate) fn sanitize_windows_file_part(raw: &str) -> String {
    let mut out = String::new();
    let mut last_separator = true;
    for ch in raw.trim().chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            if !last_separator {
                out.push('-');
                last_separator = true;
            }
        } else if ch.is_whitespace() {
            if !last_separator {
                out.push(' ');
                last_separator = true;
            }
        } else {
            out.push(ch);
            last_separator = false;
        }
        if out.chars().count() >= MAX_SHORTCUT_NAME_CHARS {
            break;
        }
    }
    let trimmed = out
        .trim_start_matches([' ', '-', '.'])
        .trim_end_matches([' ', '-', '.']);
    if trimmed.is_empty() {
        String::from("App")
    } else {
        trimmed.to_owned()
    }
}

/// Deterministic Windows shortcut file name for an application.
#[must_use]
pub(crate) fn app_shortcut_file_name(bundle_id: &str, app_name: &str) -> String {
    format!(
        "{} ({}).lnk",
        sanitize_windows_file_part(app_name),
        bundle_id
    )
}

/// Start menu `.lnk` path for an application under an `%APPDATA%` root.
#[must_use]
pub(crate) fn windows_app_shortcut_path(
    appdata: &Path,
    bundle_id: &str,
    app_name: &str,
) -> PathBuf {
    appdata
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join(WINDOWS_SHORTCUT_FOLDER)
        .join(app_shortcut_file_name(bundle_id, app_name))
}

/// Resolves the shortcut path from `APPDATA`.
pub(crate) fn windows_shortcut_path_from_env(
    bundle_id: &str,
    app_name: &str,
) -> Result<PathBuf, String> {
    let appdata = std::env::var_os("APPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| String::from("APPDATA is not set"))?;
    Ok(windows_app_shortcut_path(&appdata, bundle_id, app_name))
}

/// Preview path used when `APPDATA` is unavailable.
#[must_use]
pub(crate) fn windows_shortcut_preview_path(bundle_id: &str, app_name: &str) -> PathBuf {
    match windows_shortcut_path_from_env(bundle_id, app_name) {
        Ok(path) => path,
        Err(_) => {
            PathBuf::from(WINDOWS_SHORTCUT_FOLDER).join(app_shortcut_file_name(bundle_id, app_name))
        }
    }
}

/// Arguments the shortcut passes to the launcher.
#[must_use]
pub(crate) fn expected_shortcut_arguments(bundle_id: &str) -> String {
    format!("--launch-app {bundle_id}")
}

/// PowerShell script creating the Start menu shortcut with `WScript.Shell`.
#[must_use]
pub(crate) fn windows_shortcut_script(
    launcher_exe: &Path,
    bundle_id: &str,
    app_name: &str,
    icon_path: &Path,
    shortcut_path: &Path,
) -> String {
    let workdir = launcher_exe.parent().unwrap_or(launcher_exe);
    format!(
        "$shortcutPath = {}\n\
         $shell = New-Object -ComObject WScript.Shell\n\
         $shortcut = $shell.CreateShortcut($shortcutPath)\n\
         $shortcut.TargetPath = {}\n\
         $shortcut.Arguments = {}\n\
         $shortcut.WorkingDirectory = {}\n\
         $shortcut.IconLocation = {}\n\
         $shortcut.Description = {}\n\
         $shortcut.Save()\n",
        powershell_single_quoted(&shortcut_path.to_string_lossy()),
        powershell_single_quoted(&launcher_exe.to_string_lossy()),
        powershell_single_quoted(&expected_shortcut_arguments(bundle_id)),
        powershell_single_quoted(&workdir.to_string_lossy()),
        powershell_single_quoted(&format!("{},0", icon_path.to_string_lossy())),
        powershell_single_quoted(app_name.trim()),
    )
}

/// Simple PowerShell script printing a shortcut's target and arguments.
#[must_use]
pub(crate) fn windows_shortcut_probe_script(shortcut_path: &Path) -> String {
    format!(
        "$path = {}\n\
         if (-not (Test-Path -LiteralPath $path)) {{ exit 2 }}\n\
         $shell = New-Object -ComObject WScript.Shell\n\
         $shortcut = $shell.CreateShortcut($path)\n\
         Write-Output $shortcut.TargetPath\n\
         Write-Output $shortcut.Arguments\n\
         exit 0\n",
        powershell_single_quoted(&shortcut_path.to_string_lossy()),
    )
}

/// Parses the two output lines of [`windows_shortcut_probe_script`].
#[must_use]
pub(crate) fn parse_windows_shortcut_probe(stdout: &str) -> Option<(String, String)> {
    let mut lines = stdout.split('\n');
    let target = lines
        .next()?
        .trim_end_matches('\r')
        .trim_end_matches('\n')
        .to_owned();
    if target.trim().is_empty() {
        return None;
    }
    let arguments = lines
        .next()
        .unwrap_or("")
        .trim_end_matches('\r')
        .trim_end_matches('\n')
        .to_owned();
    Some((target, arguments))
}

/// Whether a live shortcut target and arguments match the expected app.
#[must_use]
pub(crate) fn shortcut_live_matches(
    target: &str,
    arguments: &str,
    launcher_exe: &Path,
    bundle_id: &str,
) -> bool {
    let expected_target = launcher_exe.to_string_lossy();
    let target_matches = if cfg!(windows) {
        target.eq_ignore_ascii_case(&expected_target)
    } else {
        target == expected_target
    };
    target_matches && arguments.trim() == expected_shortcut_arguments(bundle_id)
}

/// Classifies a Windows shortcut file against an optional manifest record.
///
/// Pre-existing shortcuts without a record are `Present` and never adopted;
/// a recorded shortcut whose bytes no longer match the stored fingerprint or
/// whose live target/arguments drifted is `Stale`.
#[must_use]
pub(crate) fn classify_windows_shortcut_probe(
    record: Option<&HostMutationRecord>,
    exists: bool,
    fingerprint: Option<&str>,
    live: Option<(&str, &str)>,
    launcher_exe: &Path,
    bundle_id: &str,
) -> HostProbe {
    if !exists {
        return HostProbe::Absent;
    }
    let Some(record) = record else {
        return HostProbe::Present;
    };
    if let Some(expected) = record.fingerprint.as_deref()
        && fingerprint != Some(expected)
    {
        return HostProbe::Stale(String::from("shortcut changed"));
    }
    match live {
        None => HostProbe::Stale(String::from("cannot inspect the app shortcut")),
        Some((target, arguments))
            if shortcut_live_matches(target, arguments, launcher_exe, bundle_id) =>
        {
            HostProbe::Owned
        }
        Some(_) => HostProbe::Stale(String::from("shortcut target or arguments changed")),
    }
}

/// Desktop Entry string-value escaping (backslashes and control escapes).
#[must_use]
pub(crate) fn desktop_string_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other if other.is_control() => {}
            other => out.push(other),
        }
    }
    out
}

/// One `Exec` argument token: quotes when needed, doubles `%` for field
/// codes and applies the Desktop Entry string-level backslash escaping.
#[must_use]
pub(crate) fn desktop_exec_argument(value: &str) -> String {
    let mut token = String::with_capacity(value.len() + 2);
    token.push('"');
    for ch in value.chars() {
        match ch {
            '"' => token.push_str("\\\""),
            '`' => token.push_str("\\`"),
            '$' => token.push_str("\\$"),
            '\\' => token.push_str("\\\\"),
            '%' => token.push_str("%%"),
            '\n' | '\r' | '\t' => token.push(' '),
            other if other.is_control() => {}
            other => token.push(other),
        }
    }
    token.push('"');
    token.replace('\\', "\\\\")
}

/// Whether a token is safe to leave unquoted in an `Exec` line.
fn exec_token_is_plain(value: &str) -> bool {
    !value.is_empty()
        && value.chars().all(|ch| {
            ch.is_ascii_alphanumeric()
                || matches!(ch, '-' | '_' | '.' | '/' | '=' | ':' | ',' | '+' | '@')
        })
}

/// One `Exec` argument token, left plain when it needs no quoting.
#[must_use]
pub(crate) fn desktop_exec_token(value: &str) -> String {
    if exec_token_is_plain(value) {
        value.to_owned()
    } else {
        desktop_exec_argument(value)
    }
}

/// Computes the Linux shortcut paths under explicit XDG/home roots.
#[must_use]
pub(crate) fn linux_shortcut_paths(
    xdg_data_home: Option<&Path>,
    home: Option<&Path>,
    spec: &MutationSpec,
) -> Option<LinuxShortcutPaths> {
    let MutationSpec::AppShortcut {
        bundle_id,
        app_name,
        ..
    } = spec
    else {
        return None;
    };
    let base = match xdg_data_home.filter(|path| path.is_absolute()) {
        Some(path) => path.to_path_buf(),
        None => home?.join(".local").join("share"),
    };
    let app_id = desktop_app_id(Some(bundle_id), Some(app_name));
    Some(LinuxShortcutPaths {
        desktop: base.join("applications").join(format!("{app_id}.desktop")),
        icon_target: base
            .join("icons")
            .join("hicolor")
            .join("256x256")
            .join("apps")
            .join(format!("{app_id}.png")),
    })
}

/// Resolves the Linux shortcut paths from the process environment.
pub(crate) fn linux_shortcut_paths_from_env(
    spec: &MutationSpec,
) -> Result<LinuxShortcutPaths, String> {
    let xdg = std::env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    linux_shortcut_paths(xdg.as_deref(), home.as_deref(), spec)
        .ok_or_else(|| String::from("neither XDG_DATA_HOME nor HOME is set"))
}

/// Preview paths that fall back to a readable placeholder.
#[must_use]
pub(crate) fn linux_shortcut_preview_paths(spec: &MutationSpec) -> LinuxShortcutPaths {
    let xdg = std::env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    linux_shortcut_paths(
        xdg.as_deref(),
        Some(home.as_deref().unwrap_or_else(|| Path::new("~"))),
        spec,
    )
    .unwrap_or_else(|| LinuxShortcutPaths {
        desktop: PathBuf::from("~/.local/share/applications/reims-app.desktop"),
        icon_target: PathBuf::from("~/.local/share/icons/hicolor/256x256/apps/reims-app.png"),
    })
}

fn shortcut_icon_reference(spec: &MutationSpec, paths: &LinuxShortcutPaths) -> Option<String> {
    let MutationSpec::AppShortcut {
        icon_path,
        install_icon,
        ..
    } = spec
    else {
        return None;
    };
    if *install_icon {
        Some(paths.icon_target.to_string_lossy().into_owned())
    } else {
        Some(icon_path.to_string_lossy().into_owned())
    }
}

/// Linux `.desktop` content for an application shortcut.
#[must_use]
pub(crate) fn linux_shortcut_desktop_content(
    spec: &MutationSpec,
    icon_reference: &str,
) -> Option<String> {
    let MutationSpec::AppShortcut {
        bundle_id,
        app_name,
        launcher_exe,
        ..
    } = spec
    else {
        return None;
    };
    let name = app_name.trim();
    let app_id = desktop_app_id(Some(bundle_id), Some(app_name));
    let comment = format!("Open {name} in Reims Studio");
    Some(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={}\n\
         Comment={}\n\
         Exec={} --launch-app {}\n\
         Icon={}\n\
         Terminal=false\n\
         StartupWMClass={}\n\
         Categories=Utility;\n",
        desktop_string_escape(name),
        desktop_string_escape(&comment),
        desktop_exec_argument(&launcher_exe.to_string_lossy()),
        bundle_id,
        desktop_string_escape(icon_reference),
        app_id,
    ))
}

/// Linux `.desktop` content using the resolved icon reference for `paths`.
#[must_use]
pub(crate) fn linux_shortcut_content_for(
    spec: &MutationSpec,
    paths: &LinuxShortcutPaths,
) -> Option<String> {
    let icon = shortcut_icon_reference(spec, paths)?;
    linux_shortcut_desktop_content(spec, &icon)
}

/// Preview text for an application shortcut mutation.
#[must_use]
pub(crate) fn preview(spec: &MutationSpec) -> String {
    let MutationSpec::AppShortcut {
        bundle_id,
        app_name,
        launcher_exe,
        icon_path,
        ..
    } = spec
    else {
        return String::new();
    };
    if cfg!(windows) {
        let shortcut = windows_shortcut_preview_path(bundle_id, app_name);
        windows_shortcut_script(launcher_exe, bundle_id, app_name, icon_path, &shortcut)
    } else {
        let paths = linux_shortcut_preview_paths(spec);
        linux_shortcut_content_for(spec, &paths).unwrap_or_default()
    }
}

fn read_png_icon(path: &Path) -> Result<Vec<u8>, RunnerError> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        RunnerError(format!(
            "cannot read the application icon {}: {error}",
            path.display()
        ))
    })?;
    if metadata.len() > MAX_ICON_BYTES {
        return Err(RunnerError(format!(
            "application icon {} exceeds the {} byte limit",
            path.display(),
            MAX_ICON_BYTES
        )));
    }
    let bytes = std::fs::read(path).map_err(|error| {
        RunnerError(format!(
            "cannot read the application icon {}: {error}",
            path.display()
        ))
    })?;
    if !bytes.starts_with(&PNG_SIGNATURE) {
        return Err(RunnerError(format!(
            "application icon {} is not a PNG file",
            path.display()
        )));
    }
    Ok(bytes)
}

fn shortcut_spec(spec: &MutationSpec) -> Result<(&str, &str, &Path, &Path, bool), RunnerError> {
    match spec {
        MutationSpec::AppShortcut {
            bundle_id,
            app_name,
            launcher_exe,
            icon_path,
            install_icon,
        } => Ok((bundle_id, app_name, launcher_exe, icon_path, *install_icon)),
        _ => Err(RunnerError(String::from(
            "app shortcut operation needs an app shortcut spec",
        ))),
    }
}

/// Writes the Linux `.desktop` entry and, when requested, the icon copy.
pub(crate) fn apply_linux_shortcut(
    spec: &MutationSpec,
    paths: &LinuxShortcutPaths,
) -> Result<RunnerEvidence, RunnerError> {
    let (_, _, _, icon_path, install_icon) = shortcut_spec(spec)?;
    let content = linux_shortcut_content_for(spec, paths)
        .ok_or_else(|| RunnerError(String::from("invalid app shortcut spec")))?;
    if !install_icon && paths.icon_target.exists() {
        return Err(RunnerError(format!(
            "an icon already exists at {}; remove the shortcut before changing icon installation",
            paths.icon_target.display()
        )));
    }
    let icon_bytes = if install_icon {
        Some(read_png_icon(icon_path)?)
    } else {
        None
    };
    let icon_existed = paths.icon_target.exists();
    if let Some(parent) = paths.desktop.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            RunnerError(format!(
                "cannot create the applications folder {}: {error}",
                parent.display()
            ))
        })?;
    }
    if let Some(bytes) = &icon_bytes {
        if let Some(parent) = paths.icon_target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                RunnerError(format!(
                    "cannot create the icon folder {}: {error}",
                    parent.display()
                ))
            })?;
        }
        reims_core::fsutil::write_atomic(&paths.icon_target, bytes).map_err(|error| {
            RunnerError(format!(
                "cannot install the app icon {}: {error}",
                paths.icon_target.display()
            ))
        })?;
    }
    if let Err(error) = reims_core::fsutil::write_atomic(&paths.desktop, content.as_bytes()) {
        if icon_bytes.is_some() && !icon_existed {
            let _ = std::fs::remove_file(&paths.icon_target);
        }
        return Err(RunnerError(format!(
            "cannot install the app shortcut {}: {error}",
            paths.desktop.display()
        )));
    }
    let desktop_bytes = std::fs::read(&paths.desktop).map_err(|error| {
        RunnerError(format!(
            "cannot verify the app shortcut {}: {error}",
            paths.desktop.display()
        ))
    })?;
    let desktop_fp = content_fingerprint(&desktop_bytes);
    let fingerprint = match icon_bytes {
        Some(_) => {
            let installed = std::fs::read(&paths.icon_target).map_err(|error| {
                RunnerError(format!(
                    "cannot verify the app icon {}: {error}",
                    paths.icon_target.display()
                ))
            })?;
            let icon_fp = content_fingerprint(&installed);
            combine_fingerprints(&[("desktop", &desktop_fp), ("icon", &icon_fp)])
        }
        None => combine_fingerprints(&[("desktop", &desktop_fp)]),
    };
    Ok(RunnerEvidence {
        fingerprint: Some(fingerprint),
        previous: None,
    })
}

/// Classifies the Linux shortcut files against an optional manifest record.
pub(crate) fn probe_linux_shortcut(
    spec: &MutationSpec,
    record: Option<&HostMutationRecord>,
    paths: &LinuxShortcutPaths,
) -> HostProbe {
    let Ok((_, _, _, _, install_icon)) = shortcut_spec(spec) else {
        return HostProbe::Absent;
    };
    let expected = linux_shortcut_content_for(spec, paths).unwrap_or_default();
    let desktop_bytes = match std::fs::read(&paths.desktop) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => {
            return if record.is_some() {
                HostProbe::Stale(String::from("cannot read the app shortcut"))
            } else {
                HostProbe::Present
            };
        }
    };
    let Some(record) = record else {
        if desktop_bytes.is_some() {
            return HostProbe::Present;
        }
        return match std::fs::metadata(&paths.icon_target) {
            Ok(_) => HostProbe::Present,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => HostProbe::Absent,
            Err(_) => HostProbe::Present,
        };
    };
    let Some(bytes) = desktop_bytes else {
        if install_icon {
            match std::fs::read(&paths.icon_target) {
                Ok(icon_bytes) => {
                    if let Some(fingerprint) = record.fingerprint.as_deref() {
                        match fingerprint_part(fingerprint, "icon") {
                            Some(expected_icon) => {
                                if content_fingerprint(&icon_bytes) != expected_icon {
                                    return HostProbe::Stale(String::from("the app icon changed"));
                                }
                            }
                            None => {
                                return HostProbe::Stale(String::from(
                                    "the app shortcut record has no icon fingerprint",
                                ));
                            }
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {
                    return HostProbe::Stale(String::from("cannot read the app icon"));
                }
            }
        }
        return HostProbe::Absent;
    };
    if bytes != expected.as_bytes() {
        return HostProbe::Stale(String::from("app shortcut entry differs"));
    }
    if let Some(fingerprint) = record.fingerprint.as_deref() {
        let desktop_fp = content_fingerprint(&bytes);
        match fingerprint_part(fingerprint, "desktop") {
            Some(expected_desktop) if expected_desktop == desktop_fp => {}
            _ => return HostProbe::Stale(String::from("app shortcut entry differs")),
        }
        if install_icon {
            let icon_bytes = match std::fs::read(&paths.icon_target) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return HostProbe::Stale(String::from("the app icon is missing"));
                }
                Err(_) => {
                    return HostProbe::Stale(String::from("cannot read the app icon"));
                }
            };
            match fingerprint_part(fingerprint, "icon") {
                Some(expected_icon) if expected_icon == content_fingerprint(&icon_bytes) => {}
                _ => return HostProbe::Stale(String::from("the app icon changed")),
            }
        }
    }
    HostProbe::Owned
}

/// Removes the Linux shortcut files that still match the record.
///
/// Ownership of every existing file is verified before anything is
/// deleted, so a stale record never leaves half of the mutation removed.
pub(crate) fn revert_linux_shortcut(
    spec: &MutationSpec,
    record: Option<&HostMutationRecord>,
    paths: &LinuxShortcutPaths,
) -> Result<(), RunnerError> {
    let (_, _, _, icon_path, install_icon) = shortcut_spec(spec)?;
    let expected = linux_shortcut_content_for(spec, paths)
        .ok_or_else(|| RunnerError(String::from("invalid app shortcut spec")))?;
    let desktop_bytes = match std::fs::read(&paths.desktop) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(RunnerError(format!(
                "cannot read {}: {error}",
                paths.desktop.display()
            )));
        }
    };
    let desktop_owned = desktop_bytes.as_ref().is_some_and(|bytes| match record {
        Some(record) => match record.fingerprint.as_deref() {
            Some(fingerprint) => fingerprint_part(fingerprint, "desktop")
                .is_some_and(|part| content_fingerprint(bytes) == part),
            None => bytes == expected.as_bytes(),
        },
        None => bytes == expected.as_bytes(),
    });
    if record.is_some() && desktop_bytes.is_some() && !desktop_owned {
        return Err(RunnerError(String::from(
            "stale: app shortcut entry differs since it was recorded",
        )));
    }
    if record.is_none() && desktop_bytes.is_some() && !desktop_owned {
        return Ok(());
    }
    let mut icon_owned = false;
    if install_icon {
        match std::fs::read(&paths.icon_target) {
            Ok(bytes) => {
                icon_owned = match record {
                    Some(record) => match record.fingerprint.as_deref() {
                        Some(fingerprint) => fingerprint_part(fingerprint, "icon")
                            .is_some_and(|part| content_fingerprint(&bytes) == part),
                        None => false,
                    },
                    None => std::fs::read(icon_path).is_ok_and(|source| source == bytes),
                };
                if record.is_some() && !icon_owned {
                    return Err(RunnerError(String::from(
                        "stale: the app icon differs since it was recorded",
                    )));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(RunnerError(format!(
                    "cannot read {}: {error}",
                    paths.icon_target.display()
                )));
            }
        }
    }
    if desktop_owned {
        match std::fs::remove_file(&paths.desktop) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(RunnerError(format!(
                    "cannot remove {}: {error}",
                    paths.desktop.display()
                )));
            }
        }
    }
    if icon_owned {
        match std::fs::remove_file(&paths.icon_target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(RunnerError(format!(
                    "cannot remove {}: {error}",
                    paths.icon_target.display()
                )));
            }
        }
    }
    Ok(())
}

/// Removes a created shortcut and its folder when empty (best effort).
pub(crate) fn remove_windows_shortcut_file(path: &Path) -> Result<(), RunnerError> {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(RunnerError(format!(
                "cannot remove {}: {error}",
                path.display()
            )));
        }
    }
    if let Some(parent) = path.parent()
        && parent
            .file_name()
            .is_some_and(|name| name == WINDOWS_SHORTCUT_FOLDER)
    {
        let _ = std::fs::remove_dir(parent);
    }
    Ok(())
}
