//! Preview card: monitor art with the live screen layered inside it.

use iced::widget::{Image, Stack, Svg, column, container, text};
use iced::{Background, Length, Padding, Theme};

use super::Actions;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::tokens;
use crate::{Message, Studio};

/// Monitor art used as the bezel around the live frame.
const MONITOR: &[u8] = include_bytes!("../../../../assets/monitor.svg");
/// Rendered size of the square monitor art.
pub(crate) const MONITOR_SIZE: f32 = 344.0;
/// Screen rectangle inside the art's 1024x1024 viewBox.
///
/// The viewBox starts at (-29.667, -122); the display itself is
/// (33.667, 33.667, 847, 480.333). Keeping the numbers here means the overlay
/// cannot drift away from the SVG when the card is resized.
pub(crate) const SCREEN_X: f32 = (33.667 + 29.667) / 1024.0;
pub(crate) const SCREEN_Y: f32 = (33.667 + 122.0) / 1024.0;
pub(crate) const SCREEN_W: f32 = 847.0 / 1024.0;
pub(crate) const SCREEN_H: f32 = 480.333 / 1024.0;

/// The monitor-art SVG handle, parsed once for the process.
///
/// Minting the handle per frame made the renderer treat the bezel as a
/// new image on every redraw — the same flashing the welcome banner had.
fn monitor_handle() -> iced::widget::svg::Handle {
    static HANDLE: std::sync::OnceLock<iced::widget::svg::Handle> = std::sync::OnceLock::new();
    HANDLE
        .get_or_init(|| iced::widget::svg::Handle::from_memory(MONITOR))
        .clone()
}

/// Monitor art with the live screen layered inside its display rectangle.
pub(super) fn preview_card<'a>(studio: &'a Studio, theme: &'a Theme, enabled: Actions) -> Ui<'a> {
    let tr = &studio.locale;
    // `t::muted` is a Fill-width, start-aligned text: inside the centered
    // no-frame column it rendered hard left. Build the centered variant
    // locally so the waiting / no-frame lines sit in the frame's middle.
    let centered_muted = |value: String| -> Ui<'a> {
        text(value)
            .size(13.0)
            .color(shadcn_iced::tokens(theme).palette.muted_foreground)
            .width(Length::Fill)
            .align_x(iced::alignment::Horizontal::Center)
            .into()
    };
    let screen: Ui<'_> = match &studio.preview.frame {
        Some(frame) => Image::new(frame.handle.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        None => {
            let content: Ui<'_> = if studio.vm.launched {
                column![centered_muted(tr.tr("dash-preview-waiting"))]
                    .spacing(tokens::GAP_XS)
                    .align_x(iced::Alignment::Center)
                    .into()
            } else {
                column![
                    t::icon_action(
                        "monitor-off",
                        tr.tr("dash-preview-stopped-tip"),
                        enabled.start.then_some(Message::StartVm),
                    ),
                    centered_muted(tr.tr("dash-preview-no-frame")),
                ]
                .spacing(tokens::GAP_XS)
                .align_x(iced::Alignment::Center)
                .into()
            };
            container(content)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(iced::Alignment::Center)
                .align_y(iced::Alignment::Center)
                .style(move |theme: &Theme| container::Style {
                    background: Some(Background::Color(t::recessed(theme))),
                    ..container::Style::default()
                })
                .into()
        }
    };
    let screen_width = MONITOR_SIZE * SCREEN_W;
    let screen_height = MONITOR_SIZE * SCREEN_H;
    let bezel = container(
        Svg::new(monitor_handle())
            .width(MONITOR_SIZE)
            .height(MONITOR_SIZE),
    )
    .width(MONITOR_SIZE)
    .height(MONITOR_SIZE);
    let overlay = container(container(screen).width(screen_width).height(screen_height))
        .width(MONITOR_SIZE)
        .height(MONITOR_SIZE)
        .padding(Padding {
            left: MONITOR_SIZE * SCREEN_X,
            top: MONITOR_SIZE * SCREEN_Y,
            ..Padding::ZERO
        });
    let caption = if studio.vm.launched
        && let Some(error) = &studio.preview.error
    {
        t::muted(
            theme,
            tr.tr_args(
                "dash-preview-error",
                &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.clone()))]),
            ),
        )
    } else if studio.vm.launched {
        t::muted(theme, tr.tr("dash-preview-live"))
    } else if studio.preview.frame.is_some() {
        t::muted(theme, tr.tr("dash-preview-last"))
    } else {
        t::muted(theme, tr.tr("dash-preview-starts"))
    };
    // Shrink-wrapped: the card's own height is the monitor art plus caption,
    // never the leftover height of the surrounding column.
    container(t::card(
        studio.locale.rtl(),
        tr.tr("dash-preview-title"),
        column![
            container(
                Stack::with_children([bezel.into(), overlay.into()])
                    .width(MONITOR_SIZE)
                    .height(MONITOR_SIZE),
            )
            .width(Length::Fill)
            .align_x(iced::Alignment::Center),
            container(caption)
                .width(Length::Fill)
                .align_x(iced::Alignment::Center),
        ]
        .spacing(tokens::GAP_XS)
        .into(),
    ))
    .width(Length::Fill)
    .height(Length::Shrink)
    .into()
}
