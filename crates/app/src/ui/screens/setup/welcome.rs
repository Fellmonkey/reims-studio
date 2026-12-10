//! Welcome step: the pitch, not a table of contents. The sidebar already
//! lists the steps, so this card sells what Reims Studio is with the brand
//! banner, then offers the language picker before anything else can
//! confuse a first-run user: the system language (when shipped) is
//! pre-selected and badged, every row greets in its own language, and
//! selecting one re-renders the wizard immediately.

use crate::Studio;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::tokens;
use crate::ui::widgets::language_picker::{self, PickerOpts};
use iced::advanced::Widget as _;
use iced::widget::{Image, column, container};
use iced::{Length, Theme};

const BANNER: &[u8] = include_bytes!("../../../../assets/banner.png");
const BANNER_W: f32 = 560.0;
const BANNER_H: f32 = 181.0;

/// The banner handle, decoded once for the process.
///
/// `Handle::from_bytes` per frame mints a fresh handle identity each
/// redraw; the renderer treats it as a new image and the banner flashes
/// in and out at tick rate. One shared handle keeps the raster cached.
fn banner_handle() -> iced::widget::image::Handle {
    static HANDLE: std::sync::OnceLock<iced::widget::image::Handle> = std::sync::OnceLock::new();
    HANDLE
        .get_or_init(|| iced::widget::image::Handle::from_bytes(BANNER))
        .clone()
}

/// Renders the welcome card: banner, pitch and the language picker.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let banner = Image::new(banner_handle()).width(BANNER_W).height(BANNER_H);
    let pitch = column![
        container(banner)
            .width(Length::Fill)
            .align_x(iced::Alignment::Center),
        t::body(theme, studio.locale.tr("welcome-body-lead")),
        t::body(theme, studio.locale.tr("welcome-body-detail")),
        t::muted(theme, studio.locale.tr("welcome-body-note")),
    ]
    .spacing(tokens::GAP_MD)
    .align_x(iced::Alignment::Center);
    let picker =
        container(language_picker::view(studio, theme, PickerOpts::WELCOME)).width(Length::Fill);
    // Scrollable: with a long locale registry the picker (heading,
    // search, capped list, preview) outgrows the fixed-height wizard
    // body at the default window size.
    let body = t::scroll_box_dir(
        studio.locale.rtl(),
        column![pitch, t::divider(), picker]
            .spacing(tokens::GAP_LG)
            .align_x(iced::Alignment::Center)
            .width(Length::Fill),
    );

    container(column![body].spacing(tokens::GAP_LG).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        ._boxed()
}
