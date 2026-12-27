//! VM lifecycle, snapshots and `reims-ctl` replies.

use iced::Task;
use reims_core::prelude::VmConfig;
use reims_engine_mgr::Tool;

use super::form::announce_applies_next_start;
use super::maybe_show_github_star_popup;
use super::shell::rerun_setup;
use super::snapshots::{
    list_snapshots_task, on_compact_disk, on_discard_suspend, on_mark_guest_expanded,
    on_resize_disk, on_resume_vm, on_snapshot_op, on_snapshot_vm, on_suspend_vm,
};
use crate::actions::ctl::{CtlClient, CtlReplyKind};
use crate::error::AppError;
use crate::snapshot::SnapshotOp;
use crate::state::{Job, Load};
use crate::ui::screens::dashboard;
use crate::ui::theme::{Notice, Tone};
use crate::{
    ActionKind, ActionResult, Message, Studio, VmConfirm, apply_post_install, finish_action,
    load_vm_config, render_command, start_bridge, start_vm_task, stop_bridge, vm_is_running,
};

/// Begins a VM start: refuses while the VM is being deleted, resumes a
/// suspended VM instead, ignores a launch that is already pending, and
/// otherwise registers the launch job and busy toast shared by a plain start
/// and a confirmed installer boot.
fn begin_start_vm(studio: &mut Studio) -> Task<Message> {
    // The dashboard disables Start while a deletion runs, but the reducer
    // path is reachable from the tray, hotkeys, the pipe and the CLI: a
    // launch would race the delete over the same registration, disk and
    // VM folder. Refuse before registering any job, with the reason in
    // both the status line and the log.
    if studio.vm.deleting {
        let text = studio
            .locale
            .tr_error("act-vm-did-not-start-status", "VM deletion is in progress");
        // A live key (not finished text) so the status follows a language
        // switch; the logged line keeps the resolved text.
        studio.status =
            Notice::key_error("act-vm-did-not-start-status", "VM deletion is in progress");
        studio.push_log(text);
        return Task::none();
    }
    if studio.suspend.info.is_some() {
        return on_resume_vm(studio);
    }
    if studio
        .pending_action
        .as_ref()
        .is_some_and(|job| matches!(job.kind, ActionKind::Launch | ActionKind::Restart))
    {
        return Task::none();
    }
    studio.pending_action = Some(Job::start(ActionKind::Launch));
    studio.toasts.busy(
        studio.locale.tr("act-starting-vm"),
        Some(studio.locale.tr("act-registering-launching")),
    );
    start_vm_task(studio, false)
}

