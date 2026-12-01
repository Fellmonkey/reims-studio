//! VM step: name, resources, resolution and the Recovery instructions.

use crate::ui::theme as t;
use crate::ui::widgets::field;
use crate::ui::{Ui, tokens};
use crate::{Field, Message, Studio};
use iced::Theme;
use iced::widget::column;

use super::{RECOVERY_NOTE, RECOVERY_STEPS};

/// Renders the VM settings card.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let mut body = column![
        field("Name", &studio.vm_name, "vm name", |value| {
            Message::Edit(Field::VmName, value)
        }),
        field("RAM MiB", &studio.ram, "8192", |value| {
            Message::Edit(Field::Ram, value)
        }),
        field("vCPUs", &studio.vcpus, "4", |value| {
            Message::Edit(Field::Vcpus, value)
        }),
        field("Resolution", &studio.resolution, "1920x1080", |value| {
            Message::Edit(Field::Resolution, value)
        }),
    ]
    .spacing(tokens::GAP_MD);
    if studio.vm_created {
        body = body
            .push(t::body(theme, "VM created. What to do in macOS Recovery:"))
            .push(t::body(theme, RECOVERY_STEPS))
            .push(t::muted(theme, RECOVERY_NOTE));
    }
    t::card_headed(
        "Virtual machine",
        "VM settings",
        "Defaults work",
        body.into(),
    )
}
