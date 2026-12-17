//! The whole-settings save.

use iced::Task;

use crate::ui::theme::Notice;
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
    let agent_port = crate::effective_guest_agent_port(&studio.portable_root);
    match save_settings(studio) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr("act-settings-saved-status"));
            studio.push_log(studio.locale.tr("act-settings-saved-log"));
            studio.toasts.push(
                studio.locale.tr("act-settings-saved-title"),
                None,
                ToastKind::Success,
            );
            let new_port = studio.form.bridge_port.trim().parse::<u16>().ok();
            if let Some(old) =
                new_port.and_then(|new| crate::bridge_port_agent_warning(agent_port, new))
            {
                let text = studio.locale.tr_args(
                    "act-bridge-port-agent-stale",
                    &crate::i18n::make_args([("old", crate::i18n::num_arg(u64::from(old)))]),
                );
                studio.push_log(text.clone());
                studio.toasts.push_with_action(
                    text,
                    None,
                    ToastKind::Warning,
                    studio.locale.tr("toast-action-reinstall"),
                    Message::ReinstallGuestAgent,
                );
            }
        }
        Err(error) => {
            studio.status = Notice::error(studio.locale.tr_args(
                "act-settings-not-saved-status",
                &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.to_string()))]),
            ));
            studio.toasts.push(
                studio.locale.tr("act-settings-not-saved-title"),
                Some(error.to_string()),
                ToastKind::Error,
            );
        }
    }
    Task::none()
}