/// VM lifecycle, snapshots and `reims-ctl` replies.
pub(super) fn on_vm(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::VmCreated(result) => {
            studio.toasts.clear_busy();
            let toast = finish_action(studio, ActionKind::Vm, ActionResult::of(&result));
            match result {
                Ok((config, host_settings_error)) => {
                    studio.vm_config = Some(config.clone());
                    let vm_args = || {
                        crate::i18n::make_args([
                            ("name", crate::i18n::str_arg(&config.name)),
                            ("ram", crate::i18n::num_arg(config.ram_mib)),
                            ("vcpus", crate::i18n::num_arg(u64::from(config.vcpus))),
                        ])
                    };
                    studio.push_log(studio.locale.tr_args("act-vm-saved-log", &vm_args()));
                    match host_settings_error {
                        None => {
                            studio.form.post_install_applied = true;
                            studio.push_log(studio.locale.tr("act-host-settings-applied-log"));
                        }
                        Some(error) => {
                            studio.push_log(
                                studio
                                    .locale
                                    .tr_error("act-host-settings-failed-log", error),
                            );
                        }
                    }
                    studio.toasts.retitle(
                        toast,
                        studio.locale.tr("act-vm-created-title"),
                        Some(studio.locale.tr_args("act-vm-created-desc", &vm_args())),
                    );
                    // Stay on step Configure so the Recovery checklist is visible
                    // before the installer starts downloading.
                    studio.form.vm_created = true;
                    // The wizard's name field is the explicit VM choice:
                    // remember it so the next boot keeps this VM.
                    super::persist_active_vm_pref(studio);
                    // An existing-disk VM has no installer to prepare: the
                    // import runs now and hands to the registering start
                    // on success, like `InstallerPrepared`. A raw
                    // passthrough has nothing to import — its access was
                    // already probed at creation — so it goes straight
                    // to the registering start the import success arms.
                    if studio.installer.kind == crate::InstallerKind::ExistingDisk
                        && !studio.form.raw_disk_passthrough
                    {
                        crate::start_disk_import_task(studio)
                    } else if studio.form.raw_disk_passthrough
                        && studio.installer.kind == crate::InstallerKind::ExistingDisk
                    {
                        studio.disk_import.state = crate::DiskImportState::Ready;
                        studio.pending_action = Some(Job::start(ActionKind::Launch));
                        studio.status =
                            Notice::info(studio.locale.tr("act-vm-registered-starting"));
                        studio.toasts.busy(
                            studio.locale.tr("act-starting-vm"),
                            Some(studio.locale.tr("act-registering-launching")),
                        );
                        start_vm_task(studio, true)
                    } else {
                        Task::none()
                    }
                }
                Err(error) => {
                    studio.status = Notice::error(
                        studio
                            .locale
                            .tr_error("act-vm-not-created-status", error.clone()),
                    );
                    studio.toasts.retitle(
                        toast,
                        studio.locale.tr("act-vm-not-created"),
                        Some(error),
                    );
                    Task::none()
                }
            }
        }
        Message::EjectInstaller => {
            if studio.suspend.info.is_some() {
                studio.status = Notice::error(studio.locale.tr("act-eject-suspended-first"));
                return Task::none();
            }
            match apply_post_install(studio) {
                Ok(()) => {
                    studio.installer.state = crate::InstallerState::Idle;
                    studio.snapshots.start_confirm_installer = false;
                    studio.status = Notice::success(studio.locale.tr("act-installer-ejected"));
                    studio.push_log(studio.locale.tr("act-installer-ejected-log"));
                    // The eject rewrites the saved attachment (and the
                    // scan policy) only; the running registration keeps
                    // its installer until the next start re-registers.
                    announce_applies_next_start(studio);
                }
                Err(error) => {
                    studio.status = Notice::error(studio.locale.tr_args(
                        "act-eject-failed",
                        &crate::i18n::make_args([(
                            "error",
                            crate::i18n::owned_arg(error.to_string()),
                        )]),
                    ));
                }
            }
            Task::none()
        }
        Message::BuildCommand => {
            match render_command(studio) {
                Ok(command) => {
                    studio.status = Notice::success(studio.locale.tr("act-command-rendered"));
                    studio.push_log(command);
                }
                Err(error) => {
                    studio.status = Notice::error(studio.locale.tr_args(
                        "act-command-failed",
                        &crate::i18n::make_args([(
                            "error",
                            crate::i18n::owned_arg(error.to_string()),
                        )]),
                    ));
                }
            }
            Task::none()
        }
        Message::StartVm => {
            if dashboard::installer_boot_warning(studio) {
                studio.snapshots.start_confirm_installer = true;
                return Task::none();
            }
            begin_start_vm(studio)
        }
        Message::ConfirmInstallerBoot => {
            studio.snapshots.start_confirm_installer = false;
            begin_start_vm(studio)
        }
        Message::CancelStartConfirm => {
            studio.snapshots.start_confirm_installer = false;
            Task::none()
        }
        Message::VmStarted(result) => {
            studio.toasts.clear_busy();
            let toast = finish_action(studio, ActionKind::Launch, ActionResult::of(&result));
            match result {
                Ok(config) => {
                    studio
                        .toasts
                        .retitle(toast, studio.locale.tr("act-vm-started-title"), None);
                    let message = studio.locale.tr("act-qemu-running-installer");
                    let stream_view = config.default_view_mode.stream_view();
                    vm_started_effects(studio, &config, &message, stream_view)
                }
                Err(error) => {
                    studio.vm.mark_stopped();
                    studio.vm.liveness_misses = 0;
                    studio.vm.launch_error = Some(error.clone());
                    studio.status = Notice::error(
                        studio
                            .locale
                            .tr_error("act-vm-did-not-start-status", error.clone()),
                    );
                    studio.toasts.retitle(
                        toast,
                        studio.locale.tr("act-vm-did-not-start"),
                        Some(error),
                    );
                    Task::none()
                }
            }
        }
        Message::StopVm => on_stop_vm(studio, CtlReplyKind::Stop),
        Message::RestartVm => on_restart_vm(studio),
        Message::AskForceStopVm => {
            studio.vm.vm_confirm = Some(VmConfirm::ForceStop);
            Task::none()
        }
        Message::ConfirmForceStopVm => {
            studio.vm.vm_confirm = None;
            on_stop_vm(studio, CtlReplyKind::ForceStop)
        }
        Message::AskDeleteVm => {
            studio.vm.vm_confirm = Some(VmConfirm::Delete);
            Task::none()
        }
        Message::ConfirmDeleteVm => on_delete_vm(studio),
        Message::CancelVmConfirm => {
            studio.vm.vm_confirm = None;
            Task::none()
        }
        Message::ToggleDeleteKeepFiles(keep) => {
            studio.vm.delete_keep_files = keep;
            Task::none()
        }
        Message::ToggleFullscreen => {
            // Dashboard, tray and hotkey all land here: flip the desired
            // state only — the tick applies it to the guest window and
            // derives the applied flag from the platform fact check.
            studio.vm.fullscreen_on = !studio.vm.fullscreen_on;
            Task::none()
        }
        Message::VmRestarted(result) => on_vm_restarted(studio, result),
        Message::VmDeleted(result) => on_vm_deleted(studio, result),
        Message::VmStatus => on_vm_status(studio),
        Message::SnapshotVm => on_snapshot_vm(studio),
        Message::ListSnapshots => list_snapshots_task(studio),
        Message::SnapshotsListed(result) => {
            match result {
                Ok(mut list) => {
                    list.snapshots.reverse();
                    studio.snapshots.pending_resize =
                        list.pending_resize
                            .as_ref()
                            .map(|marker| crate::PendingResizeView {
                                current_bytes: list.disk_virtual_bytes,
                                marker: marker.clone(),
                            });
                    // The compact checkbox starts from the image's own
                    // extended-L2 state, falling back to the saved
                    // preference when qemu-img did not report one.
                    studio.snapshots.extended_l2 = list.extended_l2.unwrap_or_else(|| {
                        studio
                            .vm_config
                            .as_ref()
                            .is_some_and(|config| config.disk_extended_l2)
                    });
                    studio.snapshots.list = Load::Ready(list);
                }
                Err(error) => {
                    studio.push_log(
                        studio
                            .locale
                            .tr_error("act-snap-list-failed-log", error.clone()),
                    );
                    studio.snapshots.pending_resize = None;
                    studio.snapshots.list = Load::Failed(error);
                }
            }
            Task::none()
        }
        Message::AskRestoreSnapshot(name) => {
            studio.snapshots.confirm = Some(crate::SnapshotConfirm::Restore(name));
            Task::none()
        }
        Message::AskDeleteSnapshot(name) => {
            studio.snapshots.confirm = Some(crate::SnapshotConfirm::Delete(name));
            Task::none()
        }
        Message::CancelSnapshotConfirm => {
            studio.snapshots.confirm = None;
            Task::none()
        }
        Message::RestoreSnapshot(name) => on_snapshot_op(studio, SnapshotOp::Restore, name),
        Message::DeleteSnapshot(name) => on_snapshot_op(studio, SnapshotOp::Delete, name),
        Message::SuspendVm => on_suspend_vm(studio),
        Message::SuspendFinished(result) => {
            studio.suspend.busy = false;
            studio.toasts.clear_busy();
            match result {
                Ok(info) => {
                    stop_bridge(studio);
                    studio.vm.mark_stopped();
                    studio.reset_vm_run_state();
                    // No QEMU runs any more: the cold-adoption record is stale.
                    crate::vm::clear_runtime_record(&studio.portable_root, &studio.vm.name);
                    let text = studio.locale.tr_args(
                        "act-suspended-status",
                        &crate::i18n::make_args([(
                            "size",
                            crate::i18n::owned_arg(crate::ui::format::bytes(info.vmstate_size)),
                        )]),
                    );
                    studio.suspend.info = Some(info);
                    studio.status = Notice::success(text.clone());
                    studio.push_log(text);
                }
                Err(error) => {
                    let text = studio.locale.tr_error("act-suspend-failed", error.clone());
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                }
            }
            Task::none()
        }
        Message::ResumeVm => on_resume_vm(studio),
        Message::ResumeFinished(result) => {
            studio.suspend.busy = false;
            studio.toasts.clear_busy();
            match result {
                Ok(()) => {
                    studio.suspend.info = None;
                    let config = load_vm_config(&studio.portable_root, &studio.vm.name)
                        .unwrap_or_else(|| VmConfig::new(studio.vm.name.clone()));
                    let message = studio.locale.tr("act-vm-resumed-msg");
                    vm_started_effects(studio, &config, &message, None)
                }
                Err(error) => {
                    studio.vm.launch_error = Some(error.clone());
                    let text = studio.locale.tr_error("act-resume-failed", error.clone());
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                    Task::none()
                }
            }
        }
        Message::DiscardSuspend => on_discard_suspend(studio),
        Message::CompactDisk => on_compact_disk(studio),
        Message::ToggleExtendedL2(on) => {
            // One preference, two surfaces: the wizard checkbox (disk
            // creation) and the snapshots-card checkbox (compaction)
            // both drive it, so the two states never disagree.
            studio.snapshots.extended_l2 = on;
            studio.form.disk_extended_l2 = on;
            Task::none()
        }
        Message::CompactFinished(result) => {
            studio.snapshots.busy = false;
            studio.snapshots.compacting = false;
            studio.toasts.clear_busy();
            match result {
                Ok(compacted) => {
                    let text = studio.locale.tr_args(
                        "act-compacted-status",
                        &crate::i18n::make_args([
                            (
                                "reclaimed",
                                crate::i18n::owned_arg(crate::ui::format::bytes(
                                    compacted.reclaimed_bytes,
                                )),
                            ),
                            (
                                "before",
                                crate::i18n::owned_arg(crate::ui::format::bytes(
                                    compacted.before_bytes,
                                )),
                            ),
                            (
                                "after",
                                crate::i18n::owned_arg(crate::ui::format::bytes(
                                    compacted.after_bytes,
                                )),
                            ),
                        ]),
                    );
                    studio.status = Notice::success(text.clone());
                    studio.push_log(text);
                    // The rewritten image's extended-L2 state becomes the
                    // saved preference for future creations/compactions.
                    if studio.vm_config.is_some()
                        && studio.vm_config.as_ref().is_some_and(|config| {
                            config.disk_extended_l2 != compacted.extended_l2_enabled
                        })
                        && let Err(error) =
                            crate::set_vm_disk_extended_l2(studio, compacted.extended_l2_enabled)
                    {
                        studio.push_log(error.to_string());
                    }
                    if compacted.extended_l2_enabled {
                        studio.push_log(studio.locale.tr("act-compacted-l2-log"));
                    }
                    list_snapshots_task(studio)
                }
                Err(error) => {
                    let text = studio
                        .locale
                        .tr_error("act-compaction-failed", error.clone());
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                    Task::none()
                }
            }
        }
        Message::AskResizeDisk => {
            studio.snapshots.resize_open = true;
            Task::none()
        }
        Message::CancelResizeDisk => {
            studio.snapshots.resize_open = false;
            Task::none()
        }
        Message::ResizeDiskConfirmed => on_resize_disk(studio),
        Message::MarkGuestExpanded => on_mark_guest_expanded(studio),
        Message::ResizeFinished(result) => on_resize_finished(studio, result),
        Message::SnapshotFinished { op, name, result } => {
            studio.snapshots.busy = false;
            studio.snapshots.confirm = None;
            studio.toasts.clear_busy();
            match result {
                Ok(summary) => {
                    if op == SnapshotOp::Create {
                        studio.snapshots.name.clear();
                    }
                    studio.status = Notice::success(summary.clone());
                    studio.push_log(summary);
                    list_snapshots_task(studio)
                }
                Err(error) => {
                    let verb_key = match op {
                        SnapshotOp::Create => "act-snap-verb-create",
                        SnapshotOp::Restore => "act-snap-verb-restore",
                        SnapshotOp::Delete => "act-snap-verb-delete",
                    };
                    let text = studio.locale.tr_args(
                        "act-snap-failed",
                        &crate::i18n::make_args([
                            ("verb", crate::i18n::owned_arg(studio.locale.tr(verb_key))),
                            ("error", crate::i18n::owned_arg(error.clone())),
                        ]),
                    );
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                    let _ = name;
                    Task::none()
                }
            }
        }
        Message::VmCommandDone { kind, result } => on_vm_command_done(studio, kind, result),
        Message::StreamTaskDone { action, vm, result } => {
            crate::stream_session::on_task_done(studio, action, &vm, result);
            Task::none()
        }
        Message::CreateArmVm => on_create_arm_vm(studio),
        Message::ToggleAutoInstall(_)
        | Message::ToggleAutoInstallSla(_)
        | Message::AutoInstallStart
        | Message::AutoInstallPause
        | Message::AutoInstallResume
        | Message::AutoInstallStop
        | Message::AutoInstallProgress { .. } => {
            super::autoinstall::on_autoinstall(studio, message)
        }
        _ => Task::none(),
    }
}

