//! Unattended-install (recovery-only) messages: form toggles, worker
//! control (start/pause/resume/stop) and tick-adopted progress.
//!
//! Starting goes through the production worker in
//! [`crate::autoinstall::worker`]: spawning it is non-blocking (its own
//! thread drives the runner), so Start returns at once and the tick's
//! registry poll adopts its snapshots into [`crate::AutoinstallUiState`]
//! (see `tick.rs`). Pause/resume/stop ride the handle's control flags;
//! a resume whose worker already parked for the user (its thread is
//! done) respawns, and the runner resumes from the checkpoint.

use iced::Task;

use crate::ui::theme::Notice;
use crate::{Message, Studio, set_vm_autoinstall};

/// The intent the Start/Resume paths drive: the saved config's when the
/// VM exists (the panel toggles persist there at once), else the
/// wizard form's.
fn effective_config(studio: &Studio) -> Option<reims_core::contracts::AutoInstallConfig> {
    studio
        .vm_config
        .as_ref()
        .and_then(|config| config.autoinstall.clone())
        .or_else(|| studio.form.autoinstall_config())
}

/// Spawns the production worker for the active VM and adopts its first
/// status. Every refusal is an honest, localized no-go (checked in the
/// order a user would fix them); `Err` carries the i18n key.
pub(super) fn spawn_autoinstall_worker(studio: &mut Studio) -> Result<(), &'static str> {
    if studio.suspend.info.is_some() {
        return Err("act-autoinstall-suspended");
    }
    if !studio.vm.launched {
        return Err("act-autoinstall-vm-stopped");
    }
    let Some(config) = effective_config(studio) else {
        return Err("act-autoinstall-no-config");
    };
    if !config.sla_accepted {
        return Err("act-autoinstall-sla-required");
    }
    let Some(engine_id) = studio.engine_id().map(str::to_owned) else {
        return Err("act-autoinstall-no-engine");
    };
    let root = studio.portable_root.clone();
    let name = studio.vm.name.clone();
    let vm_dir = root.join("vms").join(&name);
    let saved = crate::load_vm_config(&root, &name).or_else(|| studio.vm_config.clone());
    let disk = saved.as_ref().map_or_else(
        || vm_dir.join("disk.qcow2"),
        |config| crate::disk::vm_disk_path(&root, &name, config),
    );
    let handle =
        crate::autoinstall::worker::spawn_worker(crate::autoinstall::worker::WorkerParams {
            vm_name: name.clone(),
            vm_dir,
            qmp_socket: crate::autoinstall::worker::qmp_socket_for(&root, &name),
            qemu_img: reims_engine_mgr::tool(&root, &engine_id, reims_engine_mgr::Tool::QemuImg),
            disk,
            locale: studio.locale.active,
            config,
            root,
            engine_id,
            gpu_select: studio.gpu.select.clone(),
        });
    studio.autoinstall.apply_view(name, handle.status());
    // The fresh handle reads Idle until the runner's first transition
    // lands a poll later; busy keeps the tick (and fast tick) on it.
    studio.autoinstall.busy = true;
    Ok(())
}

/// Whether the tick should auto-spawn the worker for a first launch:
/// the VM is running, its saved config carries an accepted
/// autoinstall intent, no worker is registered, and no checkpoint
/// exists yet (the run was never started). Every later state —
/// gate-paused, paused-for-user, cancelled, finished — stays an
/// explicit panel action so automation never fights the user.
pub(super) fn autostart_pending(studio: &Studio) -> bool {
    studio.vm.launched
        && studio.suspend.info.is_none()
        && crate::autoinstall::worker(&studio.vm.name).is_none()
        && studio
            .vm_config
            .as_ref()
            .and_then(|config| config.autoinstall.as_ref())
            .is_some_and(|config| config.sla_accepted)
        && !crate::autoinstall::checkpoint_path(
            &studio.portable_root.join("vms").join(&studio.vm.name),
        )
        .exists()
}

/// Persists the just-toggled form fields into an existing VM config
/// (the Settings/panel pattern: in the wizard the form alone rides the
/// creation job). An enabled-but-unaccepted intent is refused by the
/// contract, so it reverts the toggle instead of leaving the form
/// claiming a state the saved config does not hold.
fn persist_autoinstall_form(studio: &mut Studio, previous: (bool, bool)) {
    if studio.vm_config.is_none() {
        return;
    }
    let candidate = studio.form.autoinstall_config();
    let revert = |studio: &mut Studio| {
        studio.form.autoinstall_enabled = previous.0;
        studio.form.autoinstall_sla_accepted = previous.1;
    };
    if candidate
        .as_ref()
        .is_some_and(|config| !config.sla_accepted)
    {
        revert(studio);
        let text = studio.locale.tr("act-autoinstall-sla-required");
        studio.status = Notice::error(text.clone());
        studio.push_log(text);
        return;
    }
    match set_vm_autoinstall(studio, candidate) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr("act-autoinstall-saved"));
            studio.push_log(studio.locale.tr("act-autoinstall-saved-log"));
        }
        Err(error) => {
            revert(studio);
            let text = studio
                .locale
                .tr_error("act-autoinstall-not-saved", error.to_string());
            studio.status = Notice::error(text.clone());
            studio.push_log(text);
        }
    }
}

