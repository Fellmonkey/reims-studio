//! Engine download and macOS installer preparation.

use std::sync::atomic::Ordering;

use iced::Task;

use crate::state::Job;
use crate::ui::theme::Notice;
use crate::ui::toast::Kind as ToastKind;
use crate::{
    ActionKind, ActionResult, InstallerState, Message, Studio, finish_action,
    prepare_installer_task, start_install, start_vm_task,
};

/// Engine download and macOS installer preparation.
pub(super) fn on_install(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::PrepareInstaller => prepare_installer_task(studio),
        Message::RetryInstaller => {
            let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
            for name in ["installer.img", "installer.img.part"] {
                let path = vm_dir.join(name);
                // A stale image would make the retry look like a no-op, so a
                // failed removal is reported instead of ignored.
                if let Err(error) = std::fs::remove_file(&path)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    studio.status =
                        Notice::error(format!("Could not remove the old installer: {error}"));
                    return Task::none();
                }
            }
            studio.vm.launched = false;
            studio.vm.started_at = None;
            studio.vm.liveness_misses = 0;
            studio.vm.launch_error = None;
            prepare_installer_task(studio)
        }
        Message::InstallerKind(kind) => {
            studio.installer.kind = kind;
            Task::none()
        }
        Message::InstallerPrepared(result) => {
            studio.toasts.clear_busy();
            match result {
                Ok(()) => {
                    studio.installer.state = InstallerState::Ready;
                    studio.pending_action = Some(Job::start(ActionKind::Launch));
                    studio.status = Notice::info("VM registered in reims-ctl; starting it...");
                    studio.toasts.busy(
                        "Starting VM",
                        Some(String::from("Registering and launching QEMU")),
                    );
                    start_vm_task(studio, true)
                }
                Err(error) => {
                    studio.installer.state = InstallerState::Failed(error.clone());
                    studio.status = Notice::error(format!("Installer failed: {error}"));
                    studio
                        .toasts
                        .push("Installer failed", Some(error.clone()), ToastKind::Error);
                    studio
                        .logs
                        .push(format!("installer preparation failed: {error}"));
                    Task::none()
                }
            }
        }
        Message::InstallEngine | Message::RetryInstall => start_install(studio),
        Message::CancelInstall => {
            if studio.engine_install.installing {
                studio.engine_install.cancel.store(true, Ordering::Relaxed);
                studio.status = Notice::warning("Cancelling the download...");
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
                    studio.status = Notice::success("Engine downloaded, verified and installed.");
                    studio.push_log("engine installed");
                }
                Err(error) => {
                    studio.status = Notice::error(format!("Engine install failed: {error}"));
                    studio.push_log(format!("engine install failed: {error}"));
                }
            }
            let toast = finish_action(studio, ActionKind::Install, outcome);
            if ok {
                studio
                    .toasts
                    .retitle(toast, "Engine installed", Some(engine_id));
            } else {
                studio.toasts.retitle(toast, "Engine install failed", None);
            }
            Task::none()
        }
        _ => Task::none(),
    }
}
