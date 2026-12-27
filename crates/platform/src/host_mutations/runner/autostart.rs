//! Launch-at-login probe, apply and revert for the local runner.

use std::path::Path;

use super::super::commands::{
    autostart_path, content_fingerprint, linux_desktop_content, windows_autostart_script,
};
use super::super::spec::MutationSpec;
use super::super::types::{HostMutationRecord, HostProbe, RunnerError, RunnerEvidence};
use super::exec;

/// Probes the per-user launch-at-login entry.
pub(super) fn probe(spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe {
    let MutationSpec::Autostart { exe, .. } = spec else {
        return HostProbe::Absent;
    };
    let Ok(path) = autostart_path() else {
        return HostProbe::Absent;
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return HostProbe::Absent,
        Err(_) => {
            return if record.is_some() {
                HostProbe::Stale(String::from("cannot read the autostart entry"))
            } else {
                HostProbe::Present
            };
        }
    };
    let Some(record) = record else {
        return HostProbe::Present;
    };
    if cfg!(windows) {
        let current = content_fingerprint(&bytes);
        if record.fingerprint.as_deref() == Some(current.as_str()) {
            HostProbe::Owned
        } else {
            HostProbe::Stale(String::from("shortcut changed"))
        }
    } else {
        let expected = linux_desktop_content(exe);
        let content_matches = bytes == expected.as_bytes();
        let fingerprint_matches = record
            .fingerprint
            .as_deref()
            .is_none_or(|fingerprint| content_fingerprint(&bytes) == fingerprint);
        if content_matches && fingerprint_matches {
            HostProbe::Owned
        } else {
            HostProbe::Stale(String::from("autostart entry differs"))
        }
    }
}

/// Writes the launch-at-login entry for `exe` and returns its content fingerprint.
pub(super) fn apply(exe: &Path, workdir: &Path) -> Result<RunnerEvidence, RunnerError> {
    if cfg!(windows) {
        apply_windows(exe, workdir)
    } else if cfg!(target_os = "linux") {
        apply_linux(exe)
    } else {
        Err(RunnerError(String::from(
            "launch at login is not supported on this platform",
        )))
    }
}

fn apply_windows(exe: &Path, workdir: &Path) -> Result<RunnerEvidence, RunnerError> {
    let shortcut = autostart_path().map_err(RunnerError)?;
    if let Some(parent) = shortcut.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            RunnerError(format!(
                "cannot create the Startup folder {}: {error}",
                parent.display()
            ))
        })?;
    }
    let script = windows_autostart_script(exe, workdir, &shortcut);
    let output = exec::run_user_powershell(&script).ok_or_else(|| {
        RunnerError(String::from(
            "PowerShell did not finish creating the Startup shortcut",
        ))
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        return Err(RunnerError(if stderr.is_empty() {
            format!("PowerShell failed (exit {})", output.status)
        } else {
            format!("PowerShell failed: {stderr}")
        }));
    }
    let bytes = std::fs::read(&shortcut).map_err(|error| {
        RunnerError(format!(
            "cannot verify the Startup shortcut {}: {error}",
            shortcut.display()
        ))
    })?;
    Ok(RunnerEvidence {
        fingerprint: Some(content_fingerprint(&bytes)),
        previous: None,
    })
}

fn apply_linux(exe: &Path) -> Result<RunnerEvidence, RunnerError> {
    let path = autostart_path().map_err(RunnerError)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            RunnerError(format!(
                "cannot create the autostart folder {}: {error}",
                parent.display()
            ))
        })?;
    }
    let content = linux_desktop_content(exe);
    reims_core::fsutil::write_atomic(&path, content.as_bytes())
        .map_err(|error| RunnerError(format!("cannot install {}: {error}", path.display())))?;
    let bytes = std::fs::read(&path)
        .map_err(|error| RunnerError(format!("cannot verify {}: {error}", path.display())))?;
    Ok(RunnerEvidence {
        fingerprint: Some(content_fingerprint(&bytes)),
        previous: None,
    })
}

/// Removes the launch-at-login entry.
///
/// With a record, the current entry must still match ownership before it is
/// deleted. Without a record this is the explicit legacy disable path that
/// removes the fixed app entry unconditionally.
pub(super) fn revert(
    spec: &MutationSpec,
    record: Option<&HostMutationRecord>,
) -> Result<(), RunnerError> {
    let MutationSpec::Autostart { exe, .. } = spec else {
        return Err(RunnerError(String::from(
            "autostart revert needs an autostart spec",
        )));
    };
    let path = autostart_path().map_err(RunnerError)?;
    if let Some(record) = record {
        match std::fs::read(&path) {
            Ok(bytes) => {
                if cfg!(windows) {
                    let current = content_fingerprint(&bytes);
                    if record.fingerprint.as_deref() != Some(current.as_str()) {
                        return Err(RunnerError(String::from(
                            "stale: shortcut changed since it was recorded",
                        )));
                    }
                } else {
                    let expected = linux_desktop_content(exe);
                    let content_matches = bytes == expected.as_bytes();
                    let fingerprint_matches = record
                        .fingerprint
                        .as_deref()
                        .is_none_or(|fingerprint| content_fingerprint(&bytes) == fingerprint);
                    if !(content_matches && fingerprint_matches) {
                        return Err(RunnerError(String::from(
                            "stale: autostart entry differs since it was recorded",
                        )));
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(RunnerError(format!(
                    "cannot read {}: {error}",
                    path.display()
                )));
            }
        }
    }
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(RunnerError(format!(
            "cannot remove {}: {error}",
            path.display()
        ))),
    }
}