/// Unattended-install messages (routed with the VM domain).
pub(super) fn on_autoinstall(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::ToggleAutoInstall(on) => {
            let previous = (
                studio.form.autoinstall_enabled,
                studio.form.autoinstall_sla_accepted,
            );
            studio.form.autoinstall_enabled = on;
            persist_autoinstall_form(studio, previous);
            Task::none()
        }
        Message::ToggleAutoInstallSla(on) => {
            let previous = (
                studio.form.autoinstall_enabled,
                studio.form.autoinstall_sla_accepted,
            );
            studio.form.autoinstall_sla_accepted = on;
            persist_autoinstall_form(studio, previous);
            Task::none()
        }
        Message::AutoInstallStart => {
            if studio.autoinstall.is_running() {
                studio.status = Notice::info(studio.locale.tr("act-autoinstall-already-running"));
                return Task::none();
            }
            match spawn_autoinstall_worker(studio) {
                Ok(()) => {
                    let name = studio.vm.name.clone();
                    studio.status = Notice::success(studio.locale.tr("act-autoinstall-started"));
                    studio.push_log(studio.locale.tr_args(
                        "act-autoinstall-started-log",
                        &crate::i18n::make_args([("name", crate::i18n::str_arg(&name))]),
                    ));
                }
                Err(key) => {
                    let text = studio.locale.tr(key);
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                }
            }
            Task::none()
        }
        Message::AutoInstallPause => {
            if crate::autoinstall::set_paused(&studio.vm.name, true) {
                studio.status = Notice::info(studio.locale.tr("act-autoinstall-paused"));
            } else {
                studio.status = Notice::error(studio.locale.tr("act-autoinstall-no-worker"));
            }
            Task::none()
        }
        Message::AutoInstallResume => {
            let name = studio.vm.name.clone();
            let gate_paused =
                crate::autoinstall::worker(&name).is_some_and(|handle| handle.is_paused());
            if crate::autoinstall::set_paused(&name, false) && gate_paused {
                studio.status = Notice::success(studio.locale.tr("act-autoinstall-resumed"));
                return Task::none();
            }
            // No gate-parked worker: either none runs yet, or the last
            // one parked for the user and its thread is done. Both
            // resume by spawning — the runner reorients from the
            // checkpoint (paused-for-user retries at Recovery).
            match spawn_autoinstall_worker(studio) {
                Ok(()) => {
                    studio.status = Notice::success(studio.locale.tr("act-autoinstall-resumed"));
                }
                Err(key) => {
                    let text = studio.locale.tr(key);
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                }
            }
            Task::none()
        }
        Message::AutoInstallStop => {
            if crate::autoinstall::request_cancel(&studio.vm.name) {
                studio.status = Notice::info(studio.locale.tr("act-autoinstall-stopped"));
            } else {
                studio.status = Notice::error(studio.locale.tr("act-autoinstall-no-worker"));
            }
            Task::none()
        }
        Message::AutoInstallProgress { vm_name, view } => {
            if vm_name == studio.vm.name {
                studio.autoinstall.apply_view(vm_name, view);
            }
            Task::none()
        }
        _ => Task::none(),
    }
}

#[cfg(test)]
mod tests {
    use super::on_autoinstall;
    use crate::Message;
    use crate::autoinstall::{RunStatus, Stage, StatusView};
    use reims_core::contracts::AutoInstallConfig;
    use reims_core::prelude::VmConfig;

    /// A studio with a saved, SLA-accepted autoinstall intent and a
    /// launched VM — the panel Start path's happy fixture. The error
    /// keys are localized by the handler, so no engine bundle is
    /// needed beyond the recorded id the spawn only names in a path.
    fn autoinstall_ready_studio(root: &std::path::Path) -> crate::Studio {
        let mut studio = crate::test_support::boot_with_root(root);
        let mut config = VmConfig::new(studio.vm.name.clone());
        config.autoinstall = Some(AutoInstallConfig::recovery_only());
        studio.vm_config = Some(config);
        studio.vm.launched = true;
        studio.installed_engine_id = Some(String::from("test-engine"));
        studio
    }

