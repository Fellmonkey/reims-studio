//! VM lifecycle commands: start, stop, force-stop, delete and the
//! post-register `set` follow-ups.

use std::process::{Child, Command, Output};
use std::time::{Duration, Instant};

use reims_engine_mgr::{Tool, tool};

use crate::error::{AppError, AppResult};
use crate::output::{combined, stderr, stdout};

use super::launch::{delete_help_supports_keep_files, write_vm_launch_log};
use super::{
    ASPECT_LOCK_ENV, CtlClient, HOST_DROP_TOKEN_ENV, HOST_DROP_URL_ENV, ctl_registered_displays,
    ctl_registered_resolution, ctl_vm_dir, delete_args, host_drop_env_enabled, plain_absolute_arg,
    qmp_socket_path, resume_resolution_update, wait_qemu_dead,
};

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
        self.ensure_bin()?;
        if !ctl_vm_dir(&self.root, name).join("vm.toml").is_file() {
            return Err(AppError::Ctl(String::from(
                "VM is not registered in reims-ctl yet",
            )));
        }
        self.heal_clone_backing(name)?;
        let mut command = self.command();
        command.args(super::argv::start_args(name));
        if set_legacy_aspect_lock_env {
            command.env(ASPECT_LOCK_ENV, "1");
        }
        // Host-drop: a capable engine whose VM opted in learns where
        // to report drops onto its window (see `host_drop_env_enabled`
        // for why the env goes out even without a GUI bridge).
        let drop_enabled = host_drop_env_enabled(
            crate::engine_supports_host_drop(&self.root, &self.engine_id),
            crate::load_vm_config(&self.root, name).is_some_and(|config| config.drop_to_guest),
        );
        if drop_enabled {
            command.env(
                HOST_DROP_URL_ENV,
                format!(
                    "http://127.0.0.1:{}/host-drop",
                    crate::bridge_port_in(&self.root)
                ),
            );
            // Same persisted token file `start_bridge` installs.
            command.env(
                HOST_DROP_TOKEN_ENV,
                crate::host_drop_token(&self.root.join("vms").join(name)),
            );
        }
        let output = Self::bounded_output(&mut command, super::CTL_ACTION_TIMEOUT)
            .map_err(|error| AppError::Ctl(format!("cannot start VM with reims-ctl: {error}")))?;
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
        let disk = self.root.join("vms").join(name).join("disk.qcow2");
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
        let deadline = Instant::now() + STOP_GRACE;
        loop {
            if child.try_wait().ok().flatten().is_some()
                || !reims_platform::qemu_process_is_alive(pid)
            {
                break;
            }
            if Instant::now() >= deadline {
                self.qmp_quit(name);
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
            return Err(AppError::Ctl(String::from(
                "VM did not stop after graceful shutdown and QMP quit",
            )));
        }
        // QEMU is gone: its packetbridge listeners must not outlive it.
        crate::vm::close_network_session(name);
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
        /// How long the forced power-off gets to take QEMU down.
        const FORCE_STOP_TIMEOUT: Duration = Duration::from_secs(15);
        let Some(pid) = self.qemu_pid(name) else {
            crate::vm::close_network_session(name);
            return Ok(String::from("VM stopped"));
        };
        if !reims_platform::qemu_process_is_alive(pid) {
            crate::vm::close_network_session(name);
            return Ok(String::from("VM stopped"));
        }
        self.ensure_bin()?;
        let mut child = self
            .command()
            .args(super::argv::stop_force_args(name))
            .spawn()
            .map_err(|error| AppError::Ctl(format!("cannot force-stop VM: {error}")))?;
        if !wait_qemu_dead(pid, FORCE_STOP_TIMEOUT) {
            self.qmp_quit(name);
            let _ = wait_qemu_dead(pid, Duration::from_secs(5));
        }
        // Reap the stop child with a bound, as in `stop`.
        let reap_deadline = Instant::now() + Duration::from_secs(15);
        while child.try_wait().ok().flatten().is_none() && Instant::now() < reap_deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        let output = reap_killed(&mut child);
        if reims_platform::qemu_process_is_alive(pid) {
            return Err(AppError::Ctl(String::from(
                "VM did not stop after force stop and QMP quit",
            )));
        }
        // QEMU is gone: close its packetbridge session too.
        crate::vm::close_network_session(name);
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

    /// Asks QEMU to exit over its QMP socket; failures are ignored because
    /// the caller re-checks liveness through the pidfile.
    fn qmp_quit(&self, name: &str) {
        let socket = qmp_socket_path(&self.root, name);
        if let Ok(mut reader) = crate::qmp::connect_unix(&socket, Duration::from_secs(3)) {
            // QEMU exits on quit; the reply may never arrive.
            let _ = crate::qmp::send(&mut reader, &serde_json::json!({ "execute": "quit" }));
        }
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
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// A running stop child is killed and reaped within the bound, and its
    /// (non-success) exit status is still reported.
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
        let started = Instant::now();
        let output = reap_killed(&mut child).expect("the killed child is reaped");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the reap must return promptly, took {:?}",
            started.elapsed()
        );
        assert!(!output.status.success(), "{:?}", output.status);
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
}
