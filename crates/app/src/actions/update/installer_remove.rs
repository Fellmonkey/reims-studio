//! Opt-in `installer.img` removal: confirmation, running/suspend guards,
//! config detach and the file delete. Never automatic.

use iced::Task;

use crate::disk::{
    installer_file_size, installer_path_for, media_references_installer,
    remove_file_reporting_freed,
};
use crate::i18n::{make_args, owned_arg};
use crate::state::{InstallerState, Modal, Studio};
use crate::ui::format::bytes;
use crate::ui::theme::{Notice, NoticeArg, Tone};
use crate::{Message, vm_is_running};

/// Routes one installer-removal message.
pub(super) fn on_message(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::AskRemoveInstaller => on_ask(studio),
        Message::CancelRemoveInstaller => on_cancel(studio),
        Message::ConfirmRemoveInstaller => on_confirm(studio),
        _ => Task::none(),
    }
}

fn on_ask(studio: &mut Studio) -> Task<Message> {
    let vm = studio.vm.name.clone();
    let config = crate::read_vm_config(&studio.portable_root, &vm)
        .ok()
        .or_else(|| studio.vm_config.clone());
    let path = installer_path_for(&studio.portable_root, &vm, config.as_ref());
    let Some(size_bytes) = installer_file_size(&path) else {
        let text = studio.locale.tr("act-remove-installer-missing");
        studio.status = Notice::key(Tone::Warning, "act-remove-installer-missing");
        studio.push_log(text);
        return Task::none();
    };
    studio.form.modal = Some(Modal::RemoveInstaller { size_bytes });
    Task::none()
}

fn on_cancel(studio: &mut Studio) -> Task<Message> {
    if matches!(studio.form.modal, Some(Modal::RemoveInstaller { .. })) {
        studio.form.modal = None;
    }
    Task::none()
}

