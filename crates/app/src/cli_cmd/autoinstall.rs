//! `vm autoinstall` commands: the recovery-only unattended install's
//! headless surface (`start|status|pause|resume|stop|preflight`).
//!
//! Status/stop/pause/preflight are honest without a GUI: they read the
//! worker registry when this process owns one and otherwise the VM's
//! checkpoint file (`vms/<name>/autoinstall.json`). Start/resume run the
//! worker in this process: inside the GUI (the pipe path) the spawn is
//! non-blocking and the window owns the worker's lifetime; a direct
//! `--cli` invocation has no long-lived window, so it serves the
//! worker's install script from a loopback guest bridge on a helper
//! thread and drives the runner on the calling thread until it parks
//! (paused, finished or at Setup Assistant). The runner checkpoints, so
//! Ctrl+C or a parked run resumes from disk on the next invocation.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{CmdOutcome, Flags, target_vm};
use crate::autoinstall::runner::Checkpoint;
use crate::autoinstall::worker::WorkerParams;
use crate::autoinstall::{StatusView, WorkerHandle};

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

/// The structured refusal shared by the pipe spawn and the headless run:
/// the same fields both paths have always returned, with the verb's
/// `started`/`resumed` markers false.
fn refusal(data: Value, human: String, resume: bool) -> CmdOutcome {
    let mut data = data;
    data["started"] = json!(false);
    data["resumed"] = json!(resume);
    CmdOutcome::fail_with(data, human)
}

/// Resume of a gate-parked worker owned by this process is a flag flip,
/// not a respawn (the pipe path reaches this inside the GUI).
fn resume_gate_pause(root: &Path, vm_name: &str) -> Option<CmdOutcome> {
    let gate_paused = crate::autoinstall::worker(vm_name).is_some_and(|handle| handle.is_paused());
    (gate_paused && crate::autoinstall::set_paused(vm_name, false)).then(|| {
        let mut data = status_data(root, vm_name);
        data["started"] = json!(false);
        data["resumed"] = json!(true);
        CmdOutcome::ok(
            data,
            format!("Automatic installation resumed for {vm_name}."),
        )
    })
}

/// Everything a worker spawn needs, gathered from disk: the saved intent,
/// the accepted SLA, a launched VM and the engine that drives it. `running`
/// is injected (the caller passes the real pidfile probe) so the decision
/// is testable without a real QEMU process. `Err` carries the structured
/// refusal `data` and its human sentence.
fn gather_worker_params(
    root: &Path,
    vm_name: &str,
    running: bool,
) -> Result<WorkerParams, (Value, String)> {
    let config = match crate::vm::read_vm_config(root, vm_name) {
        Ok(config) => config,
        Err(error) => {
            return Err((
                json!({ "vm": vm_name }),
                format!("cannot read {vm_name}'s vm.toml: {error}"),
            ));
        }
    };
    let Some(intent) = config.autoinstall.clone() else {
        return Err((
            json!({ "vm": vm_name, "configured": false }),
            format!(
                "automatic installation is not enabled for {vm_name} (no [autoinstall] in vm.toml)"
            ),
        ));
    };
    if !intent.sla_accepted {
        return Err((
            json!({ "vm": vm_name, "configured": false, "sla_accepted": false }),
            String::from("Apple's license terms are not accepted for the automatic installation"),
        ));
    }
    if !running {
        return Err((
            json!({ "vm": vm_name, "configured": true, "vm_running": false }),
            format!("{vm_name} is not running; start the VM before the automatic installation"),
        ));
    }
    let Some(engine_id) = crate::catalog::recorded_engine_id(root, vm_name) else {
        return Err((
            json!({ "vm": vm_name, "configured": true }),
            format!("no recorded engine bundle for {vm_name} to drive the automatic installation"),
        ));
    };
    let gpu_select = match read_gpu_select(root) {
        Ok(gpu_select) => gpu_select,
        Err(error) => {
            return Err((
                json!({ "vm": vm_name, "configured": true }),
                format!("cannot read settings for {vm_name}'s automatic installation: {error}"),
            ));
        }
    };
    Ok(WorkerParams {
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
    })
}

/// The steps of one headless run, boxed so production and tests can fill
/// them independently: spawn the worker, serve the guest bridge, wait for
/// the worker to park.
struct HeadlessSteps<'a> {
    spawn: WorkerSpawn<'a>,
    bridge: BridgeStart<'a>,
    wait: WorkerWait<'a>,
}

