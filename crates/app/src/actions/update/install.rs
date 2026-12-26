//! Engine download and macOS installer preparation.

use std::sync::atomic::Ordering;

use iced::Task;

use crate::state::Job;
use crate::ui::theme::Notice;
use crate::ui::toast::Kind as ToastKind;
use crate::{
    ActionKind, ActionResult, DiskImportState, InstallerState, Message, Studio, finish_action,
    prepare_installer_task, start_disk_import_task, start_install, start_vm_task,
};

/// Engine download and macOS installer preparation.
pub(super) fn on_install(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::PrepareInstaller => prepare_installer_task(studio),
        Message::RetryInstaller => {
            let config = crate::read_vm_config(&studio.portable_root, &studio.vm.name)
                .ok()
                .or_else(|| studio.vm_config.clone())
                .or_else(|| crate::vm::vm_config(studio).ok());
            let installer_dir = config.as_ref().map_or_else(
                || studio.portable_root.join("vms").join(&studio.vm.name),
                |config| {
                    crate::vm_paths::storage_dir(&studio.portable_root, &studio.vm.name, config)
                },
            );
            for name in ["installer.img", "installer.img.part"] {
                let path = installer_dir.join(name);
                // A stale image would make the retry look like a no-op, so a
                // failed removal is reported instead of ignored.
                if let Err(error) = std::fs::remove_file(&path)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    studio.status = Notice::error(studio.locale.tr_args(
                        "act-remove-installer-failed",
                        &crate::i18n::make_args([(
                            "error",
                            crate::i18n::owned_arg(error.to_string()),
                        )]),
                    ));
                    return Task::none();
                }
            }
            // Partial reset, deliberately not `reset_vm_run_state()`: this
            // retry is not the stop of a running VM (no bridge/QMP stop
            // preceded it), so the last status, VM metrics and preview
            // error are left untouched. Only launch bookkeeping for the
            // fresh attempt is cleared — including `launch_error`, which
            // `reset_vm_run_state()` does not touch. Unifying this site
            // with the stop-transition reset would silently change the
            // retry behaviour.
            studio.vm.mark_stopped();
            studio.vm.started_at = None;
            studio.vm.liveness_misses = 0;
            studio.vm.launch_error = None;
            prepare_installer_task(studio)
        }
        Message::InstallerKind(kind) => {
            studio.installer.kind = kind;
            // An imported disk never boots the REIMSPROV Recovery detour, so
            // a provision intent left checked in the wizard would build an
            // image that is never attached. Clear the flag with the kind.
            if kind == crate::InstallerKind::ExistingDisk {
                studio.form.provision_enabled = false;
                studio.form.provision_sla_accepted = false;
            }
            Task::none()
        }
        Message::InstallerPrepared(result) => {
            studio.toasts.clear_busy();
            match result {
                Ok(()) => {
                    studio.installer.state = InstallerState::Ready;
                    studio.pending_action = Some(Job::start(ActionKind::Launch));
                    studio.status = Notice::info(studio.locale.tr("act-vm-registered-starting"));
                    studio.toasts.busy(
                        studio.locale.tr("act-starting-vm"),
                        Some(studio.locale.tr("act-registering-launching")),
                    );
                    start_vm_task(studio, true)
                }
                Err(error) => {
                    studio.installer.state = InstallerState::Failed(error.clone());
                    studio.status = Notice::error(
                        studio
                            .locale
                            .tr_error("act-installer-failed-status", error.clone()),
                    );
                    studio.toasts.push(
                        studio.locale.tr("act-installer-failed"),
                        Some(error.clone()),
                        ToastKind::Error,
                    );
                    studio.logs.push(
                        studio
                            .locale
                            .tr_error("act-installer-prep-failed-log", error.clone()),
                    );
                    Task::none()
                }
            }
        }
        Message::DiskImported(result) => {
            studio.toasts.clear_busy();
            match result {
                Ok(_) => {
                    studio.disk_import.state = DiskImportState::Ready;
                    studio.pending_action = Some(Job::start(ActionKind::Launch));
                    studio.status = Notice::info(studio.locale.tr("act-vm-registered-starting"));
                    studio.toasts.busy(
                        studio.locale.tr("act-starting-vm"),
                        Some(studio.locale.tr("act-registering-launching")),
                    );
                    start_vm_task(studio, true)
                }
                Err(error) => {
                    studio.disk_import.state = DiskImportState::Failed(error.clone());
                    studio.status = Notice::error(
                        studio
                            .locale
                            .tr_error("act-disk-import-failed-status", error.clone()),
                    );
                    studio.toasts.push(
                        studio.locale.tr("act-disk-import-failed"),
                        Some(error.clone()),
                        ToastKind::Error,
                    );
                    studio.push_log(
                        studio
                            .locale
                            .tr_error("act-disk-import-failed-log", error.clone()),
                    );
                    Task::none()
                }
            }
        }
        Message::CancelDiskImport => {
            if matches!(studio.disk_import.state, DiskImportState::Running) {
                studio.disk_import.cancel.store(true, Ordering::Relaxed);
                studio.status = Notice::warning(studio.locale.tr("act-cancelling-import"));
            }
            Task::none()
        }
        Message::RetryDiskImport => {
            if matches!(studio.disk_import.state, DiskImportState::Running) {
                Task::none()
            } else {
                start_disk_import_task(studio)
            }
        }
        Message::InstallEngine | Message::RetryInstall => start_install(studio),
        Message::InstallEngineUpdate => super::engine_update::on_install_engine_update(studio),
        Message::CancelInstall => {
            if studio.engine_install.installing {
                studio.engine_install.cancel.store(true, Ordering::Relaxed);
                studio.status = Notice::warning(studio.locale.tr("act-cancelling-download"));
            }
            Task::none()
        }
        Message::EngineInstalled { engine_id, result } => {
            studio.engine_install.installing = false;
            studio.engine_install.cancel.store(false, Ordering::Relaxed);
            let outcome = ActionResult::of(&result);
            let ok = outcome == ActionResult::Succeeded;
            studio.engine_install.failed = !ok;
            match result {
                Ok(()) => {
                    studio.installed_engine_id = Some(engine_id.clone());
                    studio.status =
                        Notice::success(studio.locale.tr("act-engine-installed-status"));
                    studio.push_log(studio.locale.tr("act-engine-installed-log"));
                }
                Err(error) => {
                    studio.status = Notice::error(studio.locale.tr_args(
                        "act-engine-install-failed",
                        &crate::i18n::make_args([(
                            "error",
                            crate::i18n::owned_arg(error.to_string()),
                        )]),
                    ));
                    studio.push_log(studio.locale.tr_args(
                        "act-engine-install-failed-log",
                        &crate::i18n::make_args([(
                            "error",
                            crate::i18n::owned_arg(error.to_string()),
                        )]),
                    ));
                }
            }
            // A banner-started download applies itself now (or parks in
            // ReadyToApply while the VM runs/is suspended); a failure
            // clears the pending flag and keeps the retry path above.
            super::engine_update::finish_pending_engine_update(studio, &engine_id, ok);
            let toast = finish_action(studio, ActionKind::Install, outcome);
            if ok {
                studio.toasts.retitle(
                    toast,
                    studio.locale.tr("act-engine-installed-title"),
                    Some(engine_id),
                );
            } else {
                studio.toasts.retitle(
                    toast,
                    studio.locale.tr("act-engine-install-failed-title"),
                    None,
                );
            }
            Task::none()
        }
        _ => Task::none(),
    }
}

#[cfg(test)]
mod tests {
    use crate::{InstallerKind, Message};

    /// Switching the wizard to an imported disk clears any offline-provision
    /// intent: an existing disk never boots the REIMSPROV Recovery detour, so
    /// keeping the flag would embed an image that is never attached.
    #[test]
    fn installer_kind_existing_disk_clears_the_provision_flag() {
        let (_dir, mut studio) = crate::test_support::test_studio();
        studio.installer.kind = InstallerKind::Offline;
        studio.form.provision_enabled = true;
        studio.form.provision_sla_accepted = true;
        let _ = super::on_install(
            &mut studio,
            Message::InstallerKind(InstallerKind::ExistingDisk),
        );
        assert_eq!(studio.installer.kind, InstallerKind::ExistingDisk);
        assert!(!studio.form.provision_enabled);
        assert!(!studio.form.provision_sla_accepted);
        assert!(
            crate::vm::vm_config(&studio)
                .expect("config")
                .provision
                .is_none()
        );
    }
}
