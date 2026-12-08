//! VM lifecycle, snapshots and `reims-ctl` replies.

use iced::Task;
use reims_core::prelude::VmConfig;
use reims_engine_mgr::Tool;

use super::snapshots::{
    list_snapshots_task, on_compact_disk, on_discard_suspend, on_resume_vm, on_snapshot_op,
    on_snapshot_vm, on_suspend_vm,
};
use crate::actions::ctl::{CtlClient, CtlReplyKind};
use crate::error::AppError;
use crate::snapshot::SnapshotOp;
use crate::state::{Job, Load};
use crate::ui::screens::dashboard;
use crate::ui::theme::{Notice, Tone};
use crate::{
    ActionKind, ActionResult, Message, Studio, apply_post_install, finish_action, load_vm_config,
    render_command, selected, start_bridge, start_vm_task, stop_bridge,
};

/// Begins a VM start: resumes a suspended VM instead, ignores a launch that
/// is already pending, and otherwise registers the launch job and busy toast
/// shared by a plain start and a confirmed installer boot.
fn begin_start_vm(studio: &mut Studio) -> Task<Message> {
    if studio.suspend.info.is_some() {
        return on_resume_vm(studio);
    }
    if studio
        .pending_action
        .as_ref()
        .is_some_and(|job| job.kind == ActionKind::Launch)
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
                            studio.push_log(studio.locale.tr_args(
                                "act-host-settings-failed-log",
                                &crate::i18n::make_args([("error", crate::i18n::owned_arg(error))]),
                            ));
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
                    Task::none()
                }
                Err(error) => {
                    studio.status = Notice::error(studio.locale.tr_args(
                        "act-vm-not-created-status",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
                    ));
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
                    vm_started_effects(studio, &config, &message)
                }
                Err(error) => {
                    studio.vm.mark_stopped();
                    studio.vm.liveness_misses = 0;
                    studio.vm.launch_error = Some(error.clone());
                    studio.status = Notice::error(studio.locale.tr_args(
                        "act-vm-did-not-start-status",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
                    ));
                    studio.toasts.retitle(
                        toast,
                        studio.locale.tr("act-vm-did-not-start"),
                        Some(error),
                    );
                    Task::none()
                }
            }
        }
        Message::StopVm => on_stop_vm(studio),
        Message::VmStatus => on_vm_status(studio),
        Message::SnapshotVm => on_snapshot_vm(studio),
        Message::ListSnapshots => list_snapshots_task(studio),
        Message::SnapshotsListed(result) => {
            match result {
                Ok(mut list) => {
                    list.snapshots.reverse();
                    studio.snapshots.list = Load::Ready(list);
                }
                Err(error) => {
                    studio.push_log(studio.locale.tr_args(
                        "act-snap-list-failed-log",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
                    ));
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
                    studio.vm.started_at = None;
                    studio.vm.liveness_misses = 0;
                    studio.vm.status = None;
                    studio.metrics.vm = None;
                    studio.preview.error = None;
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
                    let text = studio.locale.tr_args(
                        "act-suspend-failed",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
                    );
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
                    let config = load_vm_config(&studio.portable_root, &studio.vm_name)
                        .unwrap_or_else(|| VmConfig::new(studio.vm_name.clone()));
                    let message = studio.locale.tr("act-vm-resumed-msg");
                    vm_started_effects(studio, &config, &message)
                }
                Err(error) => {
                    studio.vm.launch_error = Some(error.clone());
                    let text = studio.locale.tr_args(
                        "act-resume-failed",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
                    );
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                    Task::none()
                }
            }
        }
        Message::DiscardSuspend => on_discard_suspend(studio),
        Message::CompactDisk => on_compact_disk(studio),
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
                    list_snapshots_task(studio)
                }
                Err(error) => {
                    let text = studio.locale.tr_args(
                        "act-compaction-failed",
                        &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
                    );
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                    Task::none()
                }
            }
        }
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
        Message::CreateArmVm => on_create_arm_vm(studio),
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
                reims_platform::tune_qemu_process(pid, vcpus)
            })
            .await
            .unwrap_or_else(|error| Err(format!("tuning task failed: {error}")))
        },
        Message::VmTuningDone,
    )
}

/// `reims-ctl stop` on a worker thread.
fn on_stop_vm(studio: &mut Studio) -> Task<Message> {
    let client = CtlClient::at(
        studio.portable_root.clone(),
        studio.installed_engine_id.clone().unwrap_or_default(),
    );
    let name = studio.vm_name.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || client.stop(&name)).await {
                Ok(result) => result,
                Err(error) => Err(AppError::Task(error.to_string())),
            }
        },
        |result| Message::VmCommandDone {
            kind: CtlReplyKind::Stop,
            result: result.map_err(|error| error.to_string()),
        },
    )
}

/// `reims-ctl show` on a worker thread.
fn on_vm_status(studio: &mut Studio) -> Task<Message> {
    let client = CtlClient::at(
        studio.portable_root.clone(),
        studio.installed_engine_id.clone().unwrap_or_default(),
    );
    let name = studio.vm_name.clone();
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

/// Marks a started or resumed VM running and starts its bridge and tuning.
fn vm_started_effects(studio: &mut Studio, config: &VmConfig, message: &str) -> Task<Message> {
    studio.vm_config = Some(config.clone());
    studio.vm.launched = true;
    studio.vm.started_at = Some(std::time::Instant::now());
    studio.vm.liveness_misses = 0;
    studio.vm.launch_error = None;
    studio.status = Notice::success(String::from(message));
    studio.push_log(String::from(message));
    let bridge = start_bridge(studio);
    Task::batch([bridge, vm_tuning_task(studio)])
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
            if kind == CtlReplyKind::Stop {
                stop_bridge(studio);
                studio.vm.mark_stopped();
                studio.vm.started_at = None;
                studio.vm.liveness_misses = 0;
                studio.vm.status = None;
                studio.metrics.vm = None;
                // The last frame stays visible; a QMP error from the shutdown
                // is not a preview failure and must not be shown as one.
                studio.preview.error = None;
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
    if !cfg!(target_os = "linux") {
        studio.status = Notice::error(studio.locale.tr("act-arm-needs-host"));
        return Task::none();
    }
    let Some(engine_id) = studio
        .installed_engine_id
        .clone()
        .or_else(|| selected(studio).map(|engine| engine.engine_id.clone()))
    else {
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
    let name = format!("{}-arm64", studio.vm_name);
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
