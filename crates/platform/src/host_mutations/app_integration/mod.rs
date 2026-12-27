//! Pure validation, path, content and ownership helpers for the app
//! shortcut and file-association host mutations.
//!
//! The helpers are platform-neutral so both the Windows and Linux code
//! paths stay testable on every host. Platform-specific command builders
//! live in [`shortcut`] and [`associations`].

pub(crate) mod associations;
pub(crate) mod shortcut;

use std::path::{Component, Path};

/// Maximum bundle identifier length in bytes.
pub(crate) const MAX_BUNDLE_ID_BYTES: usize = 128;
/// Maximum application display name length in bytes.
pub(crate) const MAX_APP_NAME_BYTES: usize = 200;
/// Maximum host path length stored in a mutation spec in bytes.
pub(crate) const MAX_PATH_BYTES: usize = 1024;
/// Maximum number of launcher file-install prefix arguments.
pub(crate) const MAX_INSTALL_ARGS: usize = 16;
/// Maximum length of one launcher file-install prefix argument in bytes.
pub(crate) const MAX_INSTALL_ARG_BYTES: usize = 256;
/// Maximum size of an icon copied into the Linux hicolor theme directory.
pub(crate) const MAX_ICON_BYTES: u64 = 4 * 1024 * 1024;

/// Whether `text` contains a control character (newlines, tabs, NULs, ...).
pub(crate) fn has_control_chars(text: &str) -> bool {
    text.chars().any(char::is_control)
}

/// Validates a macOS bundle identifier used as a launch target and as the
/// Linux desktop-id part: `[A-Za-z0-9._-]`, one dot, at most 128 bytes,
/// never ending in `.app`, never a traversal or hidden component.
pub(crate) fn validate_bundle_id(raw: &str) -> Result<(), String> {
    if raw.is_empty() || raw.len() > MAX_BUNDLE_ID_BYTES {
        return Err(format!(
            "bundle id must be 1..{MAX_BUNDLE_ID_BYTES} bytes, got {} bytes",
            raw.len()
        ));
    }
    if !raw
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
    {
        return Err(format!("bundle id {raw:?} contains unsupported characters"));
    }
    if raw.starts_with('.') || raw.ends_with('.') || raw.contains("..") || raw.starts_with('-') {
        return Err(format!("bundle id {raw:?} is not a valid identifier"));
    }
    let ends_with_app = raw.len() >= 4 && raw[raw.len() - 4..].eq_ignore_ascii_case(".app");
    if !raw.contains('.') || ends_with_app {
        return Err(format!(
            "bundle id {raw:?} must contain a dot and must not end with .app"
        ));
    }
    Ok(())
}

/// Validates an application display name: non-blank, at most 200 bytes and
/// no control characters (it appears in shortcut names and desktop files).
pub(crate) fn validate_app_name(raw: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(String::from("application name must not be empty"));
    }
    if raw.len() > MAX_APP_NAME_BYTES {
        return Err(format!(
            "application name must be at most {MAX_APP_NAME_BYTES} bytes"
        ));
    }
    if has_control_chars(raw) {
        return Err(String::from(
            "application name must not contain control characters",
        ));
    }
    Ok(())
}

fn validate_icon_extension(path: &Path) -> Result<(), String> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    if !matches!(extension.as_deref(), Some("png" | "ico")) {
        return Err(format!(
            "application icon must be a .png or .ico file, got {}",
            path.display()
        ));
    }
    Ok(())
}

fn validate_local_path(path: &Path, what: &str) -> Result<(), String> {
    let text = path.to_string_lossy();
    if text.is_empty() || path.as_os_str().is_empty() {
        return Err(format!("{what} must not be empty"));
    }
    if text.len() > MAX_PATH_BYTES {
        return Err(format!("{what} must be at most {MAX_PATH_BYTES} bytes"));
    }
    if has_control_chars(&text) {
        return Err(format!("{what} must not contain control characters"));
    }
    if !path.is_absolute() {
        return Err(format!(
            "{what} must be an absolute path, got {}",
            path.display()
        ));
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(format!("{what} must not contain .. components"));
    }
    Ok(())
}