fn on_confirm(studio: &mut Studio) -> Task<Message> {
    if !matches!(studio.form.modal, Some(Modal::RemoveInstaller { .. })) {
        return Task::none();
    }
    studio.form.modal = None;
    if vm_is_running(studio) {
        let text = studio.locale.tr("act-remove-installer-running");
        studio.status = Notice::key(Tone::Error, "act-remove-installer-running");
        studio.push_log(text);
        return Task::none();
    }
    let vm = studio.vm.name.clone();
    let root = studio.portable_root.clone();
    let config = crate::read_vm_config(&root, &vm)
        .ok()
        .or_else(|| studio.vm_config.clone());
    let path = installer_path_for(&root, &vm, config.as_ref());
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(&root, &vm);
    let has_suspend_state = crate::suspend::has_suspend_state(&ctl_dir);
    let suspended =
        crate::suspend::read_suspend_info(&ctl_dir).or_else(|| studio.suspend.info.clone());
    if suspended
        .as_ref()
        .is_some_and(|info| media_references_installer(&info.media, &path))
        || (has_suspend_state && suspended.is_none())
    {
        let text = studio.locale.tr("act-remove-installer-suspended");
        studio.status = Notice::key(Tone::Error, "act-remove-installer-suspended");
        studio.push_log(text);
        return Task::none();
    }
    let attached = config
        .as_ref()
        .is_some_and(|config| config.installer_attached);
    if attached && let Err(error) = crate::apply_post_install(studio) {
        studio.status = Notice::key_error("act-remove-installer-detach-failed", &error);
        studio.push_log(
            studio
                .locale
                .tr_error("act-remove-installer-detach-failed", error),
        );
        return Task::none();
    }
    match remove_file_reporting_freed(&path) {
        Ok(freed_bytes) => {
            studio.installer.state = InstallerState::Idle;
            studio.snapshots.start_confirm_installer = false;
            if freed_bytes > 0 {
                studio.status = Notice::key_args(
                    Tone::Success,
                    "act-remove-installer-done",
                    [("size", NoticeArg::text(bytes(freed_bytes)))],
                );
            } else {
                studio.status = Notice::key(Tone::Success, "act-remove-installer-already");
            }
            let args = make_args([
                ("path", owned_arg(path.to_string_lossy().into_owned())),
                ("size", owned_arg(bytes(freed_bytes))),
            ]);
            studio.push_log(
                studio
                    .locale
                    .tr_args("act-remove-installer-done-log", &args),
            );
            Task::done(Message::RefreshVms)
        }
        Err(error) => {
            studio.status = Notice::key_error("act-remove-installer-image-failed", &error);
            studio.push_log(
                studio
                    .locale
                    .tr_error("act-remove-installer-failed-log", error),
            );
            Task::none()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::installer_path_for;
    use crate::state::Modal;
    use crate::ui::theme::Tone;
    use crate::{Message, Studio, update};
    use reims_core::prelude::VmConfig;

    fn notice_text(studio: &Studio) -> String {
        studio.status.resolve(&studio.locale.translator)
    }

    fn fixture(
        root: &std::path::Path,
        attached: bool,
    ) -> (Studio, std::path::PathBuf, std::path::PathBuf) {
        let mut studio = crate::test_support::boot_with_root(root);
        let name = studio.vm.name.clone();
        let dir = root.join("vms").join(&name);
        std::fs::create_dir_all(&dir).expect("vm dir");
        let mut config = VmConfig::new(name.clone());
        config.installer_attached = attached;
        crate::fsutil::write_toml(&dir.join("vm.toml"), &config).expect("vm.toml");
        studio.vm_config = Some(config);
        let installer = installer_path_for(root, &name, studio.vm_config.as_ref());
        std::fs::write(&installer, b"installer-bytes").expect("installer");
        (studio, dir.join("vm.toml"), installer)
    }

    #[test]
    fn ask_cancel_and_confirm_remove_image_and_detach_config() {
        let directory = tempfile::tempdir().expect("temp dir");
        let (mut studio, toml_path, installer) = fixture(directory.path(), true);
        let _ = update(&mut studio, Message::AskRemoveInstaller);
        assert!(matches!(
            studio.form.modal,
            Some(Modal::RemoveInstaller { size_bytes: 15 })
        ));
        let _ = update(&mut studio, Message::CancelRemoveInstaller);
        assert!(studio.form.modal.is_none());
        assert!(installer.exists(), "cancel leaves the image");

        let _ = update(&mut studio, Message::AskRemoveInstaller);
        let _ = update(&mut studio, Message::ConfirmRemoveInstaller);
        assert!(
            !installer.exists(),
            "confirmed removal deletes installer.img"
        );
        assert_eq!(studio.status.tone, Tone::Success);
        assert!(notice_text(&studio).contains("freed"));
        let saved: VmConfig = reims_core::contracts::load_toml(&toml_path).expect("vm.toml");
        assert!(!saved.installer_attached, "installer_attached saved false");
        assert!(
            studio
                .vm_config
                .as_ref()
                .is_some_and(|config| !config.installer_attached),
            "cached config follows the file"
        );
    }

    #[test]
    fn running_vm_refuses_removal_and_keeps_image() {
        let directory = tempfile::tempdir().expect("temp dir");
        let (mut studio, toml_path, installer) = fixture(directory.path(), true);
        studio.vm.liveness_override = Some(true);
        let _ = update(&mut studio, Message::AskRemoveInstaller);
        let _ = update(&mut studio, Message::ConfirmRemoveInstaller);
        assert!(installer.exists());
        assert_eq!(studio.status.tone, Tone::Error);
        assert!(notice_text(&studio).contains("Stop the VM"));
        let saved: VmConfig = reims_core::contracts::load_toml(&toml_path).expect("vm.toml");
        assert!(saved.installer_attached, "config untouched when refused");
    }

    #[test]
    fn suspend_referencing_installer_refuses_but_unrelated_suspend_allows() {
        let directory = tempfile::tempdir().expect("temp dir");
        let (mut studio, _toml_path, installer) = fixture(directory.path(), true);
        let mut info = crate::test_support::suspended_info(&studio);
        info.media = vec![installer.to_string_lossy().replace('\\', "/")];
        studio.suspend.info = Some(info);
        let _ = update(&mut studio, Message::AskRemoveInstaller);
        let _ = update(&mut studio, Message::ConfirmRemoveInstaller);
        assert!(installer.exists());
        assert_eq!(studio.status.tone, Tone::Error);
        assert!(notice_text(&studio).contains("suspend"));

        let mut info = crate::test_support::suspended_info(&studio);
        info.media = vec![String::from("C:/vm/disk.qcow2")];
        studio.suspend.info = Some(info);
        let _ = update(&mut studio, Message::AskRemoveInstaller);
        let _ = update(&mut studio, Message::ConfirmRemoveInstaller);
        assert!(
            !installer.exists(),
            "an unrelated suspend does not block removal"
        );
        assert_eq!(studio.status.tone, Tone::Success);
    }

    #[test]
    fn missing_image_is_already_removed() {
        let directory = tempfile::tempdir().expect("temp dir");
        let (mut studio, _toml_path, installer) = fixture(directory.path(), false);
        std::fs::remove_file(&installer).expect("remove fixture");
        let _ = update(&mut studio, Message::AskRemoveInstaller);
        assert!(studio.form.modal.is_none());
        assert_eq!(studio.status.tone, Tone::Warning);
        assert!(notice_text(&studio).contains("No installer image"));
    }
}
