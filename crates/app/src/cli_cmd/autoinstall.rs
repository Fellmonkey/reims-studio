//! `vm autoinstall` commands: the recovery-only unattended install's
//! headless surface (`start|status|pause|resume|stop|preflight`).
//!
//! Status/stop/pause/preflight are honest without a GUI: they read the
//! worker registry when this process owns one (the pipe path inside
//! the running GUI) and otherwise the VM's checkpoint file
//! (`vms/<name>/autoinstall.json`). Start/resume are different — the
//! worker thread must live in the long-lived GUI process, so a direct
//! (GUI-less) invocation refuses instead of spawning a thread the
//! exiting CLI process would kill; the pipe request handler in the
//! reducer intercepts start/resume and calls [`pipe_spawn_outcome`]
//! inside the GUI.

use std::path::Path;

use serde_json::{Value, json};

use super::{CmdOutcome, Flags, target_vm};
use crate::autoinstall::runner::Checkpoint;

/// The status payload shared by status/stop/pause: the live registry
/// view when this process has a worker, else the checkpoint record,
/// else the idle view. `source` says which one answered.
fn status_data(root: &Path, vm_name: &str) -> Value {
    let vm_dir = root.join("vms").join(vm_name);
    let (view, source) = match crate::autoinstall::status(vm_name) {
        Some(view) => (view, "registry"),
        None => match Checkpoint::load(&crate::autoinstall::checkpoint_path(&vm_dir)) {
            Some(checkpoint) => (
                crate::autoinstall::StatusView::from_checkpoint(&checkpoint),
                "checkpoint",
            ),
            None => (crate::autoinstall::StatusView::idle(), "none"),
        },
    };
    json!({
        "vm": vm_name,
        "stage": view.stage.as_str(),
        "status": view.status.as_str(),
        "message": view.message,
        "pause_reason": view.pause_reason,
        "finish_done": view.finish_done,
        "updated_at": view.updated_at,
        "live_worker": crate::autoinstall::worker(vm_name).is_some(),
        "source": source,
    })
}

fn status_human(vm_name: &str, data: &Value) -> String {
    let mut lines = vec![format!(
        "Automatic installation for {vm_name}: {} ({})",
        data["status"].as_str().unwrap_or_default(),
        data["stage"].as_str().unwrap_or_default(),
    )];
    if let Some(message) = data["message"].as_str().filter(|text| !text.is_empty()) {
        lines.push(message.to_owned());
    }
    if let Some(reason) = data["pause_reason"].as_str() {
        lines.push(format!("Paused: {reason}"));
    }
    lines.join("\n")
}

fn status_outcome(root: &Path, vm_name: &str) -> CmdOutcome {
    let data = status_data(root, vm_name);
    let human = status_human(vm_name, &data);
    CmdOutcome::ok(data, human)
}

/// Pause/stop share one shape: act on the registry when this process
/// owns the worker (pipe-inside-GUI), otherwise say so honestly and
/// report the last checkpoint instead of pretending to stop it.
fn control_outcome(root: &Path, vm_name: &str, cancel: bool) -> CmdOutcome {
    let acted = if cancel {
        crate::autoinstall::request_cancel(vm_name)
    } else {
        crate::autoinstall::set_paused(vm_name, true)
    };
    let mut data = status_data(root, vm_name);
    if acted {
        data["paused"] = json!(!cancel);
        data["cancel_requested"] = json!(cancel);
        let human = format!(
            "Automatic installation {} for {vm_name}.",
            if cancel { "stop requested" } else { "paused" }
        );
        CmdOutcome::ok(data, human)
    } else {
        data["paused"] = json!(false);
        data["cancel_requested"] = json!(false);
        let verb = if cancel { "stop" } else { "pause" };
        CmdOutcome::fail_with(
            data,
            format!(
                "No live automatic-installation worker for {vm_name} to {verb}; \
                 start it from the running GUI (Reims Studio dashboard) first."
            ),
        )
    }
}