fn path_looks_absolute_on_any_platform(text: &str) -> bool {
    let bytes = text.as_bytes();
    let windows_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    text.starts_with('/') || text.starts_with(r"\\") || windows_drive
}

fn validate_stored_path(path: &Path, what: &str) -> Result<(), String> {
    let text = path.to_string_lossy();
    if text.is_empty() || path.as_os_str().is_empty() {
        return Err(format!("{what} must not be empty"));
    }
    if text.len() > MAX_PATH_BYTES {
        return Err(format!("{what} must be at most {MAX_PATH_BYTES} bytes"));
    }
    if has_control_chars(&text) {
        return Err(format!("{what} must not contain control characters"));
    }
    if !path_looks_absolute_on_any_platform(&text) {
        return Err(format!(
            "{what} must be an absolute path, got {}",
            path.display()
        ));
    }
    if text.split(['/', '\\']).any(|part| part == "..") {
        return Err(format!("{what} must not contain .. components"));
    }
    Ok(())
}

fn validate_install_args(args: &[String]) -> Result<(), String> {
    if args.len() > MAX_INSTALL_ARGS {
        return Err(format!(
            "at most {MAX_INSTALL_ARGS} launcher arguments are supported"
        ));
    }
    for arg in args {
        if arg.is_empty() {
            return Err(String::from("launcher arguments must not be empty"));
        }
        if arg.len() > MAX_INSTALL_ARG_BYTES {
            return Err(format!(
                "launcher argument must be at most {MAX_INSTALL_ARG_BYTES} bytes"
            ));
        }
        if has_control_chars(arg) {
            return Err(String::from(
                "launcher arguments must not contain control characters",
            ));
        }
    }
    Ok(())
}

/// Structural checks shared by live validation and manifest decoding.
pub(crate) fn validate_app_shortcut_structural(
    bundle_id: &str,
    app_name: &str,
    icon_path: &Path,
) -> Result<(), String> {
    validate_bundle_id(bundle_id)?;
    validate_app_name(app_name)?;
    validate_icon_extension(icon_path)
}

/// Live-host validation for an application shortcut mutation.
pub(crate) fn validate_app_shortcut_local(
    bundle_id: &str,
    app_name: &str,
    launcher_exe: &Path,
    icon_path: &Path,
) -> Result<(), String> {
    validate_app_shortcut_structural(bundle_id, app_name, icon_path)?;
    validate_local_path(launcher_exe, "application launcher executable")?;
    validate_local_path(icon_path, "application icon")
}

/// Cross-platform validation for a shortcut decoded from the manifest.
pub(crate) fn validate_app_shortcut_stored(
    bundle_id: &str,
    app_name: &str,
    launcher_exe: &Path,
    icon_path: &Path,
) -> Result<(), String> {
    validate_app_shortcut_structural(bundle_id, app_name, icon_path)?;
    validate_stored_path(launcher_exe, "application launcher executable")?;
    validate_stored_path(icon_path, "application icon")
}

/// Structural checks shared by live validation and manifest decoding.
pub(crate) fn validate_associations_structural(install_args: &[String]) -> Result<(), String> {
    validate_install_args(install_args)
}

/// Live-host validation for the file-associations mutation.
pub(crate) fn validate_associations_local(
    launcher_exe: &Path,
    install_args: &[String],
) -> Result<(), String> {
    validate_associations_structural(install_args)?;
    validate_local_path(launcher_exe, "application launcher executable")
}

/// Cross-platform validation for associations decoded from the manifest.
pub(crate) fn validate_associations_stored(
    launcher_exe: &Path,
    install_args: &[String],
) -> Result<(), String> {
    validate_associations_structural(install_args)?;
    validate_stored_path(launcher_exe, "application launcher executable")
}

/// Joins `key=value` fingerprint parts with `;` for the manifest fingerprint.
pub(crate) fn combine_fingerprints(parts: &[(&str, &str)]) -> String {
    parts
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(";")
}

