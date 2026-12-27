//! VM lifecycle commands: start, stop, force-stop, delete and the
//! post-register `set` follow-ups.

use std::process::{Child, Command, Output};
use std::time::{Duration, Instant, SystemTime};

use reims_engine_mgr::{Tool, tool};

use crate::error::{AppError, AppResult};
use crate::output::{combined, stderr, stdout};
use crate::vm::NetworkSessionToken;

use super::launch::{delete_help_supports_keep_files, write_vm_launch_log};
use super::{
    ASPECT_LOCK_ENV, CtlClient, DRAG_OUT_DIR_ENV, HOST_DRAG_TOKEN_ENV, HOST_DRAG_URL_ENV,
    ctl_registered_displays, ctl_registered_resolution, ctl_vm_dir, delete_args,
    drag_in_env_enabled, plain_absolute_arg, qmp_socket_path, resume_resolution_update,
    wait_qemu_dead,
};

/// Slack when comparing a process creation time with wall-clock stamps:
/// Linux reports start times in whole seconds, so a process created in the
/// same second as the reference can read up to one second older.
const PID_IDENTITY_SLACK: Duration = Duration::from_secs(2);

/// Short grace before an absence is declared: `reims-ctl` writes
/// `qemu.pid` just before QEMU is ready, and a just-killed process may take
/// a moment to disappear, so a single instant read is not proof either way.
const PID_RECONCILE_GRACE: Duration = Duration::from_secs(1);

/// Poll cadence of the short pidfile/process grace.
const PID_RECONCILE_POLL: Duration = Duration::from_millis(50);

/// What the post-timeout reconciliation proved about the VM's QEMU process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TimeoutReconciliation {
    /// No pidfile, or the recorded process was already gone.
    NotRunning,
    /// The recorded process was running and the stop path took it down.
    Stopped,
    /// The recorded pid could not be proven to be this VM's QEMU, so it was
    /// deliberately left running: a recycled pid may belong to another VM.
    Unverified(String),
    /// The recorded process is still alive after the stop path, with the
    /// stop reply or error that explains why.
    StillRunning(String),
}

/// Outcome of the best-effort QMP `quit` fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QmpQuit {
    /// `quit` was written; QEMU may already be gone.
    Sent,
    /// Another operation (a suspend migration) owned the QMP socket, so
    /// the quit was skipped instead of waiting for it.
    SkippedBusy,
    /// The socket could not be dialed or the command could not be written.
    Failed,
}

impl QmpQuit {
    /// Honest clause for the caller's still-running error.
    fn describe(self) -> &'static str {
        match self {
            Self::Sent => "the QMP quit was sent",
            Self::SkippedBusy => "the QMP quit was skipped: another operation owns the QMP socket",
            Self::Failed => "the QMP quit could not be delivered",
        }
    }
}

impl TimeoutReconciliation {
    /// Honest clause for the timeout error and the launch log: never claims
    /// a clean VM state it did not observe.
    pub(super) fn describe(&self) -> String {
        match self {
            Self::NotRunning => String::from("no QEMU process was recorded for the VM"),
            Self::Stopped => String::from("the QEMU process was stopped"),
            Self::Unverified(detail) => format!(
                "the recorded QEMU process could not be verified as this VM's ({detail}); it was left running"
            ),
            Self::StillRunning(detail) => {
                format!("the VM may still be running and its state is inconsistent ({detail})")
            }
        }
    }
}

/// Identity of one VM's `qemu.pid` and packetbridge generation, taken
/// before a bounded attempt: after a timeout only a pid that did not
/// predate the attempt (or that was already recorded) is reconciled, and
/// only the attempt's own network session is closed.
#[derive(Debug, Clone)]
struct AttemptSnapshot {
    /// Wall-clock start of the attempt, compared against process creation
    /// times (whole-second on Linux, hence [`PID_IDENTITY_SLACK`]).
    started: SystemTime,
    /// Pid already recorded before the attempt: an existing QEMU is this
    /// VM's own, not a process the attempt must have started.
    pid_before: Option<u32>,
    /// Newest packetbridge generation before the attempt.
    network: Option<NetworkSessionToken>,
}

impl AttemptSnapshot {
    fn capture(client: &CtlClient, name: &str) -> Self {
        Self {
            started: SystemTime::now(),
            pid_before: client.qemu_pid(name),
            network: crate::vm::network_session_generation(name),
        }
    }
}

/// One read of a VM's pidfile: the pid it names and when the file was last
/// written (the moment that pid was recorded).
struct PidfileReading {
    pid: u32,
    modified: Option<SystemTime>,
}

impl PidfileReading {
    fn read(client: &CtlClient, name: &str) -> Option<Self> {
        let path = ctl_vm_dir(&client.root, name).join("qemu.pid");
        let pid = std::fs::read_to_string(&path).ok()?.trim().parse().ok()?;
        let modified = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok();
        Some(Self { pid, modified })
    }
}