/// Applies host-side CPU tuning to the freshly started QEMU process: safe
/// affinity (P-cores when there is headroom, P+E otherwise), EcoQoS opt-out
/// and memory priority 5. Runs off the UI thread; failures land in the log.
fn vm_tuning_task(studio: &Studio) -> Task<Message> {
    let vcpus = studio.form.vcpus.trim().parse::<usize>().unwrap_or(1);
    let locale = studio.locale.active;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let Some(pid) = reims_platform::find_qemu_pid() else {
                    return Err(crate::i18n::Translator::new(locale).format("act-qemu-not-found"));
                };
                reims_platform::tune_qemu_process(pid, vcpus).map_err(|error| error.to_string())
            })
            .await
            .unwrap_or_else(|error| Err(format!("tuning task failed: {error}")))
        },
        Message::VmTuningDone,
    )
}

/// `reims-ctl stop` (or `--force` for a force-stop) on a worker thread:
/// one spawn path for both stop kinds, the reply kind riding along so the
/// completion handler resets the run state either way.
fn on_stop_vm(studio: &mut Studio, kind: CtlReplyKind) -> Task<Message> {
    crate::stream_session::shutdown_active(studio);
    let client = CtlClient::at(
        studio.portable_root.clone(),
        studio.installed_engine_id.clone().unwrap_or_default(),
    );
    let name = studio.vm.name.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || match kind {
                CtlReplyKind::ForceStop => client.stop_force(&name),
                _ => client.stop(&name),
            })
            .await
            {
                Ok(result) => result,
                Err(error) => Err(AppError::Task(error.to_string())),
            }
        },
        move |result| Message::VmCommandDone {
            kind,
            result: result.map_err(|error| error.to_string()),
        },
    )
}

