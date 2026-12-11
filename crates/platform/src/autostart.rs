//! Launch-at-login registration for the portable launcher.
//!
//! The entry this module writes always starts the app with
//! `--background`, so the window opens hidden behind the tray icon:
//!
//! - Windows: a `ReimsStudio.lnk` shortcut in the per-user Startup
//!   folder (`%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup`),
//!   created through `WScript.Shell` by a bounded PowerShell invocation
//!   (the shared bounded runner in `proc`, the same pattern the other
//!   host probes use). The HKCU `Run` key is deliberately *not* used:
//!   a shortcut file under the user profile keeps the portable promise
//!   (visible, deletable, no registry footprint). Disabling removes the
//!   shortcut file.
//! - Linux: `reims-studio.desktop` under `$XDG_CONFIG_HOME/autostart`
//!   (fallback `~/.config/autostart`), written atomically (sibling
//!   temp + rename, the app `fsutil::write_atomic` semantics mirrored
//!   locally because this crate sits *below* the app). The `Exec` line
//!   follows the shipped `assets/reims-studio.desktop` template with
//!   an absolute, quoted executable path.
//! - Other platforms: unsupported; [`apply_autostart`] errors so the
//!   settings toggle can say so instead of lying.
//!
//! The string builders are pure and compiled on every platform, so the
//! Windows quoting and the Linux desktop quoting are unit-tested in
//! the Linux CI too.

use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::time::Duration;

/// How long the Windows shortcut creation may take before it is killed
/// and reported as an error. PowerShell cold start is seconds at worst.
#[cfg(windows)]
const POWERSHELL_TIMEOUT: Duration = Duration::from_secs(15);

/// Applies the launch-at-login state: `enabled` writes/refreshes the
/// entry for `exe` (working directory `workdir`), otherwise the entry
/// is removed. Re-applying the enabled state overwrites the entry, so
/// app launch self-heals a stale executable path idempotently.
///
/// # Errors
///
/// Returns a human-readable failure (unsupported platform, missing
/// `%APPDATA%`/`$HOME`, a relative executable, a failed write or a
/// failed PowerShell run); the caller surfaces it in the status line
/// and reverts its toggle.
pub fn apply_autostart(enabled: bool, exe: &Path, workdir: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_impl::apply(enabled, exe, workdir)
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::apply(enabled, exe, workdir)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (enabled, exe, workdir);
        Err(String::from(
            "launch at login is not supported on this platform",
        ))
    }
}

/// Single-quotes `value` for PowerShell: embedded single quotes are
/// doubled, the one escape a single-quoted PowerShell string has.
fn powershell_single_quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// The per-user Startup shortcut path under an `%APPDATA%` root.
#[cfg_attr(
    not(any(windows, test)),
    expect(
        dead_code,
        reason = "only the Windows backend uses it in production; compiled everywhere so tests cover it"
    )
)]
fn windows_shortcut_path(appdata: &Path) -> PathBuf {
    appdata
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("Startup")
        .join("ReimsStudio.lnk")
}

/// The PowerShell script that creates/refreshes the Startup shortcut
/// for `exe` with `--background` arguments and `workdir` as its
/// working directory. Pure: quoting is the only transformation, so
/// paths with spaces or apostrophes stay intact.
#[cfg_attr(
    not(any(windows, test)),
    expect(
        dead_code,
        reason = "only the Windows backend uses it in production; compiled everywhere so tests cover it"
    )
)]
fn windows_autostart_script(exe: &Path, workdir: &Path, shortcut: &Path) -> String {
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

/// One `Exec` token for a desktop entry: always double-quoted, with
/// the characters the desktop-entry spec reserves inside quotes
/// (`"`, `` ` ``, `$`, `\`) backslash-escaped. Newlines/carriage
/// returns (never valid in an executable path here) fold to spaces so
/// one token can never smuggle a second entry line.
#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "only the Linux backend uses it in production; compiled everywhere so tests cover it"
    )
)]
fn desktop_exec_token(value: &str) -> String {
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

/// The autostart `.desktop` content for `exe`, following the shipped
/// `assets/reims-studio.desktop` template with an absolute quoted
/// `Exec` and the `--background` flag.
#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "only the Linux backend uses it in production; compiled everywhere so tests cover it"
    )
)]
fn linux_desktop_content(exe: &Path) -> String {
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

/// `$XDG_CONFIG_HOME/autostart/reims-studio.desktop` when the XDG
/// value is absolute, else the `~/.config` fallback under `home`.
#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "only the Linux backend uses it in production; compiled everywhere so tests cover it"
    )
)]
fn linux_autostart_path(xdg_config_home: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    let base = match xdg_config_home.filter(|path| path.is_absolute()) {
        Some(path) => path.to_path_buf(),
        None => home?.join(".config"),
    };
    Some(base.join("autostart").join("reims-studio.desktop"))
}