/// Spawns the unattended-install worker for one VM.
type WorkerSpawn<'a> = Box<dyn Fn(WorkerParams) -> Arc<WorkerHandle> + 'a>;
/// Starts (or adopts) the guest bridge a headless run fetches from.
type BridgeStart<'a> =
    Box<dyn Fn(&Path, &str, u16) -> Result<Option<crate::bridge::HeadlessBridge>, String> + 'a>;
/// Waits for the worker to park and returns its final view.
type WorkerWait<'a> = Box<dyn FnMut(&WorkerHandle) -> StatusView + 'a>;

impl Default for HeadlessSteps<'static> {
    fn default() -> Self {
        Self {
            spawn: Box::new(crate::autoinstall::worker::spawn_worker),
            bridge: Box::new(|root, vm_name, port| {
                crate::bridge::start_headless(root, vm_name, port).map(Some)
            }),
            wait: Box::new(wait_for_rest),
        }
    }
}

/// Poll cadence while a headless worker runs.
const WAIT_POLL: Duration = Duration::from_millis(500);

/// How long a freshly spawned worker may still read Idle (the runner's first
/// transition has not landed yet) before the wait reports it as parked.
const STARTUP_BUDGET: Duration = Duration::from_secs(30);

/// What the headless wait decides from one status sample.
enum WaitStep {
    /// The worker is (or may still be) driving: poll again.
    KeepWaiting,
    /// The worker parked: return this view.
    Rest(StatusView),
}

/// The wait's decision table: Running keeps waiting; Idle is the spawn race
/// (the runner's first transition has not landed) and only counts until the
/// startup budget is spent; every other status is a park (paused at the
/// gate, paused for the user, finished, failed or stopped) and ends the run.
/// A worker thread that already exited cannot publish another status, so a
/// frozen Running (a panic) is reported as the failure it is instead of
/// being polled forever.
fn wait_step(
    seen_active: bool,
    view: &StatusView,
    waited: Duration,
    worker_finished: bool,
) -> WaitStep {
    use crate::autoinstall::RunStatus;
    if worker_finished && matches!(view.status, RunStatus::Running | RunStatus::Idle) {
        let mut view = view.clone();
        if view.status == RunStatus::Running {
            view.status = RunStatus::Failed;
            if view.message.is_empty() {
                view.message = String::from("the install worker exited without reporting a result");
            }
        }
        return WaitStep::Rest(view);
    }
    if view.status == RunStatus::Running {
        return WaitStep::KeepWaiting;
    }
    if view.status == RunStatus::Idle && !seen_active && waited < STARTUP_BUDGET {
        return WaitStep::KeepWaiting;
    }
    WaitStep::Rest(view.clone())
}

/// Drives one worker to its next park on the calling thread, so a CLI
/// process stays alive for the whole run it started.
fn wait_for_rest(handle: &WorkerHandle) -> StatusView {
    let started = Instant::now();
    let mut seen_active = false;
    loop {
        let view = handle.status();
        match wait_step(seen_active, &view, started.elapsed(), handle.is_finished()) {
            WaitStep::KeepWaiting => {
                seen_active |= view.status != crate::autoinstall::RunStatus::Idle;
                std::thread::sleep(WAIT_POLL);
            }
            WaitStep::Rest(view) => return view,
        }
    }
}

/// The loopback port the headless bridge serves on: the running VM's
/// recorded port (its guestfwd reconnects there), else the port QEMU was
/// actually started with, else the current settings port.
fn headless_bridge_port(root: &Path, vm_name: &str) -> u16 {
    headless_bridge_port_with(root, vm_name, &reims_platform::qemu_process_is_alive)
}

/// [`headless_bridge_port`] with the QEMU liveness probe injected, so the
/// recorded-port preference is testable without a real QEMU process.
fn headless_bridge_port_with(root: &Path, vm_name: &str, qemu_alive: &dyn Fn(u32) -> bool) -> u16 {
    crate::vm::recorded_runtime_bridge_port_with(
        root,
        vm_name,
        qemu_alive,
        &crate::vm::process_created_unix,
    )
    .or_else(|| start_time_bridge_port(root, vm_name))
    .unwrap_or_else(|| crate::bridge_port_for(root, vm_name))
}