/// Restarts the running VM: stops it gracefully, then starts it again, on
/// a worker thread. A suspended VM is refused (resume it first) and a
/// launch/restart already in flight ignores the click.
fn on_restart_vm(studio: &mut Studio) -> Task<Message> {
    if studio.suspend.info.is_some() {
        studio.status = Notice::error(studio.locale.tr("act-resume-first-restart"));
        return Task::none();
    }
    if studio
        .pending_action
        .as_ref()
        .is_some_and(|job| matches!(job.kind, ActionKind::Launch | ActionKind::Restart))
    {
        return Task::none();
    }
    let job = crate::VmRestartJob {
        start: crate::VmStartJob {
            root: studio.portable_root.clone(),
            name: studio.vm.name.clone(),
            engine_id: studio.engine_id().unwrap_or_default().to_owned(),
            installer_kind: studio.installer.kind,
            gpu_select: studio.gpu.select.clone(),
            register: false,
        },
    };
    crate::stream_session::shutdown_active(studio);
    let was_running = studio.vm.launched;
    studio.pending_action = Some(Job::start(ActionKind::Restart));
    studio.toasts.busy(
        studio.locale.tr("act-restarting-vm"),
        Some(studio.locale.tr("act-registering-launching")),
    );
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || crate::restart_vm_sync(&job)).await {
                Ok(result) => result,
                Err(error) => Err(crate::VmRestartError {
                    message: format!("restart task failed: {error}"),
                    was_running,
                    stopped: false,
                    suspended: false,
                }),
            }
        },
        Message::VmRestarted,
    )
}

