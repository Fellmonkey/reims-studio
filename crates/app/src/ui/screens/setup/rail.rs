//! Step list of the wizard sidebar.

use crate::SetupStep;
use crate::ui::element::Ui;
use crate::ui::theme::{self as t, Tone};
use crate::ui::tokens;
use iced::widget::column;
use shadcn_iced::item::{self, item};

/// Numbered step list, one entry per [`SetupStep`], with the current step
/// highlighted and the earlier ones marked as done.
pub(super) fn view<'a>(index: usize) -> Ui<'a> {
    let mut rail: Vec<Ui<'_>> = Vec::new();
    for (position, title) in SetupStep::TITLES.iter().enumerate() {
        let (tone, marker) = if position < index {
            (Tone::Success, String::from("✓"))
        } else if position == index {
            (Tone::Success, format!("{}", position + 1))
        } else {
            (Tone::Info, format!("{}", position + 1))
        };
        let caption = if position < index {
            "Done"
        } else if position == index {
            "In progress"
        } else {
            "Pending"
        };
        rail.push(
            item(*title)
                .description(caption)
                .media(t::badge(marker, tone))
                .variant(if position == index {
                    item::Variant::Outline
                } else {
                    item::Variant::Default
                })
                .into(),
        );
    }
    column(rail).spacing(tokens::GAP_2XS).into()
}