/// The honest GUI-less refusal for start/resume (the `focus` shape):
/// the worker must live in the GUI process, which a direct `--cli`
/// invocation is not. Through the pipe the server spawns it instead
/// (see the module docs), and it returns instantly — never blocking
/// on the install itself.
fn needs_gui_outcome(vm_name: &str, verb: &str) -> CmdOutcome {
    CmdOutcome::fail_with(
        json!({ "vm": vm_name, "started": false, "resumed": false }),
        format!(
            "vm autoinstall {verb} needs the running GUI: \
             start Reims Studio first, then run the command again \
             (or use the dashboard's Automatic installation card)."
        ),
    )
}

fn resume_outcome(root: &Path, vm_name: &str) -> CmdOutcome {
    // A gate-parked worker in this process resumes by flag alone —
    // the pipe path reaches this inside the GUI. Anything else needs
    // a respawn, which only the GUI process may own.
    let gate_paused = crate::autoinstall::worker(vm_name).is_some_and(|handle| handle.is_paused());
    if gate_paused && crate::autoinstall::set_paused(vm_name, false) {
        let data = status_data(root, vm_name);
        return CmdOutcome::ok(
            data,
            format!("Automatic installation resumed for {vm_name}."),
        );
    }
    needs_gui_outcome(vm_name, "resume")
}

/// Preflight without a GUI: the saved intent, the SLA, the attached
/// installer, the system disk and a launched VM — everything the
/// runner's own Preflight and the panel's Start gate check, read from
/// disk. `ready` is the conjunction; `problems` names each refusal.
fn preflight_outcome(root: &Path, vm_name: &str) -> CmdOutcome {
    let mut problems: Vec<String> = Vec::new();
    let config = match crate::vm::read_vm_config(root, vm_name) {
        Ok(config) => Some(config),
        Err(error) => {
            problems.push(format!("vm_toml_unreadable: {error}"));
            None
        }
    };
    let (configured, sla_accepted, guest_lang, mode, installer_attached, disk_path) = match &config
    {
        Some(config) => {
            let intent = config.autoinstall.as_ref();
            let mode = intent.map(|intent| match intent.mode {
                reims_core::contracts::AutoInstallMode::RecoveryOnly => "recovery_only",
                reims_core::contracts::AutoInstallMode::Full => "full",
            });
            (
                intent.is_some(),
                intent.is_some_and(|intent| intent.sla_accepted),
                intent.map(|intent| intent.guest_lang.clone()),
                mode,
                config.installer_attached,
                crate::disk::vm_disk_path(root, vm_name, config),
            )
        }
        None => (
            false,
            false,
            None,
            None,
            false,
            root.join("vms").join(vm_name).join("disk.qcow2"),
        ),
    };
    if !configured {
        problems.push(String::from("autoinstall_not_enabled"));
    }
    if configured && !sla_accepted {
        problems.push(String::from("sla_not_accepted"));
    }
    if mode == Some("full") {
        problems.push(String::from("mode_not_available"));
    }
    if !installer_attached {
        problems.push(String::from("installer_not_attached"));
    }
    let disk_ok = disk_path.is_file();
    if !disk_ok {
        problems.push(String::from("system_disk_missing"));
    }
    let vm_running = crate::vm::vm_is_running_for(root, vm_name);
    if !vm_running {
        problems.push(String::from("vm_not_running"));
    }
    let ready = problems.is_empty();
    let items = problems
        .iter()
        .map(|problem| format!("- {problem}"))
        .collect::<Vec<_>>()
        .join("\n");
    let data = json!({
        "vm": vm_name,
        "ready": ready,
        "configured": configured,
        "sla_accepted": sla_accepted,
        "guest_lang": guest_lang,
        "mode": mode,
        "installer_attached": installer_attached,
        "vm_running": vm_running,
        "disk_path": disk_path.to_string_lossy(),
        "problems": problems,
    });
    let human = if ready {
        format!("Automatic installation preflight for {vm_name}: ready")
    } else {
        format!("Automatic installation preflight for {vm_name}: not ready\n{items}")
    };
    if ready {
        CmdOutcome::ok(data, human)
    } else {
        CmdOutcome::fail_with(data, human)
    }
}