/// Applies a finished restart: success marks the VM running like a plain
/// start; a failure that already stopped the VM (or a VM that never ran)
/// lands in the stopped state with the launch error, while a failed stop
/// leaves the still-running VM untouched.
fn on_vm_restarted(
    studio: &mut Studio,
    result: Result<crate::VmRestartOutcome, crate::VmRestartError>,
) -> Task<Message> {
    studio.toasts.clear_busy();
    let toast = finish_action(studio, ActionKind::Restart, ActionResult::of(&result));
    match result {
        Ok(outcome) => {
            studio
                .toasts
                .retitle(toast, studio.locale.tr("act-vm-started-title"), None);
            let message = studio.locale.tr("act-vm-started-title");
            let stream_view = outcome.config.default_view_mode.stream_view();
            vm_started_effects(studio, &outcome.config, &message, stream_view)
        }
        Err(error) => {
            if error.stopped || !error.was_running {
                stop_bridge(studio);
                studio.vm.mark_stopped();
                studio.reset_vm_run_state();
                studio.vm.launch_error = Some(error.message.clone());
                // The old instance was stopped (or never ran): its record
                // must not be adopted by a later launcher.
                crate::vm::clear_runtime_record(&studio.portable_root, &studio.vm.name);
            }
            studio.status = Notice::error(
                studio
                    .locale
                    .tr_error("act-vm-did-not-start-status", error.message.clone()),
            );
            studio.toasts.retitle(
                toast,
                studio.locale.tr("act-vm-did-not-start"),
                Some(error.message),
            );
            Task::none()
        }
    }
}

