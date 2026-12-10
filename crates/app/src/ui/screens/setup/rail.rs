//! Step list of the wizard sidebar.

use crate::SetupStep;
use crate::ui::element::Ui;
use crate::ui::theme::{self as t, Tone};
use crate::ui::tokens;
use iced::advanced::Widget as _;
use iced::widget::column;
use shadcn_iced::item::{self, item};

/// Numbered step list, one entry per [`SetupStep`], with the current step
/// highlighted and the earlier ones marked as done.
pub(super) fn view<'a>(index: usize, tr: &crate::i18n::Translator) -> Ui<'a> {
    let mut rail: Vec<Ui<'_>> = Vec::new();
    for (position, step) in SetupStep::ALL.iter().enumerate() {
        let (tone, marker) = if position < index {
            (Tone::Success, String::from("✓"))
        } else if position == index {
            (Tone::Success, tr.digits(&format!("{}", position + 1)))
        } else {
            (Tone::Info, tr.digits(&format!("{}", position + 1)))
        };
        let caption_key = if position < index {
            "rail-done"
        } else if position == index {
            "rail-in-progress"
        } else {
            "rail-pending"
        };
        rail.push(
            item(step.title(tr))
                .description(tr.format(caption_key))
                .media(t::badge(marker, tone))
                .variant(if position == index {
                    item::Variant::Outline
                } else {
                    item::Variant::Default
                })
                .into(),
        );
    }
    column(rail).spacing(tokens::GAP_2XS)._boxed()
}