/// The guest-bridge port from the running QEMU's own registration: the
/// management guestfwd chardev stamped into `extra_args` at start time. It
/// stays authoritative after `settings.toml` changes, unlike the settings
/// port the guest never reconnects to.
fn start_time_bridge_port(root: &Path, vm_name: &str) -> Option<u16> {
    let vm_toml = crate::actions::ctl::ctl_vm_dir(root, vm_name).join("vm.toml");
    guestfwd_port_from_args(&crate::vm::read_extra_args(&vm_toml))
}

/// Extracts `port=` from the `reimstools-guestfwd` chardev in one
/// `extra_args` string (rendered as
/// `-chardev socket,id=reimstools-guestfwd,host=127.0.0.1,port=8080,...`).
fn guestfwd_port_from_args(args: &str) -> Option<u16> {
    let after_id = args.split_once("id=reimstools-guestfwd")?.1;
    let after_port = after_id.split_once("port=")?.1;
    let digits: String = after_port
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok().filter(|port| *port != 0)
}

/// Runs one unattended install in this process and returns once its worker
/// parks. The guest bridge serves the install script the runner fetches, so
/// the Recovery terminal does not need a GUI; the bound port prefers the
/// running VM's recorded one (the port its guestfwd reconnects to).
fn run_headless_with(
    root: &Path,
    vm_name: &str,
    resume: bool,
    params: WorkerParams,
    steps: &mut HeadlessSteps<'_>,
) -> CmdOutcome {
    let port = headless_bridge_port(root, vm_name);
    let bridge = match (steps.bridge)(root, vm_name, port) {
        Ok(bridge) => bridge,
        Err(error) => {
            return refusal(
                json!({ "vm": vm_name }),
                format!("cannot start the guest bridge for the unattended install: {error}"),
                resume,
            );
        }
    };
    crate::vm::record_runtime_bridge_port(root, vm_name, port);
    let handle = (steps.spawn)(params);
    let view = (steps.wait)(&handle);
    // Stop the portal only after the worker parked: a fetch in flight
    // during the final action still gets its answer.
    drop(bridge);
    // An Idle view after the startup budget means the worker never
    // reported at all (a failed spawn), and a Failed one is a refusal or a
    // crashed run: neither may claim it started. A paused/finished/stopped
    // worker did park.
    let parked = !matches!(
        view.status,
        crate::autoinstall::RunStatus::Idle | crate::autoinstall::RunStatus::Failed
    );
    let data = json!({
        "vm": vm_name,
        "started": parked,
        "resumed": resume && parked,
        "stage": view.stage.as_str(),
        "status": view.status.as_str(),
        "message": view.message,
        "pause_reason": view.pause_reason,
    });
    let human = format!(
        "Automatic installation for {vm_name}: {} ({}){}",
        data["status"].as_str().unwrap_or_default(),
        data["stage"].as_str().unwrap_or_default(),
        data["message"]
            .as_str()
            .filter(|message| !message.is_empty())
            .map(|message| format!("\n{message}"))
            .unwrap_or_default(),
    );
    if parked {
        CmdOutcome::ok(data, human)
    } else {
        let reason = if view.status == crate::autoinstall::RunStatus::Failed {
            "the install worker failed"
        } else {
            "the install worker did not report a status"
        };
        CmdOutcome::fail_with(data, format!("{human}\n{reason}"))
    }
}

