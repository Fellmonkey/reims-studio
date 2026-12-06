//! Settings form edits and persistence.

use iced::Task;

use crate::ui::theme::Notice;
use crate::ui::toast::Kind as ToastKind;
use crate::{Message, Studio, apply_edit, save_settings};

/// Settings form edits and persistence.
pub(super) fn on_form(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::Edit(field, value) => {
            apply_edit(studio, field, value);
            Task::none()
        }
        Message::ToggleSshForward(on) => {
            studio.form.forward_ssh = on;
            Task::none()
        }
        Message::ToggleSmbForward(on) => {
            studio.form.forward_smb = on;
            Task::none()
        }
        Message::ToggleScreenSharingForward(on) => {
            studio.form.forward_screen_sharing = on;
            Task::none()
        }
        Message::SaveSettings => {
            match save_settings(studio) {
                Ok(()) => {
                    studio.status = Notice::success("Settings saved to settings.toml.");
                    studio.push_log("settings saved");
                    studio
                        .toasts
                        .push("Settings saved", None, ToastKind::Success);
                }
                Err(error) => {
                    studio.status = Notice::error(format!("Settings not saved: {error}"));
                    studio.toasts.push(
                        "Settings not saved",
                        Some(error.to_string()),
                        ToastKind::Error,
                    );
                }
            }
            Task::none()
        }
        _ => Task::none(),
    }
}
