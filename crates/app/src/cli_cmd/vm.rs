use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use reims_core::prelude::{EngineManifest, load_toml};
use reims_engine_mgr::{engine_dir, vm_dir};
use serde_json::{Value, json};

use super::{CmdOutcome, Flags, resolve_engine, settings, vm_config};

/// Pid from the pidfile plus process-creation uptime, when QEMU lives.
fn live_pid(root: &Path) -> Option<(u32, Option<u64>)> {
    let dir = crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM);
    let pid: u32 = std::fs::read_to_string(dir.join("qemu.pid"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    if !reims_platform::qemu_process_is_alive(pid) {
        return None;
    }
    let created = reims_platform::process_created_at(pid);
    let uptime = created.and_then(|created| {
        std::time::SystemTime::now()
            .duration_since(created)
            .ok()
            .map(|elapsed| elapsed.as_secs())
    });
    Some((pid, uptime))
}

pub(super) fn vm_status_outcome(root: &Path) -> CmdOutcome {
    let live = live_pid(root);
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM);
    let suspended = crate::suspend::read_suspend_info(&ctl_dir);
    let qmp_status = live.as_ref().and_then(|_| qmp_query_status(root));
    let data = json!({
        "launched": live.is_some(),
        "pid": live.as_ref().map(|(pid, _)| *pid),
        "uptime_secs": live.as_ref().and_then(|(_, uptime)| *uptime),
        "suspended": suspended.is_some(),
        "suspend_info": suspended.as_ref().map(|info| json!({
            "ram_mib": info.ram_mib,
            "vcpus": info.vcpus,
            "resolution": info.resolution,
            "vmstate_size": info.vmstate_size,
            "created_at_unix": info.created_at_unix,
        })),
        "qmp_status": qmp_status,
    });
    let human = if let Some((pid, uptime)) = live {
        format!(
            "running (pid {pid}{}){}",
            uptime.map_or_else(String::new, |secs| format!(", uptime {secs}s")),
            qmp_status.map_or_else(String::new, |status| format!(", QMP {status}")),
        )
    } else if suspended.is_some() {
        String::from("suspended (saved state on disk; use vm resume)")
    } else {
        String::from("stopped")
    };
    CmdOutcome::ok(data, human)
}