/// Reads one part out of a combined fingerprint.
pub(crate) fn fingerprint_part<'a>(combined: &'a str, key: &str) -> Option<&'a str> {
    combined.split(';').find_map(|item| {
        let (name, value) = item.split_once('=')?;
        (name == key).then_some(value)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_ids_follow_the_launch_target_rules() {
        for valid in [
            "com.apple.Safari",
            "com.example.My-App",
            "com.example_app.v2",
        ] {
            assert_eq!(validate_bundle_id(valid), Ok(()), "{valid}");
        }
        for invalid in [
            "",
            "safari",
            ".com.apple.Safari",
            "com.apple.Safari.",
            "com..apple.Safari",
            "-com.apple.Safari",
            "com.apple.Safari.app",
            "com.apple.Safari/../../x",
            "com.apple.Safari\n",
            "com.apple.Safari;rm",
            "com.apple.Safari$(id)",
            "com.apple.微信",
        ] {
            assert!(validate_bundle_id(invalid).is_err(), "{invalid:?}");
        }
        let long = format!("com.{}.app", "a".repeat(130));
        assert!(validate_bundle_id(&long).is_err());
    }

    #[test]
    fn app_names_and_arguments_reject_controls_and_blanks() {
        assert_eq!(validate_app_name("Safari"), Ok(()));
        assert_eq!(validate_app_name("  Safari Pro  "), Ok(()));
        for invalid in ["", "   ", "Bad\nName", "Bad\tName", "Bad\0Name"] {
            assert!(validate_app_name(invalid).is_err(), "{invalid:?}");
        }
        assert!(validate_app_name(&"a".repeat(MAX_APP_NAME_BYTES + 1)).is_err());

        assert_eq!(validate_install_args(&[]), Ok(()));
        assert_eq!(
            validate_install_args(&[String::from("--install-app")]),
            Ok(())
        );
        assert!(validate_install_args(&[String::new()]).is_err());
        assert!(validate_install_args(&[String::from("--bad\n")]).is_err());
        assert!(validate_install_args(&[String::from("--bad\0")]).is_err());
        assert!(validate_install_args(&vec![String::from("--x"); MAX_INSTALL_ARGS + 1]).is_err());
        assert!(validate_install_args(&["x".repeat(MAX_INSTALL_ARG_BYTES + 1)]).is_err());
    }

    #[test]
    fn stored_paths_accept_both_platform_shapes_and_reject_traversal() {
        for valid in [
            r"C:\Users\A\Reims Studio\reims-studio.exe",
            "/home/a/Reims Studio/reims-studio",
            r"\\server\share\reims-studio.exe",
        ] {
            assert_eq!(
                validate_stored_path(Path::new(valid), "path"),
                Ok(()),
                "{valid}"
            );
        }
        for invalid in [
            "",
            "relative/path",
            "./reims-studio",
            "../reims-studio",
            r"C:\Users\..\evil.exe",
            "/home/../evil",
            "C:no-root",
            "/home/a\nevil",
        ] {
            assert!(
                validate_stored_path(Path::new(invalid), "path").is_err(),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn local_paths_must_be_absolute_without_parent_components() {
        let absolute = std::env::temp_dir().join("reims-studio");
        assert_eq!(validate_local_path(&absolute, "path"), Ok(()));
        assert!(validate_local_path(Path::new("relative/bin"), "path").is_err());
        assert!(validate_local_path(Path::new(""), "path").is_err());
        let traversal = absolute.join("..").join("evil");
        assert!(validate_local_path(&traversal, "path").is_err());
        let control = absolute.join("bad\nname");
        assert!(validate_local_path(&control, "path").is_err());
    }

    #[test]
    fn combined_fingerprints_round_trip_parts() {
        let combined = combine_fingerprints(&[("desktop", "aa"), ("icon", "bb")]);
        assert_eq!(combined, "desktop=aa;icon=bb");
        assert_eq!(fingerprint_part(&combined, "desktop"), Some("aa"));
        assert_eq!(fingerprint_part(&combined, "icon"), Some("bb"));
        assert_eq!(fingerprint_part(&combined, "missing"), None);
        assert_eq!(fingerprint_part("bad", "desktop"), None);
    }
}