/// The configured GPU selection for the spawn's registration, read
/// through the same settings door `vm clone` uses: an unreadable
/// settings file is an error the caller surfaces, never a silent
/// `gpu_select = ""` (which would register the worker against no GPU).
fn read_gpu_select(root: &Path) -> Result<String, String> {
    super::settings(root).map(|settings| settings.gpu_select)
}

/// Spawns the production worker from disk facts. Called by the pipe
/// server inside the GUI process (and by tests of its refusals); the
/// spawn itself never blocks on the install.
pub(super) fn pipe_spawn_outcome(root: &Path, vm_name: &str, resume: bool) -> CmdOutcome {
    // Resume of a gate-parked worker is a flag flip, not a respawn.
    if resume
        && crate::autoinstall::worker(vm_name).is_some_and(|handle| handle.is_paused())
        && crate::autoinstall::set_paused(vm_name, false)
    {
        let mut data = status_data(root, vm_name);
        data["started"] = json!(false);
        data["resumed"] = json!(true);
        return CmdOutcome::ok(
            data,
            format!("Automatic installation resumed for {vm_name}."),
        );
    }
    let fail = |data: Value, human: String| {
        let mut data = data;
        data["started"] = json!(false);
        data["resumed"] = json!(resume);
        CmdOutcome::fail_with(data, human)
    };
    let config = match crate::vm::read_vm_config(root, vm_name) {
        Ok(config) => config,
        Err(error) => {
            return fail(
                json!({ "vm": vm_name }),
                format!("cannot read {vm_name}'s vm.toml: {error}"),
            );
        }
    };
    let Some(intent) = config.autoinstall.clone() else {
        return fail(
            json!({ "vm": vm_name, "configured": false }),
            format!(
                "automatic installation is not enabled for {vm_name} (no [autoinstall] in vm.toml)"
            ),
        );
    };
    if !intent.sla_accepted {
        return fail(
            json!({ "vm": vm_name, "configured": false, "sla_accepted": false }),
            String::from("Apple's license terms are not accepted for the automatic installation"),
        );
    }
    if !crate::vm::vm_is_running_for(root, vm_name) {
        return fail(
            json!({ "vm": vm_name, "configured": true, "vm_running": false }),
            format!("{vm_name} is not running; start the VM before the automatic installation"),
        );
    }
    let Some(engine_id) = crate::catalog::recorded_engine_id(root, vm_name) else {
        return fail(
            json!({ "vm": vm_name, "configured": true }),
            format!("no recorded engine bundle for {vm_name} to drive the automatic installation"),
        );
    };
    let gpu_select = match read_gpu_select(root) {
        Ok(gpu_select) => gpu_select,
        Err(error) => {
            return fail(
                json!({ "vm": vm_name, "configured": true }),
                format!("cannot read settings for {vm_name}'s automatic installation: {error}"),
            );
        }
    };
    let handle =
        crate::autoinstall::worker::spawn_worker(crate::autoinstall::worker::WorkerParams {
            vm_name: vm_name.to_owned(),
            vm_dir: root.join("vms").join(vm_name),
            qmp_socket: crate::autoinstall::worker::qmp_socket_for(root, vm_name),
            qemu_img: reims_engine_mgr::tool(root, &engine_id, reims_engine_mgr::Tool::QemuImg),
            disk: crate::disk::vm_disk_path(root, vm_name, &config),
            locale: crate::i18n::Locale::ENGLISH,
            config: intent,
            root: root.to_path_buf(),
            engine_id,
            gpu_select,
        });
    let view = handle.status();
    CmdOutcome::ok(
        json!({
            "vm": vm_name,
            "started": true,
            "resumed": resume,
            "stage": view.stage.as_str(),
            "status": view.status.as_str(),
        }),
        format!(
            "Automatic installation {} for {vm_name} (background worker started).",
            if resume { "resumed" } else { "started" }
        ),
    )
}