/// The direct `--cli` start/resume: no GUI or window involved. Runs the
/// worker on the calling thread when no instance owns it.
fn headless_outcome(root: &Path, vm_name: &str, resume: bool) -> CmdOutcome {
    if let Some(outcome) = resume_gate_pause(root, vm_name) {
        return outcome;
    }
    let running = crate::vm::vm_is_running_for(root, vm_name);
    let params = match gather_worker_params(root, vm_name, running) {
        Ok(params) => params,
        Err((data, human)) => return refusal(data, human, resume),
    };
    run_headless_with(root, vm_name, resume, params, &mut HeadlessSteps::default())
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
    if resume && let Some(outcome) = resume_gate_pause(root, vm_name) {
        return outcome;
    }
    let running = crate::vm::vm_is_running_for(root, vm_name);
    let params = match gather_worker_params(root, vm_name, running) {
        Ok(params) => params,
        Err((data, human)) => return refusal(data, human, resume),
    };
    let handle = crate::autoinstall::worker::spawn_worker(params);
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
        Some("start") => headless_outcome(root, vm_name, false),
        Some("resume") => headless_outcome(root, vm_name, true),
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
    fn start_without_a_gui_reports_the_vm_state_instead_of_the_missing_gui() {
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
        for verb in ["start", "resume"] {
            let outcome = autoinstall_outcome(root, &[String::from(verb)], &flags_for("other-vm"));
            assert_eq!(outcome.code, 1, "{verb}: {}", outcome.human);
            assert_eq!(outcome.data["started"], false, "{verb}");
            assert_eq!(outcome.data["vm_running"], false, "{verb}");
            assert!(
                outcome.human.contains("is not running"),
                "{verb}: the refusal names the VM state: {}",
                outcome.human
            );
            assert!(
                !outcome.human.contains("running GUI"),
                "{verb}: no window is required any more: {}",
                outcome.human
            );
        }
    }

    #[test]
    fn headless_start_drives_the_worker_to_rest() {
        use super::{HeadlessSteps, run_headless_with};
        use crate::autoinstall::worker::WorkerParams;
        use crate::autoinstall::{RunStatus, Stage, StatusView};
        use std::cell::Cell;
        use std::rc::Rc;

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let params = WorkerParams {
            vm_name: String::from("other-vm"),
            vm_dir: root.join("vms/other-vm"),
            qmp_socket: root.join("qmp.sock"),
            qemu_img: root.join("qemu-img"),
            disk: root.join("vms/other-vm/disk.qcow2"),
            locale: crate::i18n::Locale::ENGLISH,
            config: AutoInstallConfig::recovery_only(),
            root: root.to_path_buf(),
            engine_id: String::from("test-engine"),
            gpu_select: String::new(),
        };
        let spawned = Rc::new(Cell::new(false));
        let bridged = Rc::new(Cell::new(false));
        let (spawn_mark, bridge_mark) = (Rc::clone(&spawned), Rc::clone(&bridged));
        let mut steps = HeadlessSteps {
            spawn: Box::new(move |_params| {
                spawn_mark.set(true);
                std::sync::Arc::new(crate::autoinstall::WorkerHandle::new())
            }),
            bridge: Box::new(move |_root, _name, _port| {
                bridge_mark.set(true);
                Ok(None)
            }),
            wait: Box::new(|_handle| StatusView {
                stage: Stage::SetupAssistant,
                status: RunStatus::Paused,
                message: String::from("install finished"),
                pause_reason: Some(String::from("needs_user_setup")),
                finish_done: true,
                updated_at: String::from("2026-12-13T10:00:00Z"),
            }),
        };
        let outcome = run_headless_with(root, "other-vm", true, params, &mut steps);
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["started"], true);
        assert_eq!(outcome.data["resumed"], true);
        assert_eq!(outcome.data["stage"], "setup_assistant");
        assert_eq!(outcome.data["status"], "paused");
        assert!(spawned.get(), "the worker spawned");
        assert!(bridged.get(), "the guest bridge started first");
        assert!(
            outcome.human.contains("install finished"),
            "{}",
            outcome.human
        );
    }

    #[test]
    fn a_bridge_failure_refuses_before_spawning() {
        use super::{HeadlessSteps, run_headless_with};
        use crate::autoinstall::StatusView;
        use crate::autoinstall::worker::WorkerParams;
        use std::cell::Cell;
        use std::rc::Rc;

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let params = WorkerParams {
            vm_name: String::from("other-vm"),
            vm_dir: root.join("vms/other-vm"),
            qmp_socket: root.join("qmp.sock"),
            qemu_img: root.join("qemu-img"),
            disk: root.join("vms/other-vm/disk.qcow2"),
            locale: crate::i18n::Locale::ENGLISH,
            config: AutoInstallConfig::recovery_only(),
            root: root.to_path_buf(),
            engine_id: String::from("test-engine"),
            gpu_select: String::new(),
        };
        let spawned = Rc::new(Cell::new(false));
        let spawn_mark = Rc::clone(&spawned);
        let mut steps = HeadlessSteps {
            spawn: Box::new(move |_params| {
                spawn_mark.set(true);
                std::sync::Arc::new(crate::autoinstall::WorkerHandle::new())
            }),
            bridge: Box::new(|_root, _name, _port| Err(String::from("port already in use"))),
            wait: Box::new(|_handle| StatusView::idle()),
        };
        let outcome = run_headless_with(root, "other-vm", false, params, &mut steps);
        assert_eq!(outcome.code, 1, "{}", outcome.human);
        assert_eq!(outcome.data["started"], false);
        assert!(
            !spawned.get(),
            "no worker without the portal it fetches from"
        );
        assert!(
            outcome.human.contains("port already in use"),
            "{}",
            outcome.human
        );
    }

    #[test]
    fn the_wait_polls_through_the_spawn_race_and_parks_otherwise() {
        use super::{STARTUP_BUDGET, WaitStep, wait_step};
        use crate::autoinstall::{RunStatus, Stage, StatusView};
        use std::time::Duration;

        let view = |status, stage| StatusView {
            stage,
            status,
            message: String::new(),
            pause_reason: None,
            finish_done: false,
            updated_at: String::new(),
        };
        assert!(matches!(
            wait_step(
                false,
                &view(RunStatus::Running, Stage::InstallWait),
                Duration::ZERO,
                false
            ),
            WaitStep::KeepWaiting
        ));
        assert!(
            matches!(
                wait_step(
                    false,
                    &view(RunStatus::Idle, Stage::Preflight),
                    Duration::ZERO,
                    false
                ),
                WaitStep::KeepWaiting
            ),
            "Idle right after spawn is the race, not a park"
        );
        assert!(
            matches!(
                wait_step(
                    false,
                    &view(RunStatus::Idle, Stage::Preflight),
                    STARTUP_BUDGET,
                    false
                ),
                WaitStep::Rest(_)
            ),
            "the startup budget bounds the race"
        );
        for (status, stage) in [
            (RunStatus::Paused, Stage::InstallWait),
            (RunStatus::Paused, Stage::SetupAssistant),
            (RunStatus::Completed, Stage::SetupAssistant),
            (RunStatus::Failed, Stage::PausedForUser),
            (RunStatus::Stopped, Stage::Stopped),
        ] {
            assert!(
                matches!(
                    wait_step(true, &view(status, stage), Duration::ZERO, false),
                    WaitStep::Rest(_)
                ),
                "{status:?} parks the headless run"
            );
        }

        // A worker thread that exited cannot publish again: a frozen
        // Running (a panic) ends the wait as the failure it is, never a
        // forever-poll, and a frozen Idle after the spawn is not a park.
        let WaitStep::Rest(frozen) = wait_step(
            true,
            &view(RunStatus::Running, Stage::InstallWait),
            Duration::ZERO,
            true,
        ) else {
            panic!("a finished worker must end the wait");
        };
        assert_eq!(frozen.status, RunStatus::Failed);
        assert!(frozen.message.contains("exited"));
        assert!(matches!(
            wait_step(
                false,
                &view(RunStatus::Idle, Stage::Preflight),
                Duration::ZERO,
                true
            ),
            WaitStep::Rest(_)
        ));
    }

    /// The headless bridge port: the recorded port wins, then the guestfwd
    /// port QEMU actually started with, then the settings port.
    #[test]
    fn the_headless_port_prefers_the_record_then_the_start_time_guestfwd() {
        use super::{guestfwd_port_from_args, headless_bridge_port_with};

        assert_eq!(
            guestfwd_port_from_args(
                "-L C:/engine/share/qemu -chardev socket,id=reimstools-guestfwd,\
                 host=127.0.0.1,port=9099,reconnect-ms=2000 -netdev user,\
                 guestfwd=tcp:10.222.0.2:9099-chardev:reimstools-guestfwd"
            ),
            Some(9099)
        );
        assert_eq!(guestfwd_port_from_args("-L C:/engine/share/qemu"), None);
        assert_eq!(
            guestfwd_port_from_args("id=reimstools-guestfwd,port=not-a-port"),
            None
        );

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, "other-vm");
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        std::fs::write(
            ctl_dir.join("vm.toml"),
            "extra_args = \"-chardev socket,id=reimstools-guestfwd,host=127.0.0.1,port=9099\"\n",
        )
        .expect("vm.toml");
        assert_eq!(
            headless_bridge_port_with(root, "other-vm", &|_| false),
            9099,
            "without a record the start-time guestfwd port wins over settings"
        );

        // A live record's port is the port the guest reconnects to.
        let pid = std::process::id();
        std::fs::write(ctl_dir.join("qemu.pid"), pid.to_string()).expect("pidfile");
        crate::vm::record_runtime_started(root, "other-vm", "engine-a");
        crate::vm::record_runtime_bridge_port(root, "other-vm", 9091);
        assert_eq!(
            headless_bridge_port_with(root, "other-vm", &|candidate| candidate == pid),
            9091
        );
        crate::vm::clear_runtime_record(root, "other-vm");
        assert_eq!(
            headless_bridge_port_with(root, "other-vm", &|_| false),
            9099
        );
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