fn qmp_query_status(root: &Path) -> Option<String> {
    let socket = crate::actions::ctl::qmp_socket_path(root, reims_engine_mgr::DEFAULT_VM);
    let mut reader = crate::qmp::connect_unix(&socket, std::time::Duration::from_secs(2)).ok()?;
    // `execute_command` returns the `return` payload and turns an error reply
    // into `Err`, so a rejected query surfaces here as an unavailable status
    // (`None`, which `vm_status_outcome` omits) instead of being read as data.
    let status = crate::qmp::execute_command(&mut reader, "query-status", None).ok()?;
    status
        .get("status")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn ctl_client(root: &Path) -> Result<crate::actions::CtlClient, String> {
    let settings = settings(root)?;
    let engine_id = resolve_engine(root, settings.channel).ok_or_else(|| {
        String::from("no engine selected: open the GUI once or install an engine")
    })?;
    Ok(crate::actions::CtlClient::at(root.to_path_buf(), engine_id))
}

pub(super) fn vm_start_outcome(root: &Path) -> CmdOutcome {
    let settings = match settings(root) {
        Ok(settings) => settings,
        Err(error) => return CmdOutcome::fail(error),
    };
    let Some(engine_id) = resolve_engine(root, settings.channel) else {
        return CmdOutcome::fail("no engine selected: open the GUI once or install an engine");
    };
    let job = crate::VmStartJob {
        root: root.to_path_buf(),
        name: String::from(reims_engine_mgr::DEFAULT_VM),
        engine_id,
        installer_kind: crate::InstallerKind::Online,
        gpu_select: settings.gpu_select.clone(),
        register: false,
    };
    match crate::start_vm_sync(&job) {
        Ok(_) => CmdOutcome::ok(json!({ "started": true }), String::from("VM started.")),
        Err(error) => CmdOutcome::fail(error),
    }
}

pub(super) fn vm_stop_outcome(root: &Path, force: bool) -> CmdOutcome {
    if force {
        return vm_force_stop_outcome(root);
    }
    let client = match ctl_client(root) {
        Ok(client) => client,
        Err(error) => return CmdOutcome::fail(error),
    };
    match client.stop(reims_engine_mgr::DEFAULT_VM) {
        Ok(_) => CmdOutcome::ok(json!({ "stopped": true }), String::from("VM stopped.")),
        Err(error) => CmdOutcome::fail(format!("{error}")),
    }
}

/// `vm force-stop` (and `vm stop --force`): power off at once, no graceful
/// ACPI wait. A suspended VM has no process to force off, and a stopped VM
/// nothing to stop — both refuse with their reason in the fail data.
pub(super) fn vm_force_stop_outcome(root: &Path) -> CmdOutcome {
    let name = reims_engine_mgr::DEFAULT_VM;
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, name);
    let suspended = live_pid(root).is_none() && crate::suspend::has_suspend_state(&ctl_dir);
    if suspended {
        let message = String::from(
            "VM is suspended; force-stop needs a running VM (resume it first, or discard the snapshot)",
        );
        return CmdOutcome::fail_with(
            json!({ "error": message, "suspended": true, "stopped": false }),
            message,
        );
    }
    if live_pid(root).is_none() {
        let message = String::from("VM is not running");
        return CmdOutcome::fail_with(json!({ "error": message, "stopped": false }), message);
    }
    let client = match ctl_client(root) {
        Ok(client) => client,
        Err(error) => return CmdOutcome::fail(error),
    };
    match client.stop_force(name) {
        Ok(_) => CmdOutcome::ok(
            json!({ "stopped": true, "forced": true }),
            String::from("VM force-stopped."),
        ),
        Err(error) => CmdOutcome::fail(format!("{error}")),
    }
}

/// `vm restart`: stop the running VM (when running), then start it again.
/// A start failure after a successful stop reports `stopped: true` so a
/// caller can tell "still running, untouched" from "now off".
pub(super) fn vm_restart_outcome(root: &Path) -> CmdOutcome {
    let settings = match settings(root) {
        Ok(settings) => settings,
        Err(error) => return CmdOutcome::fail(error),
    };
    let Some(engine_id) = resolve_engine(root, settings.channel) else {
        return CmdOutcome::fail("no engine selected: open the GUI once or install an engine");
    };
    let job = crate::VmRestartJob {
        start: crate::VmStartJob {
            root: root.to_path_buf(),
            name: String::from(reims_engine_mgr::DEFAULT_VM),
            engine_id,
            installer_kind: crate::InstallerKind::Online,
            gpu_select: settings.gpu_select.clone(),
            register: false,
        },
    };
    match crate::restart_vm_sync(&job) {
        Ok(outcome) => CmdOutcome::ok(
            json!({
                "restarted": true,
                "was_running": outcome.was_running,
                "stopped": outcome.stopped,
                "started": true,
            }),
            if outcome.was_running {
                String::from("VM restarted.")
            } else {
                String::from("VM started.")
            },
        ),
        Err(error) => CmdOutcome::fail_with(
            json!({
                "error": error.message,
                "restarted": false,
                "was_running": error.was_running,
                "stopped": error.stopped,
                "started": false,
                "suspended": error.suspended,
            }),
            error.message,
        ),
    }
}

