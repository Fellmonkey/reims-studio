//! Setup wizard navigation and the shared rerun-setup reset.

use iced::Task;

use crate::state::Job;
use crate::ui::notice::NoticeText;
use crate::ui::theme::Notice;
use crate::ui::toast::Kind as ToastKind;
use crate::{
    ActionKind, Message, SetupStep, Stage, Studio, apply_host_settings_sync, can_continue,
    create_vm, prepare_installer_task, run_doctor, start_disk_import_task, vm_create_job,
};

/// Drops the setup-done flag and reopens the setup wizard at Welcome: the
/// shared reset behind RerunSetup and a full VM deletion (a deleted VM has
/// no setup left to skip).
pub(crate) fn rerun_setup(studio: &mut Studio) -> Task<Message> {
    let flag = studio.portable_root.join("setup_done.flag");
    if let Err(error) = std::fs::remove_file(&flag)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        studio.push_log(
            studio
                .locale
                .tr_error("act-setup-flag-removed", error.to_string()),
        );
    }
    studio.stage = Stage::Setup(SetupStep::Welcome);
    Task::none()
}

/// Advance in the wizard, creating the VM on a worker thread when needed.
pub(super) fn on_setup_next(studio: &mut Studio) -> Task<Message> {
    let step = match studio.stage {
        Stage::Setup(step) => step,
        _ => return Task::none(),
    };
    let (allowed, reason) = can_continue(studio, step);
    if !allowed {
        studio.status = Notice::warning(reason);
        return Task::none();
    }
    let mut task = Task::none();
    match step {
        SetupStep::Welcome => task = run_doctor(studio),
        SetupStep::Configure if studio.form.vm_created => {
            // An existing-disk VM (re)starts its import here when the
            // auto-start after creation did not run or failed; an
            // installer VM prepares its installer as before.
            task = if studio.installer.kind == crate::InstallerKind::ExistingDisk {
                match studio.disk_import.state {
                    crate::DiskImportState::Idle | crate::DiskImportState::Failed(_) => {
                        start_disk_import_task(studio)
                    }
                    crate::DiskImportState::Running | crate::DiskImportState::Ready => Task::none(),
                }
            } else {
                prepare_installer_task(studio)
            };
        }
        SetupStep::Configure => {
            // OpenCore generation and thin disk creation can take seconds;
            // show a spinner and do them off the UI thread so the window never
            // looks frozen on "Create VM".
            let job = match vm_create_job(studio) {
                Ok(job) => job,
                Err(error) => {
                    let error = error.to_string();
                    studio.status = Notice::key_error("act-vm-not-created", &error);
                    studio.toasts.push(
                        NoticeText::key("act-vm-not-created"),
                        Some(error),
                        ToastKind::Error,
                    );
                    return Task::none();
                }
            };
            studio.pending_action = Some(Job::start(ActionKind::Vm));
            studio.toasts.busy(
                NoticeText::key("act-creating-vm"),
                Some(studio.locale.tr_args(
                    "act-writing-vm",
                    &crate::i18n::make_args([("name", crate::i18n::str_arg(&job.name))]),
                )),
            );
            return Task::perform(
                async move {
                    match tokio::task::spawn_blocking(move || {
                        let config = create_vm(&job).map_err(|error| error.to_string())?;
                        let host_settings = apply_host_settings_sync(&job.root, &job.name).err();
                        Ok((config, host_settings))
                    })
                    .await
                    {
                        Ok(result) => result,
                        Err(error) => Err(format!("VM creation task failed: {error}")),
                    }
                },
                Message::VmCreated,
            );
        }
        SetupStep::Doctor | SetupStep::Engine | SetupStep::Install => {}
    }
    if let Some(next) = step.next() {
        studio.stage = Stage::Setup(next);
    }
    task
}
