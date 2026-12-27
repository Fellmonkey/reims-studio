//! Installer path validation and resolution shared by `--install-app`, the
//! `install_app` pipe request and `app install`.

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use crate::state::InstallKind;

/// Longest installer path accepted from the CLI, pipe or file association.
pub(super) const MAX_INSTALL_PATH_BYTES: usize = 4096;

/// A validated local installer file or `.app` bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostInstaller {
    /// Absolute normalized host path.
    pub(crate) path: PathBuf,
    /// Installer kind (`.dmg`, `.pkg` or `.app` bundle).
    pub(crate) kind: InstallKind,
}

/// Resolves and validates an installer path. Relative paths resolve against
/// `base`; with `base: None` the path must already be absolute.
///
/// # Errors
///
/// Returns a clear reason when the path is missing, unsafe, not a regular
/// file or `.app` directory, or has an unsupported extension.
pub(crate) fn resolve_installer_path_from(
    raw: &str,
    base: Option<&Path>,
) -> Result<HostInstaller, String> {
    if raw.is_empty() {
        return Err(String::from("installer path is empty"));
    }
    if raw.len() > MAX_INSTALL_PATH_BYTES {
        return Err(format!(
            "installer path is longer than {MAX_INSTALL_PATH_BYTES} bytes"
        ));
    }
    if raw.chars().any(char::is_control) {
        return Err(String::from("installer path contains control characters"));
    }
    let input = Path::new(raw);
    let absolute = if input.is_absolute() {
        normalize_lexically(input)
    } else if let Some(base) = base {
        normalize_lexically(&base.join(input))
    } else {
        return Err(String::from("installer path must be absolute"));
    };
    if absolute.as_os_str().is_empty() {
        return Err(String::from("installer path is empty"));
    }
    let metadata = std::fs::symlink_metadata(&absolute)
        .map_err(|error| format!("cannot read installer {}: {error}", absolute.display()))?;
    if metadata.file_type().is_symlink() {
        return Err(format!(
            "installer {} is a symbolic link",
            absolute.display()
        ));
    }
    let name = absolute
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| String::from("installer path has no usable file name"))?;
    let kind = if metadata.is_dir() {
        if name.len() <= 4 || !name.ends_with(".app") {
            return Err(String::from(
                "only .dmg and .pkg files or .app bundles can be installed",
            ));
        }
        InstallKind::App
    } else if metadata.is_file() {
        match absolute
            .extension()
            .and_then(OsStr::to_str)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("dmg") => InstallKind::Dmg,
            Some("pkg") => InstallKind::Pkg,
            _ => {
                return Err(String::from(
                    "only .dmg and .pkg files or .app bundles can be installed",
                ));
            }
        }
    } else {
        return Err(String::from(
            "the installer is not a regular file or .app bundle",
        ));
    };
    Ok(HostInstaller {
        path: absolute,
        kind,
    })
}

/// Resolves an installer path; relative paths resolve against the current
/// directory.
///
/// # Errors
///
/// Returns a clear reason when the path is missing or not installable.
pub(crate) fn resolve_installer_path(raw: &str) -> Result<HostInstaller, String> {
    let current = std::env::current_dir()
        .map_err(|error| format!("cannot resolve the current directory: {error}"))?;
    resolve_installer_path_from(raw, Some(&current))
}

/// Validates an installer path that must already be absolute (pipe requests).
///
/// # Errors
///
/// Returns a clear reason when the path is relative, missing or not
/// installable.
pub(crate) fn validate_installer_path(raw: &str) -> Result<HostInstaller, String> {
    resolve_installer_path_from(raw, None)
}

/// Removes `.`/`..` components from an absolute path without touching the
/// filesystem, so the stored/forwarded path is canonical in shape.
fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                out.push(component.as_os_str());
            }
        }
    }
    out
}

/// Resolves a relative installer argument against the current directory for
/// forwarding over the single-instance pipe (the GUI's working directory is
/// not the caller's). Non-relative paths pass through unchanged.
pub(crate) fn absolutize_install_path(raw: &str) -> String {
    let path = Path::new(raw);
    if raw.is_empty() || path.is_absolute() {
        return raw.to_owned();
    }
    let Ok(cwd) = std::env::current_dir() else {
        return raw.to_owned();
    };
    normalize_lexically(&cwd.join(path))
        .to_string_lossy()
        .into_owned()
}

/// Display name of an installer path for notices (`Foo.dmg`).
pub(crate) fn installer_display_name(path: &Path) -> String {
    path.file_name()
        .and_then(OsStr::to_str)
        .map_or_else(|| path.display().to_string(), str::to_owned)
}