/// `vm delete`: drop the VM's registration and (unless `--keep-files`) its
/// `vms/<name>` folder. Destructive, so it needs `--yes` before anything
/// is touched; the engine is optional — without one the manual cleanup
/// alone runs.
pub(super) fn vm_delete_outcome(root: &Path, flags: &Flags) -> CmdOutcome {
    if !flags.yes {
        return CmdOutcome::usage("vm delete is destructive; pass --yes to confirm");
    }
    let settings = match settings(root) {
        Ok(settings) => settings,
        Err(error) => return CmdOutcome::fail(error),
    };
    let engine_id = resolve_engine(root, settings.channel);
    let name = reims_engine_mgr::DEFAULT_VM;
    match crate::delete_vm_sync(root, name, engine_id.as_deref(), flags.keep_files) {
        Ok(outcome) => {
            let human = if outcome.existed {
                if outcome.keep_files {
                    format!("VM {name} deleted; its files were kept.")
                } else {
                    format!("VM {name} deleted.")
                }
            } else {
                format!("No VM named {name} to delete.")
            };
            CmdOutcome::ok(
                json!({
                    "deleted": true,
                    "existed": outcome.existed,
                    "keep_files": outcome.keep_files,
                    "name": outcome.name,
                    "registration_removed": outcome.registration_removed,
                    "vm_dir_removed": outcome.vm_dir_removed,
                    "suspend_discarded": outcome.suspend_discarded,
                }),
                human,
            )
        }
        Err(crate::VmDeleteError::Running) => {
            let message = String::from("VM is running; stop it before deleting");
            CmdOutcome::fail_with(
                json!({
                    "error": message,
                    "deleted": false,
                    "running": true,
                    "name": name,
                }),
                message,
            )
        }
        Err(crate::VmDeleteError::Failed(message)) => CmdOutcome::fail_with(
            json!({ "error": message, "deleted": false, "name": name }),
            message,
        ),
    }
}

/// The sealed-pair expectation for suspend/resume, from the stored config.
fn expectation(root: &Path) -> Result<crate::suspend::SuspendExpectation, String> {
    let config = vm_config(root)?;
    let settings = settings(root)?;
    let engine_id = resolve_engine(root, settings.channel).unwrap_or_default();
    let qemu_revision =
        load_toml::<EngineManifest>(&engine_dir(root, &engine_id).join("manifest.json"))
            .map(|manifest| manifest.qemu_revision)
            .unwrap_or_default();
    Ok(crate::suspend::SuspendExpectation {
        vm_name: config.name.clone(),
        ram_mib: config.ram_mib,
        vcpus: config.vcpus,
        resolution: format!("{}x{}", config.resolution.width, config.resolution.height),
        graphics: format!("{:?}", config.graphics),
        disk_bus: format!("{:?}", config.disk_bus),
        engine_id,
        qemu_revision,
    })
}