/// Deletes the stopped VM on a worker thread (registration and saved state
/// always, the `vms/<name>` folder unless files are kept). The running and
/// busy guards refuse before anything spawns; the bridge stops first so
/// the guest cannot keep syncing into a folder that is about to vanish.
fn on_delete_vm(studio: &mut Studio) -> Task<Message> {
    if vm_is_running(studio) {
        studio.vm.vm_confirm = None;
        studio.status = Notice::error(studio.locale.tr("act-stop-vm-delete"));
        return Task::none();
    }
    if studio.vm.deleting
        || studio.snapshots.busy
        || studio.suspend.busy
        || studio
            .pending_action
            .as_ref()
            .is_some_and(|job| matches!(job.kind, ActionKind::Launch | ActionKind::Restart))
    {
        studio.vm.vm_confirm = None;
        return Task::none();
    }
    crate::stream_session::shutdown_active(studio);
    stop_bridge(studio);
    studio.vm.vm_confirm = None;
    studio.vm.deleting = true;
    studio
        .toasts
        .busy(studio.locale.tr("act-deleting-vm"), None);
    let root = studio.portable_root.clone();
    let name = studio.vm.name.clone();
    let engine = crate::catalog::recorded_engine_id(&studio.portable_root, &studio.vm.name);
    let keep_files = studio.vm.delete_keep_files;
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                crate::delete_vm_sync(&root, &name, engine.as_deref(), keep_files)
            })
            .await
            {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(format!("delete task failed: {error}")),
            }
        },
        Message::VmDeleted,
    )
}

/// Applies a finished deletion: on success the run state resets either
/// way; a full deletion also sends the launcher back through setup (there
/// is no VM left to show), while a keep-files deletion stays on the
/// dashboard and reloads the snapshot list.
fn on_vm_deleted(
    studio: &mut Studio,
    result: Result<crate::VmDeleteOutcome, String>,
) -> Task<Message> {
    studio.vm.vm_confirm = None;
    studio.vm.deleting = false;
    studio.toasts.clear_busy();
    match result {
        Ok(outcome) => {
            let text = studio.locale.tr("act-vm-deleted-log");
            studio.status = Notice::success(text.clone());
            studio.push_log(text);
            apply_vm_deleted(studio, outcome.keep_files)
        }
        Err(error) => {
            let text = studio.locale.tr_args(
                "act-delete-vm-failed",
                &crate::i18n::make_args([("error", crate::i18n::owned_arg(error))]),
            );
            studio.status = Notice::error(text.clone());
            studio.push_log(text);
            Task::none()
        }
    }
}

/// Applies a finished resize: on success the saved `disk_size_gib` follows
/// when the new size is a whole number of GiB (the parse guarantees that
/// for GiB specs; an MiB-grown size leaves the field alone, the qcow2 image
/// is the ground truth), the pending banner shows the APFS expansion still
/// owed in the guest, and the snapshot list refreshes both sizes.
fn on_resize_finished(
    studio: &mut Studio,
    result: Result<crate::disk::ResizeResult, String>,
) -> Task<Message> {
    studio.snapshots.busy = false;
    studio.snapshots.resizing = false;
    studio.toasts.clear_busy();
    match result {
        Ok(resized) => {
            const GIB: u64 = 1024 * 1024 * 1024;
            if resized.new_virtual_bytes % GIB == 0 {
                let gib = resized.new_virtual_bytes / GIB;
                match crate::set_vm_disk_size(studio, gib) {
                    Ok(()) => studio.form.disk_size_gib = gib.to_string(),
                    Err(error) => studio.push_log(error.to_string()),
                }
            }
            let marker = crate::disk::read_pending_resize(&resized.path).unwrap_or_else(|| {
                crate::disk::PendingResize {
                    old_virtual_bytes: resized.old_virtual_bytes,
                    new_virtual_bytes: resized.new_virtual_bytes,
                    state: crate::disk::RESIZE_STATE_HOST_DONE.to_owned(),
                    created_unix: 0,
                }
            });
            studio.snapshots.pending_resize = Some(crate::PendingResizeView {
                current_bytes: resized.new_virtual_bytes,
                marker,
            });
            let text = studio.locale.tr_args(
                "act-resized-status",
                &crate::i18n::make_args([
                    (
                        "before",
                        crate::i18n::owned_arg(crate::ui::format::bytes(resized.old_virtual_bytes)),
                    ),
                    (
                        "after",
                        crate::i18n::owned_arg(crate::ui::format::bytes(resized.new_virtual_bytes)),
                    ),
                ]),
            );
            studio.status = Notice::success(text.clone());
            studio.push_log(text);
            list_snapshots_task(studio)
        }
        Err(error) => {
            studio.status = Notice::error(error.clone());
            studio.push_log(error);
            Task::none()
        }
    }
}

