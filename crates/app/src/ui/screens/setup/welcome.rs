//! Welcome step: what the wizard does, in four stages.

use crate::Studio;
use crate::ui::theme as t;
use crate::ui::{Ui, tokens};
use iced::Theme;
use iced::widget::column;

/// Renders the welcome card.
pub(super) fn view<'a>(_studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    t::card(
        "Welcome",
        column![
            t::body(
                theme,
                "This wizard sets up a portable macOS VM in four short stages."
            ),
            t::body(theme, "1 · Check this PC for blockers."),
            t::body(
                theme,
                "2 · Pick an engine build from the published release."
            ),
            t::body(theme, "3 · Choose macOS and size the VM."),
            t::body(
                theme,
                "4 · Follow the install checklist and review the result."
            ),
            t::muted(theme, "Nothing is downloaded until you choose an engine."),
        ]
        .spacing(tokens::GAP_MD)
        .into(),
    )
}