pub(super) fn vm_suspend_outcome(root: &Path, _no_args: bool) -> CmdOutcome {
    let settings = match settings(root) {
        Ok(settings) => settings,
        Err(error) => return CmdOutcome::fail(error),
    };
    let Some(engine_id) = resolve_engine(root, settings.channel) else {
        return CmdOutcome::fail("no engine selected");
    };
    if !crate::engine_supports_suspend(root, &engine_id) {
        return CmdOutcome::fail(
            "this engine build does not advertise the vm-suspend capability; \
             suspend is unavailable (see runtime list)",
        );
    }
    let expected = match expectation(root) {
        Ok(expected) => expected,
        Err(error) => return CmdOutcome::fail(error),
    };
    let dir = crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM);
    let socket = crate::actions::ctl::qmp_socket_for_dir(&dir, reims_engine_mgr::DEFAULT_VM);
    let progress = Arc::new(AtomicU64::new(0));
    match crate::suspend::suspend_to_file(&socket, &dir, &expected, &progress) {
        Ok(info) => CmdOutcome::ok(
            json!({
                "suspended": true,
                "vmstate_size": info.vmstate_size,
                "created_at_unix": info.created_at_unix,
            }),
            format!("VM suspended ({} bytes saved).", info.vmstate_size),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}

pub(super) fn vm_resume_outcome(root: &Path) -> CmdOutcome {
    let settings = match settings(root) {
        Ok(settings) => settings,
        Err(error) => return CmdOutcome::fail(error),
    };
    let Some(engine_id) = resolve_engine(root, settings.channel) else {
        return CmdOutcome::fail("no engine selected");
    };
    let expected = match expectation(root) {
        Ok(expected) => expected,
        Err(error) => return CmdOutcome::fail(error),
    };
    let job = crate::VmResumeJob {
        root: root.to_path_buf(),
        name: String::from(reims_engine_mgr::DEFAULT_VM),
        engine_id,
        expected,
        progress: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        locale: crate::i18n::Locale::ENGLISH,
    };
    match crate::resume_vm_sync(&job) {
        Ok(()) => CmdOutcome::ok(
            json!({ "resumed": true }),
            String::from("VM resumed from its saved state."),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}

pub(super) fn vm_discard_suspend_outcome(root: &Path) -> CmdOutcome {
    let dir = crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM);
    match crate::suspend::remove_suspend_state(&dir) {
        Ok(()) => CmdOutcome::ok(
            json!({ "discarded": true }),
            String::from("Suspend snapshot discarded."),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}

/// `vm fullscreen`: toggle the guest window between borderless
/// fullscreen and windowed, directly against the platform window —
/// no GUI state involved, so it works headless too. Through the pipe
/// the same direct action runs in the GUI process; the GUI tick then
/// derives its applied flag from the fact check. A stopped VM (or a
/// session without a manipulable window) fails with
/// `{fullscreen: false}` instead of guessing.
pub(super) fn vm_fullscreen_outcome(root: &Path) -> CmdOutcome {
    let Some((pid, _)) = live_pid(root) else {
        let message = String::from("VM is not running");
        return CmdOutcome::fail_with(
            json!({ "fullscreen": false, "changed": false, "error": message }),
            message,
        );
    };
    // Native Wayland exposes no other clients' windows (the same rule
    // the GUI's guest-window discovery uses).
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_some() && std::env::var_os("DISPLAY").is_none() {
        let message = String::from(
            "fullscreen is unavailable in a native Wayland session: \
             guest-window options need X11 or XWayland",
        );
        return CmdOutcome::fail_with(
            json!({ "fullscreen": false, "changed": false, "error": message }),
            message,
        );
    }
    let Some(window) = reims_platform::find_guest_window(pid) else {
        let message = String::from("guest window not found");
        return CmdOutcome::fail_with(
            json!({ "fullscreen": false, "changed": false, "error": message }),
            message,
        );
    };
    let before = reims_platform::is_fullscreen(&window);
    match reims_platform::toggle_fullscreen(&window) {
        Ok(now) => CmdOutcome::ok(
            json!({ "fullscreen": now, "changed": now != before }),
            if now {
                String::from("guest window fullscreen on")
            } else {
                String::from("guest window fullscreen off")
            },
        ),
        Err(reims_platform::FullscreenError::Unsupported) => {
            let message = String::from(
                "fullscreen is unavailable on this platform/session \
                 (native Wayland has no manipulable guest window)",
            );
            CmdOutcome::fail_with(
                json!({ "fullscreen": before, "changed": false, "error": message }),
                message,
            )
        }
        Err(error) => {
            let message = error.to_string();
            CmdOutcome::fail_with(
                json!({ "fullscreen": before, "changed": false, "error": message }),
                message,
            )
        }
    }
}

pub(super) fn installer_set_outcome(root: &Path, attached: bool) -> CmdOutcome {
    let vm_dir = vm_dir(root, reims_engine_mgr::DEFAULT_VM);
    if attached && !vm_dir.join("installer.img").is_file() {
        return CmdOutcome::fail("no installer image prepared (installer.img missing)");
    }
    let mut config = match vm_config(root) {
        Ok(config) => config,
        Err(error) => return CmdOutcome::fail(error),
    };
    config.installer_attached = attached;
    if let Err(error) = crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &config) {
        return CmdOutcome::fail(format!("cannot write vm.toml: {error}"));
    }
    CmdOutcome::ok(
        json!({ "installer_attached": attached }),
        if attached {
            String::from("Installer attached for the next VM start.")
        } else {
            String::from("Installer ejected for the next VM start.")
        },
    )
}
