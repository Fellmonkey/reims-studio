use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use reims_core::prelude::{EngineManifest, load_toml};
use reims_engine_mgr::{engine_dir, vm_dir};
use serde_json::{Value, json};

use super::{CmdOutcome, Flags, resolve_engine, settings, target_vm, vm_config};

/// Pid from `name`'s pidfile plus process-creation uptime, when QEMU lives.
fn live_pid(root: &Path, name: &str) -> Option<(u32, Option<u64>)> {
    let dir = crate::actions::ctl::ctl_vm_dir(root, name);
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

pub(super) fn vm_status_outcome(root: &Path, name: &str) -> CmdOutcome {
    let live = live_pid(root, name);
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, name);
    let suspended = crate::suspend::read_suspend_info(&ctl_dir);
    let qmp_status = live.as_ref().and_then(|_| qmp_query_status(root, name));
    let data = json!({
        "name": name,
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

fn qmp_query_status(root: &Path, name: &str) -> Option<String> {
    let socket = crate::actions::ctl::qmp_socket_path(root, name);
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

/// The scanned entry for `name`, when the inventory holds it.
fn inventory_entry(root: &Path, name: &str) -> Option<crate::vm_inventory::VmEntry> {
    crate::vm_inventory::scan(root, reims_engine_mgr::DEFAULT_VM)
        .into_iter()
        .find(|entry| entry.name == name)
}

/// Engine id a `--vm` command acts through: the default VM keeps the
/// historic settings-channel resolution, any other VM uses the installed
/// bundle its own `engine.id` recorded.
fn engine_for_vm(root: &Path, name: &str) -> Result<String, String> {
    if name == reims_engine_mgr::DEFAULT_VM {
        let settings = settings(root)?;
        return resolve_engine(root, settings.channel).ok_or_else(|| {
            String::from("no engine selected: open the GUI once or install an engine")
        });
    }
    let entry =
        inventory_entry(root, name).ok_or_else(|| format!("no VM named {name} (see vm list)"))?;
    entry
        .engine
        .installed_id()
        .map(ToOwned::to_owned)
        .ok_or_else(|| format!("VM {name}'s engine bundle is not installed (see vm list)"))
}

/// `vm list`: the local inventory scan as JSON — name, status, whether the
/// contract is configured, running/suspended flags, the recorded engine
/// and any broken-config error. Runs in-process (never through the pipe):
/// it is a pure filesystem read.
pub(super) fn vm_list_outcome(root: &Path) -> CmdOutcome {
    let entries = crate::vm_inventory::scan(root, reims_engine_mgr::DEFAULT_VM);
    let mut human = String::new();
    let items: Vec<Value> = entries
        .iter()
        .map(|entry| {
            let running = entry.status.is_running();
            let suspended = matches!(entry.status, crate::vm_inventory::VmStatus::Suspended);
            let error = entry.broken_reason();
            human.push_str(&format!(
                "{}  {}{}  engine: {}\n",
                entry.name,
                entry.status.label(),
                if entry.is_active { " (active)" } else { "" },
                entry.engine.recorded_id().unwrap_or("-"),
            ));
            json!({
                "name": entry.name,
                "status": entry.status.label(),
                "configured": entry.config.is_ok() && !entry.config_name_mismatch,
                "running": running,
                "suspended": suspended,
                "engine": entry.engine.recorded_id(),
                "engine_state": entry.engine.kind_label(),
                "active": entry.is_active,
                "error": error,
            })
        })
        .collect();
    if entries.is_empty() {
        human.push_str("No VMs found under vms/.\n");
    }
    CmdOutcome::ok(
        json!({ "vms": items, "count": entries.len() }),
        format!("{} VM(s)\n{}", entries.len(), human)
            .trim_end()
            .to_owned(),
    )
}

pub(super) fn vm_start_outcome(root: &Path, flags: &Flags) -> CmdOutcome {
    let name = target_vm(flags);
    let settings = match settings(root) {
        Ok(settings) => settings,
        Err(error) => return CmdOutcome::fail(error),
    };
    let engine_id = match engine_for_vm(root, name) {
        Ok(engine_id) => engine_id,
        Err(error) => return CmdOutcome::fail(error),
    };
    // The default VM keeps its historic no-register start; any other VM
    // registers first (it may never have been registered), through the
    // same builder the Machines page uses.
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
    match crate::start_vm_sync(&job) {
        Ok(_) => CmdOutcome::ok(
            json!({ "started": true, "name": name }),
            String::from("VM started."),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}

pub(super) fn vm_stop_outcome(root: &Path, flags: &Flags) -> CmdOutcome {
    if flags.force {
        return vm_force_stop_outcome(root, flags);
    }
    let name = target_vm(flags).to_owned();
    let engine_id = match engine_for_vm(root, &name) {
        Ok(engine_id) => engine_id,
        Err(error) => return CmdOutcome::fail(error),
    };
    let client = crate::actions::CtlClient::at(root.to_path_buf(), engine_id);
    match client.stop(&name) {
        Ok(_) => CmdOutcome::ok(
            json!({ "stopped": true, "name": name }),
            String::from("VM stopped."),
        ),
        Err(error) => CmdOutcome::fail(format!("{error}")),
    }
}

/// `vm force-stop` (and `vm stop --force`): power off at once, no graceful
/// ACPI wait. A suspended VM has no process to force off, and a stopped VM
/// nothing to stop — both refuse with their reason in the fail data.
pub(super) fn vm_force_stop_outcome(root: &Path, flags: &Flags) -> CmdOutcome {
    let name = target_vm(flags);
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, name);
    let suspended = live_pid(root, name).is_none() && crate::suspend::has_suspend_state(&ctl_dir);
    if suspended {
        let message = String::from(
            "VM is suspended; force-stop needs a running VM (resume it first, or discard the snapshot)",
        );
        return CmdOutcome::fail_with(
            json!({ "error": message, "suspended": true, "stopped": false }),
            message,
        );
    }
    if live_pid(root, name).is_none() {
        let message = String::from("VM is not running");
        return CmdOutcome::fail_with(json!({ "error": message, "stopped": false }), message);
    }
    let engine_id = match engine_for_vm(root, name) {
        Ok(engine_id) => engine_id,
        Err(error) => return CmdOutcome::fail(error),
    };
    let client = crate::actions::CtlClient::at(root.to_path_buf(), engine_id);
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
pub(super) fn vm_restart_outcome(root: &Path, flags: &Flags) -> CmdOutcome {
    let name = target_vm(flags);
    let settings = match settings(root) {
        Ok(settings) => settings,
        Err(error) => return CmdOutcome::fail(error),
    };
    let engine_id = match engine_for_vm(root, name) {
        Ok(engine_id) => engine_id,
        Err(error) => return CmdOutcome::fail(error),
    };
    let start = if name == reims_engine_mgr::DEFAULT_VM {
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
    let job = crate::VmRestartJob { start };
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
    let name = target_vm(flags);
    // The default VM keeps its historic channel-engine resolution; any
    // other VM deletes through its own installed engine when it has one
    // (manual cleanup alone otherwise — the CLI path may delete the
    // active VM, unlike the GUI button).
    let engine_id = if name == reims_engine_mgr::DEFAULT_VM {
        resolve_engine(root, settings.channel)
    } else {
        inventory_entry(root, name)
            .and_then(|entry| entry.engine.installed_id().map(ToOwned::to_owned))
    };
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
    let socket = crate::actions::ctl::qmp_socket_for_dir(&dir, reims_engine_mgr::DEFAULT_VM);
    // Live-aware: a postmigrate source is quit first, a still-running
    // migration refuses the discard until it settles.
    match crate::suspend::discard_suspend_state(&socket, &dir) {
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
    let Some((pid, _)) = live_pid(root, reims_engine_mgr::DEFAULT_VM) else {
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
