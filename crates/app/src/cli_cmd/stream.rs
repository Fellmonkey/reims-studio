//! `stream` CLI commands: Stream display profile start, status, view
//! switching, pause and resume.
//!
//! The running GUI instance owns the Stream session: `stream status`, view,
//! pause and resume are answered inline by the pipe reducer, and `stream
//! start` runs its VM launch on the shared worker and attaches the engine in
//! the reducer. A direct invocation without a running instance refuses the
//! controlling subcommands (there is no engine to drive) and reports the
//! on-disk status for `stream status`.

use std::path::Path;

use serde_json::json;

use super::{CmdOutcome, Flags, settings, target_vm};
use crate::Studio;
use crate::stream_session;

/// `stream start [app_windows|mac_mode]` on the worker inside the running
/// GUI: starts a stopped VM in the Stream profile even when the saved
/// preference is Window.
pub(crate) fn stream_start_outcome(
    root: &Path,
    args: &[String],
    flags: &Flags,
    served: bool,
) -> CmdOutcome {
    if !served {
        return CmdOutcome::fail(
            "stream start needs the running launcher instance: open Reims Studio first",
        );
    }
    let view_override = match stream_session::parse_view_arg(args) {
        Ok(view) => view,
        Err(error) => return CmdOutcome::usage(error),
    };
    let name = target_vm(flags);
    if crate::vm::vm_is_running_for(root, name) {
        let message = format!(
            "VM {name} is already running; use stream view to switch views or stream status"
        );
        return CmdOutcome::fail_with(
            json!({ "error": message, "running": true, "name": name }),
            message,
        );
    }
    let dir = crate::actions::ctl::ctl_vm_dir(root, name);
    if crate::suspend::has_suspend_state(&dir) {
        let message = format!(
            "VM {name} is suspended; resume or discard the snapshot before starting in Stream"
        );
        return CmdOutcome::fail_with(
            json!({ "error": message, "suspended": true, "name": name }),
            message,
        );
    }
    let settings = match settings(root) {
        Ok(settings) => settings,
        Err(error) => return CmdOutcome::fail(error),
    };
    let engine_id = match super::vm::engine_for_vm(root, name) {
        Ok(engine_id) => engine_id,
        Err(error) => return CmdOutcome::fail(error),
    };
    let config = match crate::vm::read_vm_config(root, name) {
        Ok(config) => config,
        Err(error) => return CmdOutcome::fail(error.to_string()),
    };
    let view = view_override.unwrap_or_else(|| stream_session::initial_view(&config));
    let job = if name == reims_engine_mgr::DEFAULT_VM {
        crate::VmStartJob {
            root: root.to_path_buf(),
            name: name.to_owned(),
            engine_id,
            installer_kind: crate::InstallerKind::Online,
            gpu_select: settings.gpu_select.clone(),
            register: false,
        }
    } else {
        crate::vm_start_job_for_entry(root, name, &engine_id, &settings.gpu_select)
    };
    match crate::vm::start_vm_stream_sync(&job, view) {
        Ok(_) => CmdOutcome::ok(
            json!({
                "started": true,
                "name": name,
                "profile": "stream",
                "view": view.as_str(),
            }),
            format!("VM {name} started in Stream profile ({}).", view.as_str()),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}

/// `stream status` without a running GUI instance: reads the runtime folder
/// and the VM pidfile.
pub(crate) fn stream_status_outcome(root: &Path, flags: &Flags) -> CmdOutcome {
    let vm = target_vm(flags);
    let status = stream_session::disk_status(root, vm);
    CmdOutcome::ok(status.to_json(), status.human())
}

/// A control subcommand invoked directly without the running GUI instance.
pub(crate) fn stream_control_outcome(sub: &str, served: bool) -> CmdOutcome {
    if served {
        CmdOutcome::fail(format!(
            "stream {sub} is answered by the running launcher's reducer"
        ))
    } else {
        CmdOutcome::fail(format!(
            "stream {sub} needs the running launcher instance: open Reims Studio first"
        ))
    }
}

/// `stream status` answered inline by the running GUI instance.
pub(crate) fn status_outcome(studio: &Studio, vm: &str) -> CmdOutcome {
    let status = stream_session::status_for(studio, vm);
    CmdOutcome::ok(status.to_json(), status.human())
}

/// `stream view <app_windows|mac_mode>` answered inline.
pub(crate) fn view_outcome(studio: &mut Studio, vm: &str, args: &[String]) -> CmdOutcome {
    let view = match stream_session::parse_view_arg(args) {
        Ok(Some(view)) => view,
        Ok(None) => return CmdOutcome::usage("stream view requires app_windows or mac_mode"),
        Err(error) => return CmdOutcome::usage(error),
    };
    match stream_session::set_view(studio, vm, view) {
        Ok(status) => CmdOutcome::ok(status.to_json(), status.human()),
        Err(error) => CmdOutcome::fail_with(json!({ "error": error, "vm": vm }), error),
    }
}

/// `stream pause` answered inline.
pub(crate) fn pause_outcome(studio: &mut Studio, vm: &str) -> CmdOutcome {
    match stream_session::pause(studio, vm) {
        Ok(status) => CmdOutcome::ok(status.to_json(), status.human()),
        Err(error) => CmdOutcome::fail_with(json!({ "error": error, "vm": vm }), error),
    }
}

/// `stream resume` answered inline.
pub(crate) fn resume_outcome(studio: &mut Studio, vm: &str) -> CmdOutcome {
    match stream_session::resume(studio, vm) {
        Ok(status) => CmdOutcome::ok(status.to_json(), status.human()),
        Err(error) => CmdOutcome::fail_with(json!({ "error": error, "vm": vm }), error),
    }
}

/// `stream start` answered inline when it needs no VM launch: an active
/// session switches view (when a view was named) or reports its status, and
/// a running/suspended VM or another active session is refused clearly.
/// Returns `None` when the VM is stopped and the worker must launch it.
pub(crate) fn start_inline_outcome(
    studio: &mut Studio,
    vm: &str,
    args: &[String],
) -> Option<CmdOutcome> {
    let view_arg = match stream_session::parse_view_arg(args) {
        Ok(view) => view,
        Err(error) => return Some(CmdOutcome::usage(error)),
    };
    if studio.stream.is_active_for(vm) {
        if let Some(view) = view_arg {
            return Some(match stream_session::set_view(studio, vm, view) {
                Ok(status) => CmdOutcome::ok(status.to_json(), status.human()),
                Err(error) => CmdOutcome::fail_with(json!({ "error": error, "vm": vm }), error),
            });
        }
        return Some(status_outcome(studio, vm));
    }
    if let Some(active) = studio.stream.active_vm() {
        let message = format!(
            "another Stream session is active (VM {active}); stop it before starting one for {vm}"
        );
        return Some(CmdOutcome::fail_with(
            json!({ "error": message, "vm": vm }),
            message,
        ));
    }
    if crate::vm::vm_is_running_for(&studio.portable_root, vm) {
        let message = format!(
            "VM {vm} is already running without an active Stream session (Window profile or adopted VM); stop it and run stream start again"
        );
        return Some(CmdOutcome::fail_with(
            json!({ "error": message, "running": true, "name": vm }),
            message,
        ));
    }
    let dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, vm);
    if crate::suspend::has_suspend_state(&dir) {
        let message = format!(
            "VM {vm} is suspended; resume or discard the snapshot before starting in Stream"
        );
        return Some(CmdOutcome::fail_with(
            json!({ "error": message, "suspended": true, "name": vm }),
            message,
        ));
    }
    None
}

/// Merges the live Stream status fields into a `stream start` payload.
pub(crate) fn merge_status(outcome: &mut CmdOutcome, studio: &Studio, vm: &str) {
    let status = stream_session::status_for(studio, vm);
    let status_json = status.to_json();
    if let (Some(target), Some(source)) = (outcome.data.as_object_mut(), status_json.as_object()) {
        for (key, value) in source {
            target.insert(key.clone(), value.clone());
        }
    }
}