    fn view(status: RunStatus, stage: Stage) -> StatusView {
        StatusView {
            stage,
            status,
            message: String::from("m"),
            pause_reason: None,
            finish_done: false,
            updated_at: String::from("2026-12-13T10:00:00Z"),
        }
    }

    #[test]
    fn progress_adopts_the_snapshot_and_clears_busy_at_rest() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        let name = studio.vm.name.clone();

        let _ = on_autoinstall(
            &mut studio,
            Message::AutoInstallProgress {
                vm_name: name.clone(),
                view: view(RunStatus::Running, Stage::InstallWait),
            },
        );
        assert!(studio.autoinstall.busy);
        assert!(studio.autoinstall.is_running());

        // A gate-paused view (runnable stage, paused status) stays busy.
        let _ = on_autoinstall(
            &mut studio,
            Message::AutoInstallProgress {
                vm_name: name.clone(),
                view: view(RunStatus::Paused, Stage::InstallWait),
            },
        );
        assert!(studio.autoinstall.busy);
        assert!(!studio.autoinstall.is_running());

        // The Setup Assistant boundary is a resting stage: not busy.
        let _ = on_autoinstall(
            &mut studio,
            Message::AutoInstallProgress {
                vm_name: name.clone(),
                view: view(RunStatus::Paused, Stage::SetupAssistant),
            },
        );
        assert!(!studio.autoinstall.busy);

        // Another VM's snapshot never lands.
        let _ = on_autoinstall(
            &mut studio,
            Message::AutoInstallProgress {
                vm_name: String::from("somebody-else"),
                view: view(RunStatus::Running, Stage::InstallWait),
            },
        );
        assert_eq!(
            studio.autoinstall.snapshot.expect("snapshot").stage,
            Stage::SetupAssistant
        );
    }

    #[test]
    fn start_registers_a_worker_and_marks_busy() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = autoinstall_ready_studio(directory.path());
        // A VM-unique registry key: the registry is process-global and
        // tests run in parallel threads.
        studio.vm.name = String::from("autoinstall-start-test");
        let name = studio.vm.name.clone();
        // A previous test's worker for the same default VM name must not
        // leak its paused/cancelled flags into this one.
        let _ = crate::autoinstall::unregister(&name);

        let _ = on_autoinstall(&mut studio, Message::AutoInstallStart);
        assert!(studio.autoinstall.busy, "start marks the worker busy");
        assert!(
            crate::autoinstall::worker(&name).is_some(),
            "start registers the worker"
        );
        // Stop it again so the spawned thread (which cannot capture a
        // real guest here) parks cancelled instead of lingering.
        let _ = on_autoinstall(&mut studio, Message::AutoInstallStop);
        assert!(
            crate::autoinstall::worker(&name)
                .expect("worker")
                .is_cancelled()
        );
        let _ = crate::autoinstall::unregister(&name);
    }

    #[test]
    fn start_refuses_a_stopped_vm_without_registering() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = autoinstall_ready_studio(directory.path());
        studio.vm.name = String::from("autoinstall-refuse-test");
        let name = studio.vm.name.clone();
        let _ = crate::autoinstall::unregister(&name);
        studio.vm.launched = false;

        let _ = on_autoinstall(&mut studio, Message::AutoInstallStart);
        assert!(!studio.autoinstall.busy);
        assert!(
            crate::autoinstall::worker(&name).is_none(),
            "a stopped VM registers no worker"
        );
    }

    #[test]
    fn autostart_pending_only_for_a_never_started_launched_vm() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = autoinstall_ready_studio(directory.path());
        studio.vm.name = String::from("autoinstall-pending-test");
        let name = studio.vm.name.clone();
        let _ = crate::autoinstall::unregister(&name);

        // Launched + saved SLA-accepted intent + no checkpoint: pending.
        assert!(super::autostart_pending(&studio));
        // A checkpoint from any earlier run (paused/cancelled/finished)
        // makes every later start explicit again.
        let vm_dir = directory.path().join("vms").join(&name);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let checkpoint = crate::autoinstall::runner::Checkpoint::new(
            crate::autoinstall::Stage::Preflight,
            "2026-12-14T00:00:00Z",
        );
        checkpoint
            .save(&crate::autoinstall::checkpoint_path(&vm_dir))
            .expect("checkpoint");
        assert!(!super::autostart_pending(&studio));
        // A stopped VM never autostarts either.
        let _ = std::fs::remove_file(crate::autoinstall::checkpoint_path(&vm_dir));
        studio.vm.launched = false;
        assert!(!super::autostart_pending(&studio));
    }
}
