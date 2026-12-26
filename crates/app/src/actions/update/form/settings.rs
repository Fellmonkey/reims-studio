//! The whole-settings save.

use iced::Task;

use crate::ui::theme::{Notice, NoticeArg, NoticeText, Tone};
use crate::ui::toast::Kind as ToastKind;
use crate::{Message, Studio, save_settings};

pub(super) fn on_settings(studio: &mut Studio, message: Message) -> Task<Message> {
    let Message::SaveSettings = message else {
        return Task::none();
    };
    // The installed guest agent keeps the port from the
    // last rendered `share/` plist (see
    // `effective_guest_agent_port`) until guest tools are
    // reinstalled — capture it before the save overwrites
    // the settings value it must be compared against.
    let agent_port = crate::effective_guest_agent_port(&studio.portable_root, &studio.vm.name);
    match save_settings(studio) {
        Ok(()) => {
            studio.status = Notice::key(Tone::Success, "act-settings-saved-status");
            studio.push_log(studio.locale.tr("act-settings-saved-log"));
            studio.toasts.push(
                NoticeText::key("act-settings-saved-title"),
                None,
                ToastKind::Success,
            );
            let new_port = studio.form.bridge_port.trim().parse::<u16>().ok();
            if let Some(old) =
                new_port.and_then(|new| crate::bridge_port_agent_warning(agent_port, new))
            {
                let stale = NoticeText::key_args(
                    "act-bridge-port-agent-stale",
                    [("old", NoticeArg::number(u64::from(old)))],
                );
                studio.push_log(stale.resolve(&studio.locale.translator));
                studio.toasts.push_with_action(
                    stale,
                    None,
                    ToastKind::Warning,
                    NoticeText::key("toast-action-reinstall"),
                    Message::ReinstallGuestAgent,
                );
            }
        }
        Err(error) => {
            studio.status = Notice::key_args(
                Tone::Error,
                "act-settings-not-saved-status",
                [("error", NoticeArg::text(error.to_string()))],
            );
            studio.toasts.push(
                NoticeText::key("act-settings-not-saved-title"),
                Some(error.to_string()),
                ToastKind::Error,
            );
        }
    }
    Task::none()
}
