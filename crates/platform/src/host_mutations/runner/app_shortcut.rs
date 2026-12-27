//! Local runner probe, apply and revert for per-application shortcuts.

use std::path::{Path, PathBuf};

use super::super::app_integration::shortcut::{
    apply_linux_shortcut, classify_windows_shortcut_probe, linux_shortcut_paths_from_env,
    parse_windows_shortcut_probe, probe_linux_shortcut, remove_windows_shortcut_file,
    revert_linux_shortcut, shortcut_live_matches, windows_shortcut_path_from_env,
    windows_shortcut_probe_script, windows_shortcut_script,
};
use super::super::commands::content_fingerprint;
use super::super::spec::MutationSpec;
use super::super::types::{HostMutationRecord, HostProbe, RunnerError, RunnerEvidence};
use super::exec;

struct ShortcutFields<'a> {
    bundle_id: &'a str,
    app_name: &'a str,
    launcher_exe: &'a Path,
    icon_path: &'a Path,
}

fn shortcut_fields(spec: &MutationSpec) -> Result<ShortcutFields<'_>, RunnerError> {
    match spec {
        MutationSpec::AppShortcut {
            bundle_id,
            app_name,
            launcher_exe,
            icon_path,
            ..
        } => Ok(ShortcutFields {
            bundle_id,
            app_name,
            launcher_exe,
            icon_path,
        }),
        _ => Err(RunnerError(String::from(
            "app shortcut operation needs an app shortcut spec",
        ))),
    }
}

fn windows_path(spec: &MutationSpec) -> Result<PathBuf, RunnerError> {
    let fields = shortcut_fields(spec)?;
    windows_shortcut_path_from_env(fields.bundle_id, fields.app_name).map_err(RunnerError)
}

/// Probes the per-application shortcut.
pub(super) fn probe(spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe {
    if cfg!(windows) {
        probe_windows(spec, record)
    } else if cfg!(target_os = "linux") {
        let Ok(paths) = linux_shortcut_paths_from_env(spec) else {
            return if record.is_some() {
                HostProbe::Stale(String::from(
                    "cannot resolve the XDG data directory for the shortcut",
                ))
            } else {
                HostProbe::Absent
            };
        };
        probe_linux_shortcut(spec, record, &paths)
    } else {
        HostProbe::Absent
    }
}

fn probe_windows(spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe {
    let Ok(fields) = shortcut_fields(spec) else {
        return HostProbe::Absent;
    };
    let Ok(path) = windows_shortcut_path_from_env(fields.bundle_id, fields.app_name) else {
        return if record.is_some() {
            HostProbe::Stale(String::from("cannot resolve the Start menu shortcut path"))
        } else {
            HostProbe::Absent
        };
    };
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return classify_windows_shortcut_probe(
                record,
                false,
                None,
                None,
                fields.launcher_exe,
                fields.bundle_id,
            );
        }
        Err(_) => {
            return if record.is_some() {
                HostProbe::Stale(String::from("cannot read the app shortcut"))
            } else {
                HostProbe::Present
            };
        }
    };
    let fingerprint = content_fingerprint(&bytes);
    if record.is_none() {
        return classify_windows_shortcut_probe(
            None,
            true,
            Some(&fingerprint),
            None,
            fields.launcher_exe,
            fields.bundle_id,
        );
    }
    if let Some(expected) = record.and_then(|record| record.fingerprint.as_deref())
        && expected != fingerprint.as_str()
    {
        return classify_windows_shortcut_probe(
            record,
            true,
            Some(&fingerprint),
            None,
            fields.launcher_exe,
            fields.bundle_id,
        );
    }
    let live = exec::run_user_powershell(&windows_shortcut_probe_script(&path))
        .filter(|output| output.status.success())
        .and_then(|output| {
            let text = String::from_utf8_lossy(&output.stdout);
            parse_windows_shortcut_probe(&text)
        });
    classify_windows_shortcut_probe(
        record,
        true,
        Some(&fingerprint),
        live.as_ref()
            .map(|(target, arguments)| (target.as_str(), arguments.as_str())),
        fields.launcher_exe,
        fields.bundle_id,
    )
}