/// Resets every piece of state that described the deleted VM. Shared by
/// the dashboard's own deletion and a CLI deletion reconciled over the
/// pipe (`Message::PipeCommandFinished`).
pub(super) fn apply_vm_deleted(studio: &mut Studio, keep_files: bool) -> Task<Message> {
    crate::stream_session::shutdown_active(studio);
    stop_bridge(studio);
    studio.vm.mark_stopped();
    studio.reset_vm_run_state();
    // The registration (and usually the folder) is gone; a kept-files
    // folder must not cold-adopt a VM that no longer exists.
    crate::vm::clear_runtime_record(&studio.portable_root, &studio.vm.name);
    studio.vm.launch_error = None;
    studio.suspend.info = None;
    studio.snapshots.list = Load::Idle;
    studio.preview.frame = None;
    if keep_files {
        list_snapshots_task(studio)
    } else {
        studio.vm_config = None;
        studio.installer.state = crate::InstallerState::Idle;
        studio.form.vm_created = false;
        rerun_setup(studio)
    }
}

/// Adopts a VM that is already running outside this launcher's own start
/// path (an external start, or a pipe-driven one): marks it launched with
/// its real start time, clears the stale stopped-state caches, and brings
/// the guest bridge up. Shared by the pidfile adopt probe and the pipe
/// completion so both reconcile exactly the same way.
pub(super) fn adopt_running_vm(
    studio: &mut Studio,
    started_at: std::time::Instant,
) -> Task<Message> {
    studio.vm.launched = true;
    studio.vm.started_at = Some(started_at);
    studio.vm.liveness_misses = 0;
    studio.vm.launch_error = None;
    studio.suspend.info = None;
    studio.vm.clear_guest_window_state();
    studio.push_log(studio.locale.tr("act-vm-adopted-log"));
    start_bridge(studio)
}

/// `reims-ctl show` on a worker thread.
fn on_vm_status(studio: &mut Studio) -> Task<Message> {
    let client = CtlClient::at(
        studio.portable_root.clone(),
        studio.installed_engine_id.clone().unwrap_or_default(),
    );
    let name = studio.vm.name.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || client.show(&name)).await {
                Ok(result) => result,
                Err(error) => Err(AppError::Task(error.to_string())),
            }
        },
        |result| Message::VmCommandDone {
            kind: CtlReplyKind::Status,
            result: result.map_err(|error| error.to_string()),
        },
    )
}

/// Marks a started or resumed VM running and starts its bridge, Stream
/// session (when the VM was started in the Stream profile) and tuning.
fn vm_started_effects(
    studio: &mut Studio,
    config: &VmConfig,
    message: &str,
    stream_view: Option<reims_core::prelude::StreamView>,
) -> Task<Message> {
    studio.vm_config = Some(config.clone());
    studio.vm.launched = true;
    studio.vm.started_at = Some(std::time::Instant::now());
    studio.vm.liveness_misses = 0;
    studio.vm.launch_error = None;
    studio.status = Notice::success(String::from(message));
    studio.push_log(String::from(message));
    // A successful VM start is the star popup's positive milestone:
    // record it for this session and let the eligibility predicate
    // decide (starred / cooldown still suppress it). This only reads
    // and stamps star state; the start flow below is untouched.
    studio.github_star.milestone_seen = true;
    maybe_show_github_star_popup(studio);
    let bridge = start_bridge(studio);
    let mut tasks = vec![bridge, vm_tuning_task(studio)];
    if let Some(view) = stream_view {
        let vm_name = studio.vm.name.clone();
        if let Err(error) = crate::stream_session::attach_session(studio, &vm_name, config, view) {
            tasks.push(crate::stream_session::fail_stream_start(
                studio, &vm_name, &error,
            ));
        }
    }
    Task::batch(tasks)
}

