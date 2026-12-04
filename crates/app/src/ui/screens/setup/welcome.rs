//! Welcome step: the pitch, not a table of contents. The sidebar already
//! lists the steps, so this card sells what Reims Studio is with the brand
//! banner and hands over to the primary action in the footer.

use crate::Studio;
use crate::ui::theme as t;
use crate::ui::{Ui, tokens};
use iced::widget::{Image, column, container};
use iced::{Length, Theme};

const BANNER: &[u8] = include_bytes!("../../../../assets/banner.png");
const BANNER_W: f32 = 560.0;
const BANNER_H: f32 = 181.0;

/// Renders the welcome card.
pub(super) fn view<'a>(_studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let banner = Image::new(iced::widget::image::Handle::from_bytes(BANNER))
        .width(BANNER_W)
        .height(BANNER_H);
    let body = column![
        container(banner).width(Length::Fill).align_x(iced::Alignment::Center),
        t::body(theme, "Run macOS Tahoe on Windows and Linux without building anything."),
        t::body(
            theme,
            "The launcher checks your PC, downloads a verified engine, attaches the macOS installer and starts the VM. The only download left to you is macOS itself."
        ),
        t::muted(theme, "Nothing is downloaded until you choose an engine."),
    ]
    .spacing(tokens::GAP_MD)
    .align_x(iced::Alignment::Center);

    container(
        column![body]
            .spacing(tokens::GAP_LG)
            .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}