#[cfg(windows)]
mod windows_impl {
    use super::{POWERSHELL_TIMEOUT, windows_autostart_script, windows_shortcut_path};
    use std::path::Path;

    /// Creates/refreshes (enabled) or deletes (disabled) the Startup
    /// shortcut. Creation shells out to PowerShell through the shared
    /// bounded runner; deletion is a plain file remove.
    pub(super) fn apply(enabled: bool, exe: &Path, workdir: &Path) -> Result<(), String> {
        let appdata = std::env::var_os("APPDATA")
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from)
            .ok_or_else(|| String::from("APPDATA is not set"))?;
        let shortcut = windows_shortcut_path(&appdata);
        if !enabled {
            return match std::fs::remove_file(&shortcut) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(format!(
                    "cannot remove the Startup shortcut {}: {error}",
                    shortcut.display()
                )),
            };
        }
        if !exe.is_absolute() {
            return Err(format!(
                "autostart needs an absolute executable path, got {}",
                exe.display()
            ));
        }
        if let Some(parent) = shortcut.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            return Err(format!(
                "cannot create the Startup folder {}: {error}",
                parent.display()
            ));
        }
        let script = windows_autostart_script(exe, workdir, &shortcut);
        let output = crate::proc::run_bounded_output(
            "powershell.exe",
            &["-NoProfile", "-NonInteractive", "-Command", &script],
            POWERSHELL_TIMEOUT,
        )
        .ok_or_else(|| String::from("PowerShell did not finish creating the Startup shortcut"))?;
        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stderr = stderr.trim();
            Err(if stderr.is_empty() {
                format!("PowerShell failed (exit {})", output.status)
            } else {
                format!("PowerShell failed: {stderr}")
            })
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use super::linux_autostart_path;
    use super::linux_desktop_content;
    use std::io::Write as _;
    use std::path::Path;

    /// The autostart entry path from the real environment: an absolute
    /// `XDG_CONFIG_HOME`, else `~/.config` under `$HOME`.
    fn autostart_path() -> Result<std::path::PathBuf, String> {
        let xdg = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from);
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from);
        linux_autostart_path(xdg.as_deref(), home.as_deref())
            .ok_or_else(|| String::from("neither XDG_CONFIG_HOME nor HOME is set"))
    }

    /// Atomic replace mirroring the app layer's `fsutil::write_atomic`
    /// (sibling temp, sync, rename) — this crate sits below the app,
    /// so it cannot reach that helper.
    fn write_atomic(path: &Path, contents: &[u8]) -> Result<(), String> {
        let name = path
            .file_name()
            .ok_or_else(|| String::from("autostart path has no file name"))?;
        let temporary = path.with_file_name(format!(".{}.tmp", name.to_string_lossy()));
        {
            let mut file = std::fs::File::create(&temporary)
                .map_err(|error| format!("cannot write {}: {error}", temporary.display()))?;
            file.write_all(contents)
                .and_then(|()| file.sync_all())
                .map_err(|error| format!("cannot write {}: {error}", temporary.display()))?;
        }
        std::fs::rename(&temporary, path).map_err(|error| {
            let _ = std::fs::remove_file(&temporary);
            format!("cannot install {}: {error}", path.display())
        })
    }

    /// Writes (enabled) or removes (disabled) the autostart entry.
    pub(super) fn apply(enabled: bool, exe: &Path, _workdir: &Path) -> Result<(), String> {
        let path = autostart_path()?;
        if !enabled {
            return match std::fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(format!("cannot remove {}: {error}", path.display())),
            };
        }
        if !exe.is_absolute() {
            return Err(format!(
                "autostart needs an absolute executable path, got {}",
                exe.display()
            ));
        }
        if let Some(parent) = path.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            return Err(format!(
                "cannot create the autostart folder {}: {error}",
                parent.display()
            ));
        }
        write_atomic(&path, linux_desktop_content(exe).as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        desktop_exec_token, linux_autostart_path, linux_desktop_content, powershell_single_quoted,
        windows_autostart_script, windows_shortcut_path,
    };
    use std::path::Path;

    #[test]
    fn windows_shortcut_lives_in_the_per_user_startup_folder() {
        assert_eq!(
            windows_shortcut_path(Path::new(r"C:\Users\A\AppData\Roaming")),
            Path::new(r"C:\Users\A\AppData\Roaming")
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs")
                .join("Startup")
                .join("ReimsStudio.lnk")
        );
    }

    /// Spaces and apostrophes in paths (the classic `C:\Users\O'Brien`
    /// portable folder) must survive PowerShell single-quoting.
    #[test]
    fn windows_script_quotes_spaces_and_apostrophes() {
        let script = windows_autostart_script(
            Path::new(r"C:\Users\O'Brien\Reims Studio\reims-studio.exe"),
            Path::new(r"C:\Users\O'Brien\Reims Studio"),
            Path::new(
                r"C:\Users\O'Brien\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup\ReimsStudio.lnk",
            ),
        );
        assert!(
            script.contains("TargetPath = 'C:\\Users\\O''Brien\\Reims Studio\\reims-studio.exe'"),
            "{script}"
        );
        assert!(
            script.contains("WorkingDirectory = 'C:\\Users\\O''Brien\\Reims Studio'"),
            "{script}"
        );
        assert!(script.contains("Arguments = '--background'"), "{script}");
        assert!(script.contains("WScript.Shell"), "{script}");
        assert_eq!(powershell_single_quoted("a'b"), "'a''b'");
        assert_eq!(powershell_single_quoted("plain"), "'plain'");
    }

    /// The desktop `Exec` token is always quoted; reserved characters
    /// inside it are backslash-escaped per the desktop-entry spec.
    #[test]
    fn desktop_exec_token_quotes_and_escapes() {
        assert_eq!(
            desktop_exec_token("/opt/reims-studio"),
            "\"/opt/reims-studio\""
        );
        assert_eq!(
            desktop_exec_token("/home/a b/$weird`tick/bin"),
            "\"/home/a b/\\$weird\\`tick/bin\""
        );
        assert_eq!(
            desktop_exec_token(r#"C:\quote"dir\app.exe"#),
            r#""C:\\quote\"dir\\app.exe""#
        );
        assert_eq!(desktop_exec_token("/a\nb"), "\"/a b\"");
    }

    #[test]
    fn linux_desktop_content_uses_template_and_background() {
        let content = linux_desktop_content(Path::new("/home/a b/reims-studio"));
        assert!(content.starts_with("[Desktop Entry]\n"), "{content}");
        assert!(
            content.contains("Exec=\"/home/a b/reims-studio\" --background\n"),
            "{content}"
        );
        assert!(content.contains("Name=Reims Studio\n"), "{content}");
        assert!(content.contains("Terminal=false\n"), "{content}");
    }

    /// XDG wins when absolute; a relative or missing XDG variable
    /// falls back to `~/.config`, and no home at all means no path.
    #[test]
    fn linux_autostart_path_prefers_absolute_xdg() {
        // Built from the host temp dir so "absolute" means the same on
        // the Windows dev box and the Linux CI runner.
        let xdg = std::env::temp_dir().join("xdg-test");
        let home = std::env::temp_dir().join("home-u");
        assert_eq!(
            linux_autostart_path(Some(&xdg), Some(&home)),
            Some(xdg.join("autostart").join("reims-studio.desktop"))
        );
        assert_eq!(
            linux_autostart_path(None, Some(&home)),
            Some(
                home.join(".config")
                    .join("autostart")
                    .join("reims-studio.desktop")
            )
        );
        assert_eq!(
            linux_autostart_path(Some(Path::new("relative")), Some(&home)),
            Some(
                home.join(".config")
                    .join("autostart")
                    .join("reims-studio.desktop")
            )
        );
        assert_eq!(linux_autostart_path(None, None), None);
    }
}
