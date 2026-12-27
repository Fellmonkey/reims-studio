use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use reims_core::prelude::{EngineManifest, load_json};
use reims_engine_mgr::{engine_dir, vm_dir};
use serde_json::{Value, json};

use super::{CmdOutcome, Flags, resolve_engine, settings, target_vm, vm_config_for};

/// Pid from `name`'s pidfile plus process-creation uptime, when QEMU lives.
fn live_pid(root: &Path, name: &str) -> Option<(u32, Option<u64>)> {
    let dir = crate::actions::ctl::ctl_vm_dir(root, name);
    let pid = crate::vm_inventory::pidfile_pid(&dir)?;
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
pub(super) fn engine_for_vm(root: &Path, name: &str) -> Result<String, String> {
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
    vm_start_outcome_inner(root, flags, &live_pid)
}

/// The live-process probe `vm start` refuses on: pid plus process uptime,
/// injected so the refusal is unit-testable without a real QEMU.
type LivePidProbe<'a> = dyn Fn(&Path, &str) -> Option<(u32, Option<u64>)> + 'a;

fn vm_start_outcome_inner(root: &Path, flags: &Flags, live: &LivePidProbe<'_>) -> CmdOutcome {
    let name = target_vm(flags);
    // A second start used to reach reims-ctl's lock and surface a bare
    // `os error 32`; the live pid is knowable here, so say it plainly.
    if let Some((pid, _)) = live(root, name) {
        let message = format!("VM {name} is already running (pid {pid})");
        return CmdOutcome::fail_with(
            json!({ "error": message, "running": true, "name": name }),
            message,
        );
    }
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
            let mut human = if outcome.existed {
                if outcome.keep_files {
                    format!("VM {name} deleted; its files were kept.")
                } else {
                    format!("VM {name} deleted.")
                }
            } else {
                format!("No VM named {name} to delete.")
            };
            if outcome.provision_wipe_pending {
                human.push_str(
                    " Warning: the provision image could not be wiped now \
                     (wipe pending; it is never re-attached unwiped).",
                );
            }
            CmdOutcome::ok(
                json!({
                    "deleted": true,
                    "existed": outcome.existed,
                    "keep_files": outcome.keep_files,
                    "name": outcome.name,
                    "registration_removed": outcome.registration_removed,
                    "vm_dir_removed": outcome.vm_dir_removed,
                    "suspend_discarded": outcome.suspend_discarded,
                    "provision_wiped": outcome.provision_wiped,
                    "provision_wipe_pending": outcome.provision_wipe_pending,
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
        Err(crate::VmDeleteError::BackingInUse(children)) => {
            let message = format!(
                "VM is the backing disk for cloned VM(s) {}; \
                 delete those clones before deleting this VM",
                children.join(", ")
            );
            CmdOutcome::fail_with(
                json!({
                    "error": message,
                    "deleted": false,
                    "backing_in_use": true,
                    "children": children,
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

/// `vm clone [NAME]`: clone the `--vm` target (default VM otherwise) as a
/// CoW overlay on its disk. Local-only (`dispatch` never pipes it: the
/// clone is new folders plus a registration, not a lifecycle probe of the
/// instance the GUI owns). An unsafe name — or the source's own name — is
/// a usage error (exit 2) before anything is touched.
pub(super) fn vm_clone_outcome(root: &Path, args: &[String], flags: &Flags) -> CmdOutcome {
    let source = target_vm(flags).to_owned();
    let name: Option<String> = match args {
        [] => None,
        [raw] => Some(raw.trim().to_owned()),
        _ => {
            return CmdOutcome::usage("vm clone takes at most one argument: the new VM's name");
        }
    };
    if let Some(name) = &name {
        if !reims_core::contracts::is_safe_name(name) {
            return CmdOutcome::usage(format!(
                "unsafe clone name '{name}': must be a safe single folder name"
            ));
        }
        if name.eq_ignore_ascii_case(&source) {
            return CmdOutcome::usage("clone name must differ from the source VM name");
        }
    }
    let settings = match settings(root) {
        Ok(settings) => settings,
        Err(error) => {
            return CmdOutcome::fail_with(
                json!({
                    "error": error,
                    "cloned": false,
                    "source": source,
                    "name": name,
                }),
                error,
            );
        }
    };
    match crate::clone_vm_sync(
        root,
        &source,
        name.as_deref(),
        &settings.gpu_select,
        crate::i18n::Locale::ENGLISH,
    ) {
        Ok(outcome) => CmdOutcome::ok(
            json!({
                "cloned": true,
                "source": outcome.source,
                "name": outcome.name,
                "mac": outcome.mac,
                "backing_file": outcome.backing_file,
                "virtual_bytes": outcome.virtual_bytes,
            }),
            format!(
                "Cloned {} -> {} (MAC {}, backing {}).",
                outcome.source, outcome.name, outcome.mac, outcome.backing_file
            ),
        ),
        Err(error) => {
            let message = error.to_string();
            let mut data = json!({
                "error": message,
                "cloned": false,
                "source": source,
                "name": name,
            });
            match &error {
                crate::vm_clone::VmCloneError::Refused(_) => {
                    data["refused"] = json!(true);
                }
                crate::vm_clone::VmCloneError::Failed(_) => {
                    data["failed"] = json!(true);
                }
            }
            CmdOutcome::fail_with(data, message)
        }
    }
}

/// The sealed-pair expectation for suspend/resume, from the stored config
/// of `name`. The engine is the one the caller already resolved for the VM
/// ([`engine_for_vm`]): the default VM keeps the historic settings-channel
/// resolution, any other VM uses the installed bundle its own `engine.id`
/// recorded.
fn expectation(
    root: &Path,
    name: &str,
    engine_id: &str,
) -> Result<crate::suspend::SuspendExpectation, String> {
    let config = vm_config_for(root, name)?;
    // The manifest is the JSON contract (`EngineManifest`); reading it as
    // TOML always failed and left the revision empty, which silently
    // disabled the QEMU-build guard in `validate_suspend`. A missing or
    // unparsable manifest still reads as "unknown revision" (empty), the
    // same tolerance as the GUI path: the guard only compares when both
    // sides are known.
    let qemu_revision =
        load_json::<EngineManifest>(&engine_dir(root, engine_id).join("manifest.json"))
            .map(|manifest| manifest.qemu_revision)
            .unwrap_or_default();
    Ok(crate::suspend::SuspendExpectation::from_config(
        &config,
        engine_id.to_owned(),
        qemu_revision,
    ))
}

pub(super) fn vm_suspend_outcome(root: &Path, name: &str) -> CmdOutcome {
    let engine_id = match engine_for_vm(root, name) {
        Ok(engine_id) => engine_id,
        Err(error) => return CmdOutcome::fail(error),
    };
    if !crate::engine_supports_suspend(root, &engine_id) {
        return CmdOutcome::fail(
            "this engine build does not advertise the vm-suspend capability; \
             suspend is unavailable (see runtime list)",
        );
    }
    let expected = match expectation(root, name, &engine_id) {
        Ok(expected) => expected,
        Err(error) => return CmdOutcome::fail(error),
    };
    let dir = crate::actions::ctl::ctl_vm_dir(root, name);
    let socket = crate::actions::ctl::qmp_socket_for_dir(&dir, name);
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

pub(super) fn vm_resume_outcome(root: &Path, name: &str) -> CmdOutcome {
    let engine_id = match engine_for_vm(root, name) {
        Ok(engine_id) => engine_id,
        Err(error) => return CmdOutcome::fail(error),
    };
    let expected = match expectation(root, name, &engine_id) {
        Ok(expected) => expected,
        Err(error) => return CmdOutcome::fail(error),
    };
    let job = crate::VmResumeJob {
        root: root.to_path_buf(),
        name: name.to_owned(),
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

pub(super) fn vm_discard_suspend_outcome(root: &Path, name: &str) -> CmdOutcome {
    let dir = crate::actions::ctl::ctl_vm_dir(root, name);
    let socket = crate::actions::ctl::qmp_socket_for_dir(&dir, name);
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
pub(super) fn vm_fullscreen_outcome(root: &Path, name: &str) -> CmdOutcome {
    let Some((pid, _)) = live_pid(root, name) else {
        let message = String::from("VM is not running");
        return CmdOutcome::fail_with(
            json!({ "fullscreen": false, "changed": false, "error": message }),
            message,
        );
    };
    // Native Wayland exposes no other clients' windows (the same rule
    // the GUI's guest-window discovery uses).
    #[cfg(target_os = "linux")]
    if reims_platform::guest_window_session_is_wayland_live() {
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

/// Liveness of one VM for the `vm set` guards, probed against the
/// pidfile/suspend state (the same signals `vm status` reports).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VmLiveState {
    Stopped,
    Running,
    Suspended,
}

fn probe_live_state(root: &Path, name: &str) -> VmLiveState {
    if live_pid(root, name).is_some() {
        return VmLiveState::Running;
    }
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, name);
    if crate::suspend::has_suspend_state(&ctl_dir) {
        return VmLiveState::Suspended;
    }
    VmLiveState::Stopped
}

/// `vm set`: rewrite fields of `vms/<name>/vm.toml` (and nothing else —
/// no immediate `reims-ctl set` in v1; the next start re-registers when
/// the registration is stale). A running VM refuses every field; a
/// suspended VM takes only `--resolution`, which the existing resume
/// path applies. The whole config is validated before the write, so a
/// refused mutation leaves the file byte-for-byte untouched.
pub(super) fn vm_set_outcome(root: &Path, args: &[String], flags: &Flags) -> CmdOutcome {
    vm_set_outcome_inner(root, args, flags, &probe_live_state)
}

fn vm_set_outcome_inner(
    root: &Path,
    args: &[String],
    flags: &Flags,
    probe: &dyn Fn(&Path, &str) -> VmLiveState,
) -> CmdOutcome {
    use super::create::{SET_USAGE, graphics_name, parse_set_args, resolve_name};

    let parsed = match parse_set_args(args) {
        Ok(parsed) => parsed,
        Err(error) => return CmdOutcome::usage(error),
    };
    // Neither a positional nor --vm: like every other per-VM command, the
    // default VM is the target (the usage already marks --vm optional).
    let name = match resolve_name(parsed.name.clone(), flags.vm.as_deref(), SET_USAGE) {
        Ok(name) => name,
        Err(_) if parsed.name.is_none() && flags.vm.is_none() => {
            reims_engine_mgr::DEFAULT_VM.to_owned()
        }
        Err(error) => return CmdOutcome::usage(error),
    };
    if !parsed.has_any_field() {
        return CmdOutcome::usage(format!(
            "vm set requires at least one field to change\n{SET_USAGE}"
        ));
    }
    let old = match crate::read_vm_config(root, &name) {
        Ok(config) => config,
        Err(error) => {
            let message = error.to_string();
            return CmdOutcome::fail_with(
                json!({ "error": message, "name": name, "changed": {} }),
                message,
            );
        }
    };
    match probe(root, &name) {
        VmLiveState::Running => {
            let message = String::from("VM is running; stop it before changing settings");
            return CmdOutcome::fail_with(
                json!({
                    "error": message,
                    "name": name,
                    "running": true,
                    "changed": {},
                }),
                message,
            );
        }
        VmLiveState::Suspended if parsed.has_non_resolution_field() => {
            let message = String::from(
                "VM is suspended; only --resolution may change (it applies on resume)",
            );
            return CmdOutcome::fail_with(
                json!({
                    "error": message,
                    "name": name,
                    "suspended": true,
                    "running": false,
                    "changed": {},
                }),
                message,
            );
        }
        _ => {}
    }
    let suspended = probe(root, &name) == VmLiveState::Suspended;
    let resolution_text = |r: reims_core::prelude::Resolution| format!("{}x{}", r.width, r.height);
    let mut changed = serde_json::Map::new();
    if let Some(vcpus) = parsed.cpus
        && vcpus != old.vcpus
    {
        changed.insert("vcpus".to_owned(), json!([old.vcpus, vcpus]));
    }
    if let Some(ram) = parsed.memory_mib
        && ram != old.ram_mib
    {
        changed.insert("ram_mib".to_owned(), json!([old.ram_mib, ram]));
    }
    if let Some(resolution) = parsed.resolution
        && resolution != old.resolution
    {
        changed.insert(
            "resolution".to_owned(),
            json!([resolution_text(old.resolution), resolution_text(resolution)]),
        );
    }
    if let Some(displays) = parsed.displays
        && displays != old.displays
    {
        changed.insert("displays".to_owned(), json!([old.displays, displays]));
    }
    if let Some(graphics) = parsed.graphics
        && graphics != old.graphics
    {
        changed.insert(
            "graphics".to_owned(),
            json!([graphics_name(old.graphics), graphics_name(graphics)]),
        );
    }
    if let Some(bus) = parsed.disk_bus
        && bus != old.disk_bus
    {
        changed.insert(
            "disk_bus".to_owned(),
            json!([
                super::create::disk_bus_name(old.disk_bus),
                super::create::disk_bus_name(bus)
            ]),
        );
    }
    if let Some(audio) = parsed.audio
        && audio != old.audio
    {
        changed.insert("audio".to_owned(), json!([old.audio, audio]));
    }
    let new_config = match crate::vm::apply_vm_update(root, &name, |config| {
        if let Some(vcpus) = parsed.cpus {
            config.vcpus = vcpus;
        }
        if let Some(ram) = parsed.memory_mib {
            config.ram_mib = ram;
        }
        if let Some(resolution) = parsed.resolution {
            config.resolution = resolution;
        }
        if let Some(displays) = parsed.displays {
            config.displays = displays;
        }
        if let Some(graphics) = parsed.graphics {
            config.graphics = graphics;
        }
        if let Some(bus) = parsed.disk_bus {
            config.disk_bus = bus;
        }
        if let Some(audio) = parsed.audio {
            config.audio = audio;
        }
    }) {
        Ok(config) => config,
        Err(error) => {
            // Validation refused the mutated config before any write.
            return CmdOutcome {
                code: 2,
                data: json!({ "error": error.clone(), "name": name, "changed": {} }),
                human: format!("{error}\n{SET_USAGE}"),
            };
        }
    };
    let requires_reregister = set_requires_reregister(root, &name, &new_config);
    let fields: Vec<String> = changed.keys().cloned().collect();
    CmdOutcome::ok(
        json!({
            "name": name,
            "changed": Value::Object(changed),
            "requires_reregister": requires_reregister,
            "applies_at_next_start": true,
            "suspended": suspended,
        }),
        format!(
            "VM {name} updated ({}){}; applies at the next start.",
            if fields.is_empty() {
                "no changes".to_owned()
            } else {
                fields.join(", ")
            },
            if requires_reregister {
                "; re-registration required"
            } else {
                ""
            }
        ),
    )
}

/// Whether the registration still matches the just-written config: the
/// same expectation the next start builds (`start_vm_sync`), judged
/// against the *new* values.
fn set_requires_reregister(
    root: &Path,
    name: &str,
    config: &reims_core::prelude::VmConfig,
) -> bool {
    let gpu_select = settings(root).map_or_else(|_| String::new(), |s| s.gpu_select);
    let engine_id = engine_for_vm(root, name).unwrap_or_default();
    let shape_supported =
        crate::actions::CtlClient::at(root.to_path_buf(), engine_id.clone()).shape_supported();
    let expected_resolution = reims_core::prelude::resolution_setting(
        config.resolution,
        config.lock_aspect_ratio,
        config.graphics.supports_aspect_lock(),
        shape_supported,
    );
    let expected_disk = crate::disk::vm_disk_path(root, name, config)
        .to_string_lossy()
        .into_owned();
    let network = reims_core::contracts::effective_network_config(config);
    let network_sockets = crate::actions::ctl::network_socket_paths(root, name);
    let network_fragments = crate::actions::ctl::owned_network_fragments(config, &network_sockets);
    crate::actions::ctl::ctl_registration_stale(
        root,
        name,
        &engine_id,
        &crate::actions::ctl::RegistrationExpectation {
            installer_attached: config.installer_attached,
            forwards: &config.forwards,
            graphics: config.graphics,
            expected_resolution: &expected_resolution,
            expected_displays: config.displays,
            vcpus: config.vcpus,
            ram_mib: config.ram_mib,
            audio: config.audio,
            gpu_select: &gpu_select,
            disk_controller: config.disk_bus,
            disk_cache: config.disk_cache,
            expected_disk: &expected_disk,
            usb_devices: &config.usb_devices,
            network_mode: network.mode,
            network_mgmt_mac: network.mgmt_mac.as_deref(),
            network_fragments: &network_fragments,
        },
    )
}

pub(super) fn installer_set_outcome(root: &Path, name: &str, attached: bool) -> CmdOutcome {
    let config = crate::load_vm_config(root, name);
    let installer = config.as_ref().map_or_else(
        || vm_dir(root, name).join("installer.img"),
        |config| crate::vm_paths::installer_path(root, name, config),
    );
    if attached && !installer.is_file() {
        return CmdOutcome::fail("no installer image prepared (installer.img missing)");
    }
    // Locked read-modify-write: a concurrent settings save must not lose
    // this flag (or have its fields lost by this writer's stale read).
    if let Err(error) = crate::vm::apply_vm_update(root, name, |config| {
        config.installer_attached = attached;
    }) {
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

#[cfg(test)]
mod set_tests {
    use super::{Flags, VmLiveState, vm_set_outcome_inner};
    use std::path::Path;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    /// One VM folder with a saved config on a temp root.
    fn write_vm_fixture(root: &Path) -> std::path::PathBuf {
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        let vm_dir = root.join("vms").join("test-vm");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let config = reims_core::prelude::VmConfig::new("test-vm");
        std::fs::write(
            vm_dir.join("vm.toml"),
            toml::to_string(&config).expect("serialize"),
        )
        .expect("vm.toml");
        vm_dir.join("vm.toml")
    }

    fn flags() -> Flags {
        Flags {
            vm: Some(String::from("test-vm")),
            ..Flags::default()
        }
    }

    #[test]
    fn vm_set_changes_vm_toml_and_reports_the_diff() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let toml_path = write_vm_fixture(root);

        let outcome = vm_set_outcome_inner(
            root,
            &args(&["--cpus", "8", "--memory", "16G", "--no-audio"]),
            &flags(),
            &|_, _| VmLiveState::Stopped,
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["changed"]["vcpus"][0], 4);
        assert_eq!(outcome.data["changed"]["vcpus"][1], 8);
        assert_eq!(outcome.data["changed"]["ram_mib"][1], 16384);
        assert_eq!(
            outcome.data["changed"]["audio"],
            serde_json::json!([true, false])
        );
        assert_eq!(outcome.data["applies_at_next_start"], true);
        // No registration exists in the fixture, so it is stale.
        assert_eq!(
            outcome.data["requires_reregister"], true,
            "{}",
            outcome.data
        );

        let config: reims_core::prelude::VmConfig =
            reims_core::contracts::load_toml(&toml_path).expect("vm config");
        assert_eq!(config.vcpus, 8);
        assert_eq!(config.ram_mib, 16384);
        assert!(!config.audio);
    }

    #[test]
    fn vm_set_invalid_combination_leaves_the_file_byte_identical() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let toml_path = write_vm_fixture(root);
        let before = std::fs::read(&toml_path).expect("vm.toml before");

        // Safe Mode is capped at 1080p by the contract.
        let outcome = vm_set_outcome_inner(
            root,
            &args(&["--graphics", "svga-safe", "--resolution", "2560x1440"]),
            &flags(),
            &|_, _| VmLiveState::Stopped,
        );
        assert_eq!(outcome.code, 2, "{}", outcome.human);
        assert_eq!(std::fs::read(&toml_path).expect("vm.toml after"), before);
    }

    #[test]
    fn vm_set_refuses_a_running_vm_for_every_field() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let toml_path = write_vm_fixture(root);
        let before = std::fs::read(&toml_path).expect("vm.toml before");

        let outcome = vm_set_outcome_inner(
            root,
            &args(&["--resolution", "1280x720"]),
            &flags(),
            &|_, _| VmLiveState::Running,
        );
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert_eq!(outcome.data["running"], true);
        assert_eq!(std::fs::read(&toml_path).expect("vm.toml after"), before);
    }

    #[test]
    fn vm_set_on_a_suspended_vm_takes_only_resolution() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let toml_path = write_vm_fixture(root);
        let before = std::fs::read(&toml_path).expect("vm.toml before");

        let refused = vm_set_outcome_inner(root, &args(&["--cpus", "2"]), &flags(), &|_, _| {
            VmLiveState::Suspended
        });
        assert_eq!(refused.code, 1, "{}", refused.human);
        assert_eq!(refused.data["suspended"], true);
        assert_eq!(std::fs::read(&toml_path).expect("vm.toml after"), before);

        let allowed = vm_set_outcome_inner(
            root,
            &args(&["--resolution", "1280x720"]),
            &flags(),
            &|_, _| VmLiveState::Suspended,
        );
        assert_eq!(allowed.code, 0, "{}", allowed.human);
        assert_eq!(allowed.data["suspended"], true);
        assert_eq!(
            allowed.data["changed"]["resolution"],
            serde_json::json!(["1920x1080", "1280x720"])
        );
    }

    #[test]
    fn vm_set_without_a_name_targets_the_default_vm() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        let vm_dir = root.join("vms").join(reims_engine_mgr::DEFAULT_VM);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let config = reims_core::prelude::VmConfig::new(reims_engine_mgr::DEFAULT_VM);
        std::fs::write(
            vm_dir.join("vm.toml"),
            toml::to_string(&config).expect("serialize"),
        )
        .expect("vm.toml");

        // No positional name, no --vm: the default VM is edited.
        let outcome =
            vm_set_outcome_inner(root, &args(&["--cpus", "2"]), &Flags::default(), &|_, _| {
                VmLiveState::Stopped
            });
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["name"], reims_engine_mgr::DEFAULT_VM);
        assert_eq!(outcome.data["changed"]["vcpus"], serde_json::json!([4, 2]));
    }

    #[test]
    fn starting_a_running_vm_names_the_live_pid_instead_of_a_lock_error() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let _ = write_vm_fixture(root);
        let outcome = super::vm_start_outcome_inner(root, &flags(), &|_, _| Some((4242, Some(10))));
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert!(
            outcome.human.contains("already running (pid 4242)"),
            "{}",
            outcome.human
        );
        assert_eq!(outcome.data["running"], true);
    }

    #[test]
    fn vm_set_without_fields_is_a_usage_error() {
        let directory = tempfile::tempdir().expect("temp dir");
        let outcome = vm_set_outcome_inner(directory.path(), &args(&[]), &flags(), &|_, _| {
            VmLiveState::Stopped
        });
        assert_eq!(outcome.code, 2, "{}", outcome.human);
        assert!(
            outcome.human.contains("requires at least one field"),
            "{}",
            outcome.human
        );
    }

    /// A complete `EngineManifest` JSON document carrying `qemu_revision`.
    fn manifest_json(qemu_revision: &str) -> String {
        serde_json::json!({
            "schema_version": 1,
            "abi_version": 1,
            "engine_id": "linux64-master-fake",
            "os": "linux",
            "channel": "master",
            "source_revision": "source-rev",
            "qemu_revision": qemu_revision,
            "rom_filename": "reims.rom",
            "ovmf_code_size": 1,
            "supported_macos_range": "13-15",
            "files": {},
            "guest_kexts": [],
        })
        .to_string()
    }

    /// One VM folder plus one engine bundle on a temp root.
    fn write_suspend_fixture(root: &Path) -> std::path::PathBuf {
        let config = reims_core::prelude::VmConfig::new("test-vm");
        let vm_dir = root.join("vms").join("test-vm");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        std::fs::write(
            vm_dir.join("vm.toml"),
            toml::to_string(&config).expect("serialize"),
        )
        .expect("vm.toml");
        let engine = root.join("engines").join("linux64-master-fake");
        std::fs::create_dir_all(&engine).expect("engine dir");
        engine.join("manifest.json")
    }

    /// The suspend identity must come from the JSON manifest, not a TOML
    /// read of it: the old loader always failed and left the revision
    /// empty, silently disabling the QEMU-build guard.
    #[test]
    fn suspend_expectation_reads_the_json_manifest_qemu_revision() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let manifest = write_suspend_fixture(root);
        let revision = "0123456789abcdef0123456789abcdef01234567";
        std::fs::write(&manifest, manifest_json(revision)).expect("manifest");

        let expected = super::expectation(root, "test-vm", "linux64-master-fake")
            .expect("expectation from a valid manifest");
        assert_eq!(expected.qemu_revision, revision);
        // The rest of the identity is the contract's canonical spelling,
        // shared with the GUI producer (`SuspendExpectation::from_config`).
        assert_eq!(expected.resolution, "1920x1080");
        assert_eq!(expected.graphics, "reims");
        assert_eq!(expected.disk_bus, "nvme");
        assert_eq!(expected.vm_name, "test-vm");
        // The GUI producer derives the same identity from the same
        // contract: one config, one sealed expectation, whichever entry
        // point reads it.
        let config: reims_core::prelude::VmConfig =
            reims_core::contracts::load_toml(&root.join("vms").join("test-vm").join("vm.toml"))
                .expect("vm config");
        let gui = crate::suspend::SuspendExpectation::from_config(
            &config,
            String::from("linux64-master-fake"),
            revision.to_owned(),
        );
        assert_eq!(expected, gui, "GUI and CLI identity must be equal");

        // An unreadable manifest is an unknown QEMU build, never a panic
        // or a made-up revision: the sealed-record check then skips the
        // comparison, exactly like the GUI path.
        std::fs::write(&manifest, "not a manifest").expect("garbage manifest");
        let unknown = super::expectation(root, "test-vm", "linux64-master-fake")
            .expect("expectation with an unreadable manifest");
        assert_eq!(unknown.qemu_revision, "");
    }
}
