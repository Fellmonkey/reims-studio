//! Local runner probe, apply and revert for file associations.

use super::super::app_integration::associations::{
    AssociationFilesProbe, AssociationKind, DMG_HANDLER_DESKTOP, PKG_HANDLER_DESKTOP,
    UPDATE_MIME_DATABASE_PROGRAM, XDG_MIME_PROGRAM, apply_linux_association_files,
    classify_linux_defaults, classify_windows_associations_owned,
    classify_windows_associations_unowned, expected_windows_associations_state,
    linux_association_paths_from_env, parse_windows_associations_state,
    probe_linux_association_files, revert_linux_association_files,
    windows_associations_apply_script, windows_associations_probe_script,
    windows_associations_revert_script, xdg_mime_default_args, xdg_mime_query_args,
};
use super::super::commands::content_fingerprint;
use super::super::spec::MutationSpec;
use super::super::types::{HostMutationRecord, HostProbe, RunnerError, RunnerEvidence};
use super::exec;

/// Probes the file-association state.
pub(super) fn probe(spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe {
    if cfg!(windows) {
        probe_windows(spec, record)
    } else if cfg!(target_os = "linux") {
        probe_linux(spec, record)
    } else {
        HostProbe::Absent
    }
}

fn probe_windows(spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe {
    let Some(output) = exec::run_user_powershell(&windows_associations_probe_script()) else {
        return HostProbe::Stale(String::from("cannot inspect file associations"));
    };
    if !output.status.success() {
        return HostProbe::Stale(String::from("cannot inspect file associations"));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let state = parse_windows_associations_state(&text);
    match record {
        Some(_) => {
            let expected = expected_windows_associations_state(spec);
            classify_windows_associations_owned(&state, &expected)
        }
        None => classify_windows_associations_unowned(&state),
    }
}

fn probe_linux(spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe {
    let Ok(paths) = linux_association_paths_from_env() else {
        return HostProbe::Stale(String::from("neither XDG_DATA_HOME nor HOME is set"));
    };
    let files = probe_linux_association_files(spec, record, &paths);
    match &files {
        AssociationFilesProbe::Present if record.is_none() => return HostProbe::Present,
        AssociationFilesProbe::Changed(reason) => return HostProbe::Stale(reason.clone()),
        AssociationFilesProbe::Absent if record.is_some() => return HostProbe::Absent,
        _ => {}
    }
    let defaults = query_linux_defaults();
    classify_linux_defaults(record, files, defaults)
}

fn query_linux_defaults() -> Result<(String, String), String> {
    let query = |kind: AssociationKind| -> Result<String, String> {
        let args = xdg_mime_query_args(kind);
        let output =
            exec::run_user_command(XDG_MIME_PROGRAM, &args, "cannot query default handlers")
                .map_err(|error| error.0)?;
        if !output.status.success() {
            return Err(format!(
                "cannot query the default handler for {}",
                kind.mime()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    Ok((
        query(AssociationKind::DiskImage)?,
        query(AssociationKind::Package)?,
    ))
}

fn run_checked_tool(program: &str, args: &[&str], what: &str) -> Result<(), RunnerError> {
    let output = exec::run_user_command(program, args, what)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(RunnerError(format!(
            "{what}: {}",
            exec::output_detail(&output)
        )))
    }
}

/// Applies the file associations and returns their ownership evidence.
pub(super) fn apply(spec: &MutationSpec) -> Result<RunnerEvidence, RunnerError> {
    if cfg!(windows) {
        let expected = expected_windows_associations_state(spec);
        let script = windows_associations_apply_script(spec);
        exec::run_user_powershell_checked(&script, "cannot register file associations")?;
        let output = exec::run_user_powershell_checked(
            &windows_associations_probe_script(),
            "cannot verify file associations",
        )?;
        let text = String::from_utf8_lossy(&output.stdout);
        let state = parse_windows_associations_state(&text);
        if state != expected {
            return Err(RunnerError(String::from(
                "file associations did not verify after apply",
            )));
        }
        Ok(RunnerEvidence {
            fingerprint: Some(content_fingerprint(expected.canonical_text().as_bytes())),
            previous: None,
        })
    } else if cfg!(target_os = "linux") {
        let paths = linux_association_paths_from_env().map_err(RunnerError)?;
        let evidence = apply_linux_association_files(spec, &paths)?;
        let mime_dir = paths.mime_dir.to_string_lossy().into_owned();
        run_checked_tool(
            UPDATE_MIME_DATABASE_PROGRAM,
            &[&mime_dir],
            "cannot update the MIME database",
        )?;
        for kind in [AssociationKind::DiskImage, AssociationKind::Package] {
            let args = xdg_mime_default_args(kind);
            run_checked_tool(
                XDG_MIME_PROGRAM,
                &args,
                "cannot register the default handler",
            )?;
        }
        let (dmg, pkg) = query_linux_defaults().map_err(RunnerError)?;
        if dmg != DMG_HANDLER_DESKTOP || pkg != PKG_HANDLER_DESKTOP {
            return Err(RunnerError(String::from(
                "file associations did not register as default handlers",
            )));
        }
        Ok(evidence)
    } else {
        Err(RunnerError(String::from(
            "file associations are not supported on this platform",
        )))
    }
}

/// Reverts the file associations when they still match ownership.
pub(super) fn revert(
    spec: &MutationSpec,
    record: Option<&HostMutationRecord>,
) -> Result<(), RunnerError> {
    if cfg!(windows) {
        let script = windows_associations_revert_script(spec);
        exec::run_user_powershell_checked(&script, "cannot remove file associations")?;
        Ok(())
    } else if cfg!(target_os = "linux") {
        let paths = linux_association_paths_from_env().map_err(RunnerError)?;
        revert_linux_association_files(spec, record, &paths)?;
        let mime_dir = paths.mime_dir.to_string_lossy().into_owned();
        if let Ok(output) = exec::run_user_command(
            UPDATE_MIME_DATABASE_PROGRAM,
            &[&mime_dir],
            "cannot update the MIME database",
        ) {
            let _ = output;
        }
        Ok(())
    } else {
        Err(RunnerError(String::from(
            "file associations are not supported on this platform",
        )))
    }
}
