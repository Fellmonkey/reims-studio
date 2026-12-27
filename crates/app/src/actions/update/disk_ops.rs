//! Disk-hygiene messages routed from the VM domain: compaction compression
//! toggle, guest trim and installer-image removal.

use iced::Task;

use crate::{Message, Studio};

pub(super) fn on_message(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::ToggleCompactCompress(on) => {
            studio.snapshots.compress = on;
            Task::none()
        }
        Message::TrimGuestDisk | Message::TrimGuestFinished { .. } => {
            super::disk_trim::on_message(studio, message)
        }
        Message::AskRemoveInstaller
        | Message::CancelRemoveInstaller
        | Message::ConfirmRemoveInstaller => super::installer_remove::on_message(studio, message),
        _ => Task::none(),
    }
}