/// First-launch automation after a pipe-driven VM start: a VM whose
/// saved config carries an accepted autoinstall intent and which was
/// never started (no checkpoint file, no live worker) gets its worker
/// spawned here, in the GUI process that owns the pipe. Every later
/// state (paused, cancelled, finished) stays an explicit panel/CLI
/// action. Best-effort: `pipe_spawn_outcome` re-validates intent,
/// engine and running state and its refusals are silent here — the
/// start that triggered this already succeeded on its own merits.
pub(super) fn autostart_after_vm_start(root: &Path, vm_name: &str) {
    if crate::autoinstall::worker(vm_name).is_some() {
        return;
    }
    if crate::autoinstall::checkpoint_path(&root.join("vms").join(vm_name)).exists() {
        return;
    }
    let _ = pipe_spawn_outcome(root, vm_name, false);
}

/// The `vm autoinstall <sub>` dispatcher. `args[0]` is the subcommand
/// (the parser keeps `vm autoinstall` as the two-word path and the
/// subcommand in the trailing args).
pub(super) fn autoinstall_outcome(root: &Path, args: &[String], flags: &Flags) -> CmdOutcome {
    let vm_name = target_vm(flags);
    match args.first().map(String::as_str) {
        Some("start") => needs_gui_outcome(vm_name, "start"),
        Some("resume") => resume_outcome(root, vm_name),
        Some("status") => status_outcome(root, vm_name),
        Some("pause") => control_outcome(root, vm_name, false),
        Some("stop") => control_outcome(root, vm_name, true),
        Some("preflight") => preflight_outcome(root, vm_name),
        Some(other) => CmdOutcome::usage(format!(
            "unknown vm autoinstall subcommand: {other}\nUsage: vm autoinstall start|status|pause|resume|stop|preflight"
        )),
        None => CmdOutcome::usage(
            "vm autoinstall requires a subcommand: start|status|pause|resume|stop|preflight",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{autoinstall_outcome, read_gpu_select};
    use crate::cli_cmd::Flags;
    use reims_core::contracts::AutoInstallConfig;
    use reims_core::prelude::VmConfig;

    fn flags_for(name: &str) -> Flags {
        Flags {
            vm: Some(name.to_owned()),
            ..Flags::default()
        }
    }

    fn write_checkpoint(root: &std::path::Path, name: &str) {
        use crate::autoinstall::runner::{Checkpoint, Stage};
        let mut checkpoint = Checkpoint::new(Stage::InstallWait, "2026-12-13T10:00:00Z");
        checkpoint.message = String::from("install running");
        checkpoint.pause_reason = Some(String::from("needs_user_setup"));
        let path = crate::autoinstall::checkpoint_path(&root.join("vms").join(name));
        checkpoint.save(&path).expect("checkpoint");
    }

    #[test]
    fn autostart_after_vm_start_skips_unconfigured_and_checkpointed_vms() {
        let directory = tempfile::tempdir().expect("temp dir");
        // No vm.toml at all: the hook is a silent no-op.
        super::autostart_after_vm_start(directory.path(), "ghost-vm");
        assert!(crate::autoinstall::worker("ghost-vm").is_none());
        // A written checkpoint (any earlier run) keeps later starts
        // explicit: the hook must not spawn here either.
        write_checkpoint(directory.path(), "ckpt-vm");
        super::autostart_after_vm_start(directory.path(), "ckpt-vm");
        assert!(crate::autoinstall::worker("ckpt-vm").is_none());
    }

    #[test]
    fn status_reads_the_checkpoint_fixture_without_a_gui() {
        let directory = tempfile::tempdir().expect("temp dir");
        write_checkpoint(directory.path(), "other-vm");
        let outcome = autoinstall_outcome(
            directory.path(),
            &[String::from("status")],
            &flags_for("other-vm"),
        );
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["vm"], "other-vm");
        assert_eq!(outcome.data["stage"], "install_wait");
        assert_eq!(outcome.data["status"], "running");
        assert_eq!(outcome.data["message"], "install running");
        assert_eq!(outcome.data["pause_reason"], "needs_user_setup");
        assert_eq!(outcome.data["source"], "checkpoint");
        assert_eq!(outcome.data["live_worker"], false);
        assert!(
            outcome.human.contains("install running"),
            "{}",
            outcome.human
        );
    }

    #[test]
    fn start_and_resume_without_a_gui_are_honest_refusals() {
        let directory = tempfile::tempdir().expect("temp dir");
        for verb in ["start", "resume"] {
            let outcome = autoinstall_outcome(
                directory.path(),
                &[String::from(verb)],
                &flags_for("other-vm"),
            );
            assert_eq!(outcome.code, 1, "{verb}: {}", outcome.human);
            assert_eq!(outcome.data["started"], false, "{verb}");
            assert!(
                outcome.human.contains("running GUI"),
                "{verb}: {}",
                outcome.human
            );
        }
    }

    #[test]
    fn preflight_reports_configured_sla_and_the_stopped_vm() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let vm_dir = root.join("vms").join("other-vm");
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let mut config = VmConfig::new("other-vm");
        config.autoinstall = Some(AutoInstallConfig::recovery_only());
        std::fs::write(
            vm_dir.join("vm.toml"),
            toml::to_string(&config).expect("serialize"),
        )
        .expect("vm.toml");
        std::fs::write(vm_dir.join("disk.qcow2"), b"disk").expect("disk");

        let outcome =
            autoinstall_outcome(root, &[String::from("preflight")], &flags_for("other-vm"));
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert_eq!(outcome.data["configured"], true);
        assert_eq!(outcome.data["sla_accepted"], true);
        assert_eq!(outcome.data["guest_lang"], "en-US");
        assert_eq!(outcome.data["ready"], false);
        let problems = outcome.data["problems"]
            .as_array()
            .expect("problems")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>();
        assert!(problems.contains(&"vm_not_running"), "{problems:?}");
        assert!(!problems.contains(&"sla_not_accepted"), "{problems:?}");
        assert!(
            !problems.contains(&"installer_not_attached"),
            "{problems:?}"
        );
    }

    #[test]
    fn gpu_select_surfaces_settings_errors_instead_of_defaulting_to_empty() {
        // The spawn must never turn an unreadable settings file into
        // `gpu_select = ""`: the read is a typed error the spawn refuses
        // on (see `read_gpu_select`'s caller), while a readable file
        // without the field legitimately defaults to "".
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(root.join("settings.toml"), "schema_version = [\n")
            .expect("corrupt settings");
        assert!(
            read_gpu_select(root).is_err(),
            "a corrupt settings.toml must surface as an error, not an empty selection"
        );

        let mut settings =
            reims_core::prelude::Settings::for_host(reims_core::prelude::HostOs::current());
        settings.gpu_select = String::from("10de:2204");
        std::fs::write(
            root.join("settings.toml"),
            toml::to_string(&settings).expect("serialize settings"),
        )
        .expect("valid settings");
        assert_eq!(
            read_gpu_select(root).expect("readable settings"),
            "10de:2204"
        );

        settings.gpu_select = String::new();
        std::fs::write(
            root.join("settings.toml"),
            toml::to_string(&settings).expect("serialize settings"),
        )
        .expect("valid settings without gpu_select");
        assert_eq!(
            read_gpu_select(root).expect("readable settings"),
            "",
            "a readable file without the field is the legitimate empty default"
        );
    }

    #[test]
    fn missing_and_unknown_subcommands_are_usage_errors() {
        let directory = tempfile::tempdir().expect("temp dir");
        let missing = autoinstall_outcome(directory.path(), &[], &Flags::default());
        assert_eq!(missing.code, 2, "{}", missing.human);
        let unknown = autoinstall_outcome(
            directory.path(),
            &[String::from("bogus")],
            &Flags::default(),
        );
        assert_eq!(unknown.code, 2, "{}", unknown.human);
    }
}