/// Waits up to `grace` for the pidfile to name a process (it is written just
/// before QEMU is ready).
fn wait_pidfile(client: &CtlClient, name: &str, grace: Duration) -> Option<PidfileReading> {
    let deadline = Instant::now() + grace;
    loop {
        if let Some(reading) = PidfileReading::read(client, name) {
            return Some(reading);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(PID_RECONCILE_POLL);
    }
}

/// Waits up to `grace` for `pid` to become visible as a live QEMU; answers
/// whether it is.
fn wait_pid_alive(pid: u32, grace: Duration) -> bool {
    let deadline = Instant::now() + grace;
    loop {
        if reims_platform::qemu_process_is_alive(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(PID_RECONCILE_POLL);
    }
}

/// Why a recorded pid must not be stopped, or `None` when its identity
/// holds. The pidfile's own write time rejects a pid recycled after it was
/// recorded; the attempt start rejects a pidfile entry older than the
/// attempt that supposedly wrote it.
fn pid_identity_problem(
    reading: &PidfileReading,
    attempt: Option<&AttemptSnapshot>,
    created: Option<SystemTime>,
) -> Option<String> {
    let Some(created) = created else {
        return Some(format!(
            "QEMU pid {} is alive but the OS reports no creation time, so a reused pid cannot be ruled out",
            reading.pid
        ));
    };
    if let Some(modified) = reading.modified
        && created > modified + PID_IDENTITY_SLACK
    {
        return Some(format!(
            "QEMU pid {} was created after its pidfile was written, so the pid was reused",
            reading.pid
        ));
    }
    if let Some(attempt) = attempt
        && attempt.pid_before != Some(reading.pid)
        && created + PID_IDENTITY_SLACK < attempt.started
    {
        return Some(format!(
            "QEMU pid {} predates the timed-out attempt, so it is not the process that attempt started",
            reading.pid
        ));
    }
    None
}

/// Closes `name`'s packetbridge session by the attempt's token when there is
/// one: a newer start's session must survive this attempt's cleanup.
fn close_network(name: &str, token: Option<NetworkSessionToken>) {
    match token {
        Some(token) => crate::vm::close_network_session_if(name, token),
        None => crate::vm::close_network_session(name),
    }
}

/// Kills `child` and reaps it without draining its pipes.
///
/// `wait_with_output` reads both pipes to EOF, which a grandchild that
/// inherited them can hold open past the documented bound. The stop children
/// here are spawned with inherited stdio (never piped), so there is nothing
/// to drain: after the kill only the exit status is collected, and the wait
/// is what guarantees the child is reaped.
fn reap_killed(child: &mut Child) -> Option<Output> {
    let status = match child.try_wait() {
        // Already reaped by the caller's bounded poll: never signal a pid
        // that may since belong to another process.
        Ok(Some(status)) => Some(status),
        Ok(None) | Err(_) => {
            let _ = child.kill();
            child.wait().ok()
        }
    };
    status.map(|status| Output {
        status,
        stdout: Vec::new(),
        stderr: Vec::new(),
    })
}

impl CtlClient {
    /// Starts a registered VM.
    ///
    /// `set_legacy_aspect_lock_env` is [`legacy_aspect_lock_env`] for the
    /// config being started: the pre-shape engines' aspect-lock switch,
    /// set only against a bundle whose tool cannot register a shape. A
    /// shape registered at create time needs no env at start (current
    /// engines ignore the switch), so callers pass the probe outcome
    /// rather than the raw lock setting.
    ///
    /// # Errors
    ///
    /// Returns the tool's failure text and writes the same text to
    /// `vms/<name>/vm-launch.log`.
    pub(crate) fn start(&self, name: &str, set_legacy_aspect_lock_env: bool) -> AppResult<()> {
        self.start_bounded(name, set_legacy_aspect_lock_env, super::CTL_ACTION_TIMEOUT)
    }

    /// [`Self::start`] under an explicit deadline (a parameter so tests can
    /// prove the timeout reconciliation without waiting the action budget).
    fn start_bounded(
        &self,
        name: &str,
        set_legacy_aspect_lock_env: bool,
        timeout: Duration,
    ) -> AppResult<()> {
        self.ensure_bin()?;
        if !ctl_vm_dir(&self.root, name).join("vm.toml").is_file() {
            return Err(AppError::Ctl(String::from(
                "VM is not registered in reims-ctl yet",
            )));
        }
        self.heal_clone_backing(name)?;
        // A Window start leaves no Stream runtime behind: clear anything a
        // crashed Stream launch left in `runtime/` (apps.json/app-icons stay).
        self.clear_stream_runtime(name);
        let mut command = self.command();
        command.args(super::argv::start_args(name));
        if set_legacy_aspect_lock_env {
            command.env(ASPECT_LOCK_ENV, "1");
        }
        // Live host-drag: a capable engine whose VM opted in learns where
        // to report drags over its window (see `drag_in_env_enabled` for
        // why the env goes out even without a GUI bridge).
        let drop_enabled = drag_in_env_enabled(
            crate::engine_supports_host_drag(&self.root, &self.engine_id),
            crate::load_vm_config(&self.root, name).is_some_and(|config| config.drop_to_guest),
        );
        if drop_enabled {
            let port = crate::bridge_port_for(&self.root, name);
            let drag_url = format!("http://127.0.0.1:{port}/host-drag");
            // Same persisted token file `start_bridge` installs.
            let token = crate::host_drag_token(&self.root.join("vms").join(name));
            command.env(HOST_DRAG_URL_ENV, &drag_url);
            command.env(HOST_DRAG_TOKEN_ENV, &token);
        }
        // Drag-out: the engine's window owns the pointer a guest drag has to
        // leave through, so it starts the host's own drag from the staged
        // files the launcher leaves under this directory (see
        // `DRAG_OUT_DIR_ENV` and `bridge::drag_ingress`). The engine refuses
        // paths outside this directory and ignores the variable when it is
        // not absolute. Set for every engine: one that does not know the
        // switch ignores it.
        command.env(DRAG_OUT_DIR_ENV, self.root.join("drag-out").join(name));
        self.run_start_attempt(name, command, timeout)
    }

    /// Starts a registered VM in the Stream display profile:
    /// `reims-ctl start <name> --headless --extra-args <vnc args> [--env ...]`.
    /// The fragment is per-start only and never written to `vm.toml` or the
    /// registration's persisted `extra_args`; Window-profile starts keep
    /// [`Self::start`] byte-for-byte.
    ///
    /// Callers gate the profile first with [`Self::window_stream_supported`]
    /// (or the manifest capability plus [`Self::stream_start_supported`])
    /// and prepare the runtime files with
    /// [`crate::stream_profile::StreamRuntime::prepare`].
    ///
    /// # Errors
    ///
    /// Returns the tool's failure text and writes the same text to
    /// `vms/<name>/vm-launch.log`.
    #[cfg_attr(
        not(all(test, unix)),
        expect(
            dead_code,
            reason = "consumed by the Stream display profile start flow"
        )
    )]
    pub(crate) fn start_stream(
        &self,
        name: &str,
        fragment: &crate::stream_profile::StreamFragment,
    ) -> AppResult<()> {
        self.start_stream_bounded(name, fragment, super::CTL_ACTION_TIMEOUT)
    }

    /// [`Self::start_stream`] under an explicit deadline (a parameter so
    /// tests can prove the shared timeout reconciliation without waiting the
    /// action budget).
    #[cfg_attr(
        not(all(test, unix)),
        expect(dead_code, reason = "called by start_stream")
    )]
    fn start_stream_bounded(
        &self,
        name: &str,
        fragment: &crate::stream_profile::StreamFragment,
        timeout: Duration,
    ) -> AppResult<()> {
        self.ensure_bin()?;
        if !ctl_vm_dir(&self.root, name).join("vm.toml").is_file() {
            return Err(AppError::Ctl(String::from(
                "VM is not registered in reims-ctl yet",
            )));
        }
        self.heal_clone_backing(name)?;
        let mut command = self.command();
        command.args(super::argv::start_stream_args(
            name,
            &fragment.extra_args,
            &fragment.env,
        ));
        self.run_start_attempt(name, command, timeout)
    }

    /// Runs one prepared `reims-ctl start` command with the shared bounded
    /// runner, timeout reconciliation, and launch-log handling used by both
    /// display profiles.
    fn run_start_attempt(
        &self,
        name: &str,
        mut command: Command,
        timeout: Duration,
    ) -> AppResult<()> {
        let attempt = AttemptSnapshot::capture(self, name);
        let output = match Self::bounded_output_typed(&mut command, timeout) {
            Ok(output) => output,
            Err(error) => return Err(self.reconcile_failed_start(error, name, &attempt)),
        };
        let text = combined(&output);
        let log = self.root.join("vms").join(name).join("vm-launch.log");
        write_vm_launch_log(&log, &text);
        if output.status.success() {
            Ok(())
        } else {
            Err(AppError::Ctl(format!(
                "reims-ctl start failed: {}",
                text.trim()
            )))
        }
    }

    /// Removes the ephemeral Stream runtime files after the VM stopped
    /// (`stream.endpoint`, `stream.password`, `session.view`, VNC socket);
    /// `apps.json` and `app-icons/` stay. Best effort on teardown: the VM is
    /// already stopped and cleanup must not replace the stop result.
    fn clear_stream_runtime(&self, name: &str) {
        let _ = crate::stream_profile::cleanup_stream_runtime(&self.root, name);
    }

    /// Rebases a clone overlay's backing file onto the sibling source
    /// disk under the current root when the recorded spelling is
    /// relative (legacy clones) or names a previous root (the portable
    /// folder moved). Needed because reims-ctl builds the QEMU command
    /// with verbatim (`\\?\`) disk paths on Windows, where `..` backing
    /// segments are invalid syntax — without the rebase QEMU refuses
    /// to open the backing file. Discovery is best-effort: a missing
    /// image, qemu-img or readable info skips the heal and lets the
    /// start attempt surface its own error.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Ctl`] when the healed-to backing disk does
    /// not exist or the rebase itself fails.
    fn heal_clone_backing(&self, name: &str) -> AppResult<()> {
        let disk = crate::load_vm_config(&self.root, name).map_or_else(
            || self.root.join("vms").join(name).join("disk.qcow2"),
            |config| crate::vm_paths::disk_path(&self.root, name, &config),
        );
        if !disk.is_file() {
            return Ok(());
        }
        let img = tool(&self.root, &self.engine_id, Tool::QemuImg);
        if !img.is_file() {
            return Ok(());
        }
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let Ok(info) = crate::qimg::info(&img, &disk, &tr) else {
            return Ok(());
        };
        let Some(recorded) = info.backing_file.as_deref() else {
            return Ok(());
        };
        let Some(expected) =
            crate::vm_clone::clone_backing_heal_target(&self.root, &disk, recorded)
        else {
            return Ok(());
        };
        if !expected.is_file() {
            return Err(AppError::Ctl(format!(
                "clone {name} backs onto {}, which does not exist; \
                 the source VM may have been moved or deleted",
                expected.display()
            )));
        }
        let mut command = Command::new(&img);
        command
            .args(["rebase", "-b"])
            .arg(plain_absolute_arg(&expected))
            .args(["-F", "qcow2"])
            .arg(&disk);
        crate::output::no_console_window(&mut command);
        let output = reims_platform::run_bounded_output_command(
            &mut command,
            crate::installer::BUNDLED_TOOL_TIMEOUT,
        )
        .map_err(|error| AppError::Ctl(format!("cannot run qemu-img rebase: {error}")))?;
        if !output.status.success() {
            return Err(AppError::Ctl(format!(
                "cannot rebase clone {name} backing onto {}: {}",
                expected.display(),
                combined(&output).trim()
            )));
        }
        Ok(())
    }

    /// Stops a VM: graceful `reims-ctl stop` first, QMP `quit` as fallback.
    ///
    /// `reims-ctl stop` sends ACPI power-down and waits out the VM's full
    /// `stop_timeout_secs` (90 s by default) before powering off; a guest
    /// that ignores ACPI (installer, Recovery) makes Stop feel hung next to
    /// closing the QEMU window by hand. Give the graceful path a short
    /// grace period, then quit over QMP — the same teardown as closing the
    /// window, minus the wait.
    ///
    /// # Errors
    ///
    /// Returns the tool's stderr when it refuses to stop the VM, or when the
    /// VM is still alive after both paths.
    pub(crate) fn stop(&self, name: &str) -> AppResult<String> {
        /// Grace period for ACPI shutdown before the QMP `quit` fallback.
        const STOP_GRACE: Duration = Duration::from_secs(8);
        let Some(pid) = self.qemu_pid(name) else {
            // No pidfile to poll: keep the tool's own bounded wait.
            let output = self
                .output_bounded(super::argv::stop_args(name), super::CTL_ACTION_TIMEOUT)
                .map_err(|error| AppError::Ctl(format!("cannot stop VM: {error}")))?;
            return if output.status.success() {
                crate::vm::close_network_session(name);
                self.clear_stream_runtime(name);
                Ok(stdout(&output))
            } else {
                Err(AppError::Ctl(stderr(&output)))
            };
        };
        let mut child = self
            .command()
            .args(super::argv::stop_args(name))
            .spawn()
            .map_err(|error| AppError::Ctl(format!("cannot stop VM: {error}")))?;
        let mut quit = None;
        let deadline = Instant::now() + STOP_GRACE;
        loop {
            if child.try_wait().ok().flatten().is_some()
                || !reims_platform::qemu_process_is_alive(pid)
            {
                break;
            }
            if Instant::now() >= deadline {
                quit = Some(self.qmp_quit(name));
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        // Reap the stop child with a bound so a lingering `reims-ctl stop`
        // cannot outlive the VM it was stopping.
        let reap_deadline = Instant::now() + Duration::from_secs(15);
        while child.try_wait().ok().flatten().is_none() && Instant::now() < reap_deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        let output = reap_killed(&mut child);
        if !wait_qemu_dead(pid, Duration::from_secs(5)) {
            let quit = quit.map_or("the QMP quit fallback was not reached", QmpQuit::describe);
            return Err(AppError::Ctl(format!(
                "VM did not stop after graceful shutdown and QMP quit ({quit})"
            )));
        }
        // QEMU is gone: its packetbridge listeners and Stream runtime files
        // must not outlive it.
        crate::vm::close_network_session(name);
        self.clear_stream_runtime(name);
        match output {
            Some(output) if output.status.success() => Ok(stdout(&output)),
            Some(output) => {
                let text = combined(&output);
                let text = text.trim();
                if text.is_empty() {
                    Ok(String::from("VM stopped"))
                } else {
                    Ok(text.to_owned())
                }
            }
            None => Ok(String::from("VM stopped")),
        }
    }

    /// Powers a VM off at once: `reims-ctl stop --force`, QMP `quit` as
    /// fallback.
    ///
    /// Unlike [`Self::stop`] this never waits for the guest's ACPI shutdown:
    /// the tool powers QEMU off immediately. A VM whose pidfile is missing
    /// or names a dead process is already off, so this succeeds without
    /// spawning anything.
    ///
    /// # Errors
    ///
    /// Returns an error when QEMU is still alive after the forced stop
    /// and the QMP `quit` fallback.
    pub(crate) fn stop_force(&self, name: &str) -> AppResult<String> {
        self.stop_force_for(name, None)
    }

    /// [`Self::stop_force`] closing the packetbridge session by `network`
    /// (the attempt's token) instead of by name when one is given: a newer
    /// start's session must survive a failed attempt's cleanup.
    fn stop_force_for(
        &self,
        name: &str,
        network: Option<NetworkSessionToken>,
    ) -> AppResult<String> {
        /// How long the forced power-off gets to take QEMU down.
        const FORCE_STOP_TIMEOUT: Duration = Duration::from_secs(15);
        let Some(pid) = self.qemu_pid(name) else {
            close_network(name, network);
            self.clear_stream_runtime(name);
            return Ok(String::from("VM stopped"));
        };
        if !reims_platform::qemu_process_is_alive(pid) {
            close_network(name, network);
            self.clear_stream_runtime(name);
            return Ok(String::from("VM stopped"));
        }
        self.ensure_bin()?;
        let mut child = self
            .command()
            .args(super::argv::stop_force_args(name))
            .spawn()
            .map_err(|error| AppError::Ctl(format!("cannot force-stop VM: {error}")))?;
        let quit = if wait_qemu_dead(pid, FORCE_STOP_TIMEOUT) {
            None
        } else {
            let quit = self.qmp_quit(name);
            let _ = wait_qemu_dead(pid, Duration::from_secs(5));
            Some(quit)
        };
        // Reap the stop child with a bound, as in `stop`.
        let reap_deadline = Instant::now() + Duration::from_secs(15);
        while child.try_wait().ok().flatten().is_none() && Instant::now() < reap_deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        let output = reap_killed(&mut child);
        if reims_platform::qemu_process_is_alive(pid) {
            let quit = quit.map_or("the QMP quit fallback was not reached", QmpQuit::describe);
            return Err(AppError::Ctl(format!(
                "VM did not stop after force stop and QMP quit ({quit})"
            )));
        }
        // QEMU is gone: close its packetbridge session and Stream runtime
        // files too.
        close_network(name, network);
        self.clear_stream_runtime(name);
        match output {
            Some(output) if output.status.success() => Ok(stdout(&output)),
            Some(output) => {
                let text = combined(&output);
                let text = text.trim();
                if text.is_empty() {
                    Ok(String::from("VM stopped"))
                } else {
                    Ok(text.to_owned())
                }
            }
            None => Ok(String::from("VM stopped")),
        }
    }

    /// Pid of the VM's QEMU process from reims-ctl's pidfile, when present.
    pub(crate) fn qemu_pid(&self, name: &str) -> Option<u32> {
        std::fs::read_to_string(ctl_vm_dir(&self.root, name).join("qemu.pid"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    /// Reconciles a timed-out `reims-ctl`: the bounded runner killed only
    /// the direct tool child, so a QEMU the tool launched (daemonized on
    /// Unix) can outlive it. Polls the pidfile briefly (it is written just
    /// before QEMU is ready), proves the recorded pid belongs to this VM
    /// before touching it, stops it through the force-stop path (QMP quit
    /// included) and reports only what was proven - a pid that is still
    /// alive after the stop is named as such, never folded into a clean
    /// answer.
    pub(super) fn reconcile_after_timeout(&self, name: &str) -> TimeoutReconciliation {
        self.reconcile_after_timeout_at(name, None)
    }

    /// [`Self::reconcile_after_timeout`] with the identity `start_bounded`
    /// captured before running the tool.
    fn reconcile_after_timeout_at(
        &self,
        name: &str,
        attempt: Option<&AttemptSnapshot>,
    ) -> TimeoutReconciliation {
        let Some(reading) = wait_pidfile(self, name, PID_RECONCILE_GRACE) else {
            return TimeoutReconciliation::NotRunning;
        };
        if !wait_pid_alive(reading.pid, PID_RECONCILE_GRACE) {
            return TimeoutReconciliation::NotRunning;
        }
        let created = reims_platform::process_created_at(reading.pid);
        if let Some(problem) = pid_identity_problem(&reading, attempt, created) {
            return TimeoutReconciliation::Unverified(problem);
        }
        // The pidfile may have been rewritten since the reading: never stop a
        // pid this check did not verify.
        if self.qemu_pid(name) != Some(reading.pid) {
            return TimeoutReconciliation::Unverified(format!(
                "the pidfile changed while QEMU pid {} was being verified",
                reading.pid
            ));
        }
        let stop = self.stop_force_for(name, attempt.and_then(|attempt| attempt.network));
        if wait_qemu_dead(reading.pid, PID_RECONCILE_GRACE) {
            TimeoutReconciliation::Stopped
        } else {
            let detail = match stop {
                Ok(reply) => reply,
                Err(error) => error.to_string(),
            };
            TimeoutReconciliation::StillRunning(format!("QEMU pid {}: {detail}", reading.pid))
        }
    }

    /// [`Self::reconcile_failed_ctl`] for `start`: the attempt's pidfile and
    /// network generation were snapshotted before the tool ran, so the
    /// reconciliation can prove a leftover QEMU is this attempt's and close
    /// exactly the session the attempt opened.
    fn reconcile_failed_start(
        &self,
        error: reims_platform::BoundedToolError,
        name: &str,
        attempt: &AttemptSnapshot,
    ) -> AppError {
        match error {
            reims_platform::BoundedToolError::Timeout { tool, timeout } => {
                let outcome = self.reconcile_after_timeout_at(name, Some(attempt));
                let text = format!(
                    "{} timed out after {timeout:?}; {}",
                    tool.display(),
                    outcome.describe()
                );
                write_vm_launch_log(
                    &self.root.join("vms").join(name).join("vm-launch.log"),
                    &text,
                );
                AppError::Ctl(text)
            }
            other => super::bounded_output_error(other),
        }
    }

    /// Asks QEMU to exit over its QMP socket; failures are ignored because
    /// the caller re-checks liveness through the pidfile.
    ///
    /// Best effort by design: the QMP socket is taken only when it is free
    /// right now. A suspend migration owns it for its whole flow, and a VM
    /// stop must not queue behind that; the held guard makes
    /// [`connect_unix`](crate::qmp::connect_unix)'s own acquisition nest on
    /// this thread instead of waiting. The reentrant
    /// [`acquire_timeout`](crate::qmp::QmpSocketOwner::acquire_timeout) is
    /// used on purpose: when this thread (a stop flow) already owns the
    /// socket, the quit nests instead of mis-reporting another owner, so
    /// only another thread's ownership yields [`QmpQuit::SkippedBusy`].
    fn qmp_quit(&self, name: &str) -> QmpQuit {
        let socket = qmp_socket_path(&self.root, name);
        let Some(_owner) = crate::qmp::QmpSocketOwner::acquire_timeout(Duration::ZERO, &socket)
        else {
            return QmpQuit::SkippedBusy;
        };
        let Ok(mut reader) = crate::qmp::connect_unix(&socket, Duration::from_secs(3)) else {
            return QmpQuit::Failed;
        };
        // QEMU exits on quit; the reply may never arrive.
        let _ = crate::qmp::send(&mut reader, &serde_json::json!({ "execute": "quit" }));
        QmpQuit::Sent
    }

    /// Returns the VM's registered state (`reims-ctl show`).
    ///
    /// # Errors
    ///
    /// Returns the tool's stderr when the query fails.
    pub(crate) fn show(&self, name: &str) -> AppResult<String> {
        let output = self
            .output(super::argv::show_args(name))
            .map_err(|error| AppError::Ctl(format!("cannot query VM: {error}")))?;
        if output.status.success() {
            Ok(stdout(&output))
        } else {
            Err(AppError::Ctl(stderr(&output)))
        }
    }

    /// Deletes a VM through `reims-ctl delete`, keeping its directory when
    /// `keep_files` is set (`--keep-files`).
    ///
    /// With `keep_files` the tool must advertise `--keep-files` in its
    /// `delete --help` text; when it does not, this refuses before spawning
    /// anything, so a caller can rely on the refusal happening before any
    /// mutation.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Ctl`] when the bundle has no `reims-ctl`, when
    /// `keep_files` was asked for on a tool without `--keep-files`, or when
    /// the tool fails.
    pub(crate) fn delete(&self, name: &str, keep_files: bool) -> AppResult<String> {
        self.ensure_bin()?;
        if keep_files && !self.delete_keep_files_supported() {
            return Err(AppError::Ctl(String::from(
                "this engine's reims-ctl has no --keep-files for delete; \
                 update the engine or delete without --keep-files",
            )));
        }
        let args = delete_args(name, keep_files);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.run(&refs)
    }

    /// Whether the installed bundle's `reims-ctl` advertises `--keep-files`
    /// in `delete --help`: one probe of the same shape
    /// [`Self::create_help_text`] uses for `create` flags.
    pub(crate) fn delete_keep_files_supported(&self) -> bool {
        if self.ensure_bin().is_err() {
            return false;
        }
        let output = self.output(super::argv::delete_help_args());
        let text = output.map_or_else(|_| String::new(), |output| combined(&output));
        delete_help_supports_keep_files(&text)
    }

    /// Replaces the VM's extra QEMU arguments (`reims-ctl set --extra-args`).
    ///
    /// Used to add `-incoming defer` for one resume launch and restore the
    /// original arguments immediately afterwards. The value is passed as one
    /// argument; reims-ctl shell-splits it, so callers quote paths themselves.
    ///
    /// # Errors
    ///
    /// Returns the tool's stderr when QEMU's data directory arguments cannot
    /// be updated.
    pub(crate) fn set_extra_args(&self, name: &str, args: &str) -> AppResult<()> {
        self.ensure_bin()?;
        let output = self
            .output_bounded(
                super::argv::set_extra_args(name, args),
                super::CTL_ACTION_TIMEOUT,
            )
            .map_err(|error| AppError::Ctl(format!("cannot set extra args: {error}")))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(AppError::Ctl(format!(
                "reims-ctl set failed: {}",
                stderr(&output)
            )))
        }
    }

    /// Replaces the registered display resolution (`reims-ctl set
    /// --resolution`). Used at resume to apply a lock or resolution
    /// change made since the suspend, before the incoming start reads
    /// the registration. The tool only edits its registry here, so this
    /// is safe while the VM is suspended (no QEMU process runs).
    ///
    /// # Errors
    ///
    /// Returns the tool's stderr when the resolution cannot be set.
    pub(crate) fn set_resolution(&self, name: &str, resolution: &str) -> AppResult<()> {
        self.ensure_bin()?;
        let output = self
            .output_bounded(
                super::argv::set_resolution_args(name, resolution),
                super::CTL_ACTION_TIMEOUT,
            )
            .map_err(|error| AppError::Ctl(format!("cannot set resolution: {error}")))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(AppError::Ctl(format!(
                "reims-ctl set failed: {}",
                stderr(&output)
            )))
        }
    }

    /// Applies the resolution a fresh start would register to a suspended
    /// VM's registration, when it differs from the registered one and the
    /// display count is unchanged. A changed display count is a topology
    /// change a suspended machine cannot take, so it is left for the next
    /// fresh start's re-registration. An unreadable settings file changes
    /// nothing: the start that follows surfaces the real error.
    pub(crate) fn apply_resume_resolution(
        &self,
        name: &str,
        expected: &str,
        expected_displays: u32,
    ) -> AppResult<()> {
        let Ok(text) = std::fs::read_to_string(ctl_vm_dir(&self.root, name).join("vm.toml")) else {
            return Ok(());
        };
        let registered = ctl_registered_resolution(&text);
        let displays_match = ctl_registered_displays(&text) == expected_displays;
        if let Some(resolution) =
            resume_resolution_update(registered.as_deref(), expected, displays_match)
        {
            self.set_resolution(name, &resolution)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod bounded_tests {
    use super::reap_killed;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant, SystemTime};

    /// A running stop child is killed and reaped within the bound: the call
    /// returns its (non-success) status, a second wait answers that same
    /// collected status instead of blocking, and no process survives it.
    #[test]
    fn reap_killed_kills_and_reaps_a_running_child() {
        #[cfg(windows)]
        let mut child = Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn ping");
        #[cfg(not(windows))]
        let mut child = Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("spawn sleep");
        #[cfg(unix)]
        let pid = child.id();
        let started = Instant::now();
        let output = reap_killed(&mut child).expect("the killed child is reaped");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the reap must return promptly, took {:?}",
            started.elapsed()
        );
        assert!(!output.status.success(), "{:?}", output.status);
        // Reaped, not merely signalled: the status is already collected, so
        // this second wait answers instead of blocking on a live child.
        assert_eq!(
            child.try_wait().expect("the reaped child still answers"),
            Some(output.status),
            "the child's exit status was collected by the reap"
        );
        // And nothing survives under its pid.
        #[cfg(unix)]
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "the child pid {pid} survived the reap"
        );
    }

    /// A `reims-ctl start` that launched QEMU and then hangs must not leave
    /// that QEMU running: the deadline kills only the tool child, so the
    /// start path re-reads `qemu.pid`, stops QEMU through the stop path, and
    /// reports that it did. Unix-only because on Windows the tool path is
    /// `reims-ctl.exe`, where no script stub can stand (the same limit the
    /// registration tests document).
    #[cfg(unix)]
    #[test]
    fn a_start_timeout_stops_the_qemu_the_killed_tool_left_behind() {
        use reims_engine_mgr::{Tool, tool};

        let root = reims_testkit::temp_root();
        let name = "vm1";
        let ctl_dir = super::ctl_vm_dir(root.path(), name);
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        std::fs::write(ctl_dir.join("vm.toml"), "disk = 'x'\n").expect("vm.toml");
        std::fs::create_dir_all(root.path().join("vms").join(name)).expect("vm dir");

        // A process the platform liveness check recognizes as QEMU (its
        // comm name contains "qemu"), standing in for the daemonized
        // grandchild `reims-ctl start` leaves behind on Unix.
        let sleep = reims_platform::find_executable(&["sleep"]).expect("sleep on PATH");
        let qemu_dir = root.path().join("fake-qemu");
        std::fs::create_dir_all(&qemu_dir).expect("qemu dir");
        let qemu_bin = qemu_dir.join("qemu-system-x86_64");
        std::fs::copy(&sleep, &qemu_bin).expect("copy sleep as qemu");
        let mut qemu = Command::new(&qemu_bin)
            .arg("30")
            .spawn()
            .expect("spawn fake QEMU");
        let pid = qemu.id();
        let pidfile = ctl_dir.join("qemu.pid");
        std::fs::write(&pidfile, pid.to_string()).expect("qemu.pid");
        // The fake QEMU is this test's child: reap it so the stop path's
        // liveness poll sees it gone instead of a zombie.
        let reaper = std::thread::spawn(move || {
            let _ = qemu.wait();
        });

        // `start` hangs; `stop` kills the fake QEMU, as the real tool would.
        let bin = tool(root.path(), "test-engine", Tool::ReimsCtl);
        let bin_dir = bin.parent().expect("bin dir");
        std::fs::create_dir_all(bin_dir).expect("bin dir");
        reims_testkit::write_executable(
            bin_dir,
            "reims-ctl",
            "",
            &format!(
                "#!/bin/sh\ncase \"$1\" in\n  start) while :; do :; done ;;\n  stop) kill \"$(cat '{}')\" 2>/dev/null; exit 0 ;;\n  *) exit 0 ;;\nesac\n",
                pidfile.display()
            ),
        );

        let client = super::CtlClient::at(root.path(), "test-engine");
        let error = client
            .start_bounded(name, false, Duration::from_millis(300))
            .expect_err("a wedged start must time out");
        let text = error.to_string();
        assert!(text.contains("timed out"), "{text}");
        assert!(text.contains("the QEMU process was stopped"), "{text}");
        reaper.join().expect("the fake QEMU is reaped");
        assert!(
            !reims_platform::qemu_process_is_alive(pid),
            "the QEMU left by the timed-out tool must not survive"
        );
        let log = std::fs::read_to_string(root.path().join("vms").join(name).join("vm-launch.log"))
            .expect("launch log");
        assert_eq!(log, text, "the launch log carries the honest report");
    }

    /// A grandchild that inherited the child's stdout must not keep the reap
    /// blocked: `reap_killed` collects only the exit status and never drains
    /// pipes (`wait_with_output` would wait for the background sleep holding
    /// them open).
    #[cfg(unix)]
    #[test]
    fn reap_killed_does_not_drain_a_grandchild_held_pipe() {
        let mut child = Command::new("sh")
            .args(["-c", "sleep 5 &"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn shell");
        let started = Instant::now();
        let output = reap_killed(&mut child).expect("the child exits");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the reap must not wait for the grandchild's pipe, took {:?}",
            started.elapsed()
        );
        assert!(output.stdout.is_empty(), "{:?}", output.stdout);
        assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    }

    /// A sleeper the platform liveness check recognizes as QEMU (its name
    /// contains "qemu"), standing in for another VM's process.
    fn spawn_fake_qemu(root: &std::path::Path) -> Child {
        let dir = root.join("fake-qemu");
        std::fs::create_dir_all(&dir).expect("qemu dir");
        let mut command = if cfg!(windows) {
            let ping =
                reims_platform::find_executable(&["ping.exe", "ping"]).expect("ping on PATH");
            let bin = dir.join("qemu-system-x86_64.exe");
            std::fs::copy(&ping, &bin).expect("copy ping as qemu");
            let mut command = Command::new(&bin);
            command.args(["-n", "30", "127.0.0.1"]);
            command
        } else {
            let sleep = reims_platform::find_executable(&["sleep"]).expect("sleep on PATH");
            let bin = dir.join("qemu-system-x86_64");
            std::fs::copy(&sleep, &bin).expect("copy sleep as qemu");
            let mut command = Command::new(&bin);
            command.arg("30");
            command
        };
        command.spawn().expect("spawn fake QEMU")
    }

    /// A pid recorded before an attempt is only reconciled when its process
    /// does not predate the attempt; a pidfile entry older than the attempt
    /// is a recycled pid, never a QEMU to kill.
    #[test]
    fn pid_identity_rejects_a_process_older_than_the_attempt() {
        use super::{AttemptSnapshot, PidfileReading, pid_identity_problem};

        let now = SystemTime::now();
        let reading = PidfileReading {
            pid: 42,
            modified: Some(now),
        };
        let attempt = AttemptSnapshot {
            started: now,
            pid_before: None,
            network: None,
        };
        // Created well before the attempt: not the process it started.
        let old = Some(now - Duration::from_secs(60));
        assert!(pid_identity_problem(&reading, Some(&attempt), old).is_some());
        // Created during the attempt: trusted.
        assert!(pid_identity_problem(&reading, Some(&attempt), Some(now)).is_none());
        // The same old process recorded before the attempt is the VM's own.
        let recorded = AttemptSnapshot {
            pid_before: Some(42),
            ..attempt
        };
        assert!(pid_identity_problem(&reading, Some(&recorded), old).is_none());
        // A pid created after the pidfile was written was recycled.
        let later = Some(now + Duration::from_secs(60));
        assert!(pid_identity_problem(&reading, None, later).is_some());
        // No creation time: identity cannot be proven either.
        assert!(pid_identity_problem(&reading, None, None).is_some());
    }

    /// A live QEMU behind a backdated pidfile is a recycled pid:
    /// reconciliation leaves it running and says it could not verify it.
    #[test]
    fn a_recycled_pid_is_reported_not_killed() {
        let root = reims_testkit::temp_root();
        let name = "vm1";
        let ctl_dir = super::ctl_vm_dir(root.path(), name);
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        let mut qemu = spawn_fake_qemu(root.path());
        let pid = qemu.id();
        let pidfile = ctl_dir.join("qemu.pid");
        std::fs::write(&pidfile, pid.to_string()).expect("qemu.pid");
        // The pidfile predates the process: exactly a pid recycled after it
        // was recorded.
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&pidfile)
            .expect("pidfile");
        file.set_times(
            std::fs::FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(60)),
        )
        .expect("backdate pidfile");
        drop(file);

        let client = super::CtlClient::at(root.path(), "test-engine");
        let outcome = client.reconcile_after_timeout(name);
        assert!(
            matches!(outcome, super::TimeoutReconciliation::Unverified(_)),
            "{outcome:?}"
        );
        assert!(
            reims_platform::qemu_process_is_alive(pid),
            "an unverified process must never be killed"
        );
        let _ = qemu.kill();
        let _ = qemu.wait();
    }

    /// A suspend migration owns the QMP socket for its whole flow: the quit
    /// fallback is best effort, so it is skipped (and later reported) instead
    /// of waiting for ownership.
    #[test]
    fn qmp_quit_is_skipped_while_a_migration_owns_the_socket() {
        use crate::qmp::{QmpSocketOwner, lock_for_test};

        let _session_lock = lock_for_test();
        let root = reims_testkit::temp_root();
        let client = super::CtlClient::at(root.path(), "test-engine");
        let (holding, held) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let owner = std::thread::spawn(move || {
            let socket = super::qmp_socket_path(root.path(), "vm1");
            let owner = QmpSocketOwner::try_acquire(&socket).expect("the QMP socket is free");
            holding.send(()).expect("announce ownership");
            released.recv().expect("wait for release");
            drop(owner);
        });
        held.recv_timeout(Duration::from_secs(5))
            .expect("the migration owns the socket");

        let started = Instant::now();
        assert_eq!(
            client.qmp_quit("vm1"),
            super::QmpQuit::SkippedBusy,
            "a quit that cannot take the socket is skipped, not queued"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the quit waited for the migration, took {:?}",
            started.elapsed()
        );

        release.send(()).expect("release the socket");
        owner.join().expect("owner thread");
    }

    /// When the current thread already owns the QMP socket (a stop flow that
    /// dialed it for a suspend or a session), the quit fallback must nest,
    /// not report another owner: only another thread's ownership is a busy
    /// skip.
    #[test]
    fn qmp_quit_nests_when_the_current_thread_owns_the_socket() {
        use crate::qmp::{QmpSocketOwner, lock_for_test};

        let _session_lock = lock_for_test();
        let root = reims_testkit::temp_root();
        let client = super::CtlClient::at(root.path(), "test-engine");
        // Hold the socket on this thread: a nested quit must proceed to the
        // best-effort connect (which fails for a missing socket, but is not
        // skipped as busy) instead of being refused.
        let socket = super::qmp_socket_path(root.path(), "vm1");
        let _owner = QmpSocketOwner::try_acquire(&socket).expect("the QMP socket is free");
        let outcome = client.qmp_quit("vm1");
        assert_ne!(
            outcome,
            super::QmpQuit::SkippedBusy,
            "a nested quit must not report another owner, got {outcome:?}"
        );
    }

    /// A Stream start runs `reims-ctl start <name> --headless --extra-args
    /// <fragment> --env <pair>` and leaves the registration's persisted
    /// `extra_args` untouched (per-start flags are never saved).
    #[cfg(unix)]
    #[test]
    fn start_stream_passes_headless_extra_args_and_env_without_saving_them() {
        use crate::stream_profile::StreamFragment;
        use reims_engine_mgr::{Tool, tool};

        let root = reims_testkit::temp_root();
        let name = "vm1";
        let ctl_dir = super::ctl_vm_dir(root.path(), name);
        std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
        std::fs::create_dir_all(root.path().join("vms").join(name)).expect("vm dir");
        let registered = "extra_args = [\"-L\", \"C:/engines/e/share/qemu\"]\n";
        std::fs::write(ctl_dir.join("vm.toml"), registered).expect("vm.toml");
        let calls = root.path().join("calls.log");
        let bin = tool(root.path(), "test-engine", Tool::ReimsCtl);
        let bin_dir = bin.parent().expect("bin dir");
        std::fs::create_dir_all(bin_dir).expect("bin dir");
        reims_testkit::write_executable(
            bin_dir,
            "reims-ctl",
            "",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\nexit 0\n",
                calls.display()
            ),
        );
        let fragment = StreamFragment {
            extra_args: String::from(
                "-vnc unix:/tmp/vnc.sock,password=on,display=gfx \
                 -set drive.disk.detect-zeroes=on",
            ),
            env: vec![String::from("KEY=value")],
        };
        let client = super::CtlClient::at(root.path(), "test-engine");
        client
            .start_stream(name, &fragment)
            .expect("stub start succeeds");
        let logged = std::fs::read_to_string(&calls).expect("calls log");
        assert_eq!(
            logged.trim(),
            format!(
                "start {name} --headless --extra-args {} --env KEY=value",
                fragment.extra_args
            )
        );
        assert_eq!(
            std::fs::read_to_string(ctl_dir.join("vm.toml")).expect("vm.toml"),
            registered,
            "per-start Stream flags must not be persisted into vm.toml"
        );
        let launch_log =
            std::fs::read_to_string(root.path().join("vms").join(name).join("vm-launch.log"))
                .expect("launch log");
        assert!(launch_log.is_empty(), "successful start logs empty output");
    }
}