/// Reports a finished `reims-ctl` or snapshot command.
fn on_vm_command_done(
    studio: &mut Studio,
    kind: CtlReplyKind,
    result: Result<String, String>,
) -> Task<Message> {
    if kind == CtlReplyKind::ArmCreate {
        return match result {
            Ok(output) => {
                studio.status = Notice::success(studio.locale.tr("act-arm-created"));
                studio.push_log(format!("reims-ctl: {output}"));
                Task::none()
            }
            Err(error) => {
                studio.status = Notice::error(error);
                Task::none()
            }
        };
    }
    match result {
        Ok(reply) => {
            if kind == CtlReplyKind::Status {
                studio.vm.status = Some(reply.clone());
            }
            if matches!(kind, CtlReplyKind::Stop | CtlReplyKind::ForceStop) {
                crate::stream_session::shutdown_active(studio);
                stop_bridge(studio);
                studio.vm.mark_stopped();
                // The last frame stays visible; a QMP error from the shutdown
                // is not a preview failure and must not be shown as one, so
                // the reset clears `preview.error` (kept in `reset_vm_run_state`).
                studio.reset_vm_run_state();
                // QEMU is gone: a later launcher must not adopt this record.
                crate::vm::clear_runtime_record(&studio.portable_root, &studio.vm.name);
            }
            studio.notify(
                Tone::Success,
                studio.locale.tr_args(
                    "act-ctl-reply",
                    &crate::i18n::make_args([
                        (
                            "label",
                            crate::i18n::owned_arg(kind.success_label(&studio.locale.translator)),
                        ),
                        ("reply", crate::i18n::owned_arg(reply)),
                    ]),
                ),
            );
        }
        Err(error) => {
            studio.notify(
                Tone::Error,
                studio.locale.tr_args(
                    "act-ctl-failed",
                    &crate::i18n::make_args([
                        (
                            "label",
                            crate::i18n::owned_arg(kind.label(&studio.locale.translator)),
                        ),
                        ("error", crate::i18n::owned_arg(error)),
                    ]),
                ),
            );
        }
    }
    Task::none()
}

/// Creates the arm64 VM with the bundled `reims-ctl` (Linux only).
fn on_create_arm_vm(studio: &mut Studio) -> Task<Message> {
    if !crate::vm::arm64_vm_supported() {
        studio.status = Notice::error(studio.locale.tr("act-arm-needs-host"));
        return Task::none();
    }
    let Some(engine_id) = studio.engine_id().map(str::to_owned) else {
        studio.status = Notice::error(studio.locale.tr("act-install-engine-first"));
        return Task::none();
    };
    // Platform file names (`.exe` on Windows, bare names on Linux) through
    // the engine layout helper: the handler can never name the wrong path.
    let ctl = reims_engine_mgr::tool(&studio.portable_root, &engine_id, Tool::ReimsCtl);
    let util = reims_engine_mgr::tool(&studio.portable_root, &engine_id, Tool::ReimsUtil);
    if !ctl.is_file() {
        studio.status = Notice::error(studio.locale.tr("act-no-arm-ctl"));
        return Task::none();
    }
    let root = studio.portable_root.clone();
    let name = format!("{}-arm64", studio.vm.name);
    studio.status = Notice::info(studio.locale.tr("act-creating-arm"));
    let client = CtlClient::at(root.clone(), engine_id);
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || client.create_arm(&name, &util, &root)).await
            {
                Ok(result) => result,
                Err(error) => Err(AppError::Task(format!("arm64 task failed: {error}"))),
            }
        },
        |result| Message::VmCommandDone {
            kind: CtlReplyKind::ArmCreate,
            result: result.map_err(|error| error.to_string()),
        },
    )
}

#[cfg(test)]
mod tests {
    use crate::Message;
    use crate::test_support::boot_with_root;
    use crate::ui::theme::Tone;

    /// Starting a VM while its deletion runs is refused before any launch job
    /// is registered. The dashboard disables Start, but the reducer is also
    /// reached from the tray, hotkeys, the pipe and the CLI, and a launch
    /// would race the delete over the same registration and VM folder.
    #[test]
    fn start_vm_is_refused_while_a_deletion_is_running() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        studio.vm.deleting = true;

        let _ = crate::update(&mut studio, Message::StartVm);

        assert!(
            studio.pending_action.is_none(),
            "no launch job may be registered during a deletion"
        );
        assert_eq!(studio.status.tone, Tone::Error);
        assert_eq!(
            studio.status,
            crate::ui::theme::Notice::key_error(
                "act-vm-did-not-start-status",
                "VM deletion is in progress"
            ),
            "the refusal is a live key so it follows a language switch"
        );
        assert!(
            studio
                .logs
                .entries()
                .any(|(line, _)| line.contains("VM deletion is in progress")),
            "the refusal must also reach the log"
        );
    }
}