/// Applies the per-application shortcut and returns its ownership evidence.
pub(super) fn apply(spec: &MutationSpec) -> Result<RunnerEvidence, RunnerError> {
    if cfg!(windows) {
        let fields = shortcut_fields(spec)?;
        let shortcut = windows_path(spec)?;
        if let Some(parent) = shortcut.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                RunnerError(format!(
                    "cannot create the Start menu folder {}: {error}",
                    parent.display()
                ))
            })?;
        }
        let script = windows_shortcut_script(
            fields.launcher_exe,
            fields.bundle_id,
            fields.app_name,
            fields.icon_path,
            &shortcut,
        );
        exec::run_user_powershell_checked(&script, "cannot create the Start menu shortcut")?;
        let bytes = std::fs::read(&shortcut).map_err(|error| {
            RunnerError(format!(
                "cannot verify the Start menu shortcut {}: {error}",
                shortcut.display()
            ))
        })?;
        Ok(RunnerEvidence {
            fingerprint: Some(content_fingerprint(&bytes)),
            previous: None,
        })
    } else if cfg!(target_os = "linux") {
        let paths = linux_shortcut_paths_from_env(spec).map_err(RunnerError)?;
        apply_linux_shortcut(spec, &paths)
    } else {
        Err(RunnerError(String::from(
            "application shortcuts are not supported on this platform",
        )))
    }
}

/// Reverts the per-application shortcut when it still matches ownership.
pub(super) fn revert(
    spec: &MutationSpec,
    record: Option<&HostMutationRecord>,
) -> Result<(), RunnerError> {
    if cfg!(windows) {
        revert_windows(spec, record)
    } else if cfg!(target_os = "linux") {
        let paths = linux_shortcut_paths_from_env(spec).map_err(RunnerError)?;
        revert_linux_shortcut(spec, record, &paths)
    } else {
        Err(RunnerError(String::from(
            "application shortcuts are not supported on this platform",
        )))
    }
}

fn revert_windows(
    spec: &MutationSpec,
    record: Option<&HostMutationRecord>,
) -> Result<(), RunnerError> {
    let fields = shortcut_fields(spec)?;
    let shortcut = windows_path(spec)?;
    let bytes = match std::fs::read(&shortcut) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(RunnerError(format!(
                "cannot read {}: {error}",
                shortcut.display()
            )));
        }
    };
    match record {
        Some(record) => {
            if let Some(fingerprint) = record.fingerprint.as_deref() {
                if content_fingerprint(&bytes) != fingerprint {
                    return Err(RunnerError(String::from(
                        "stale: shortcut changed since it was recorded",
                    )));
                }
            } else {
                verify_windows_shortcut_live(&shortcut, fields.bundle_id, fields.launcher_exe)?;
            }
        }
        None => {
            if !windows_shortcut_matches_live(&shortcut, fields.bundle_id, fields.launcher_exe)? {
                return Ok(());
            }
        }
    }
    remove_windows_shortcut_file(&shortcut)
}

fn verify_windows_shortcut_live(
    shortcut: &Path,
    bundle_id: &str,
    launcher_exe: &Path,
) -> Result<(), RunnerError> {
    if windows_shortcut_matches_live(shortcut, bundle_id, launcher_exe)? {
        Ok(())
    } else {
        Err(RunnerError(String::from(
            "stale: shortcut target or arguments changed since it was recorded",
        )))
    }
}

fn windows_shortcut_matches_live(
    shortcut: &Path,
    bundle_id: &str,
    launcher_exe: &Path,
) -> Result<bool, RunnerError> {
    let script = windows_shortcut_probe_script(shortcut);
    let output = exec::run_user_powershell_checked(&script, "cannot inspect the app shortcut")?;
    let text = String::from_utf8_lossy(&output.stdout);
    let Some((target, arguments)) = parse_windows_shortcut_probe(&text) else {
        return Err(RunnerError(String::from("cannot inspect the app shortcut")));
    };
    Ok(shortcut_live_matches(
        &target,
        &arguments,
        launcher_exe,
        bundle_id,
    ))
}
