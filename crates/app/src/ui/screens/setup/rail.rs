//! Step list of the wizard sidebar.

use crate::SetupStep;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::tokens;
use iced::advanced::Widget as _;
use iced::widget::{column, container, row, text};
use iced::{Background, Border, Length, Theme};

/// Numbered step list, one entry per [`SetupStep`], with the current step
/// highlighted and the earlier ones marked as done.
///
/// Direction-aware: the number/check marker sits on the reading-start side so
/// the rail mirrors cleanly in RTL. The active row wears the primary border
/// and muted surface instead of relying on `item`'s neutral outline variant.
pub(super) fn view<'a>(
    index: usize,
    rtl: bool,
    theme: &'a Theme,
    tr: &crate::i18n::Translator,
) -> Ui<'a> {
    let mut rail: Vec<Ui<'_>> = Vec::with_capacity(SetupStep::ALL.len());
    for (position, step) in SetupStep::ALL.iter().enumerate() {
        rail.push(step_row(position, index, rtl, theme, tr, *step));
    }
    column(rail).spacing(tokens::GAP_2XS)._boxed()
}

/// One step row: marker badge, title and state caption.
fn step_row<'a>(
    position: usize,
    index: usize,
    rtl: bool,
    theme: &'a Theme,
    tr: &crate::i18n::Translator,
    step: SetupStep,
) -> Ui<'a> {
    let done = position < index;
    let active = position == index;
    let (tone, marker) = if done {
        (Tone::Success, String::from("✓"))
    } else if active {
        (Tone::Success, tr.digits(&format!("{}", position + 1)))
    } else {
        (Tone::Info, tr.digits(&format!("{}", position + 1)))
    };
    let caption_key = if done {
        "rail-done"
    } else if active {
        "rail-in-progress"
    } else {
        "rail-pending"
    };
    let palette = shadcn_iced::tokens(theme).palette;
    let title_color = if active || done {
        palette.foreground
    } else {
        palette.muted_foreground
    };
    let marker: Ui<'a> = container(t::badge(marker, tone))
        .width(Length::Fixed(28.0))
        .align_x(iced::Alignment::Center)
        ._boxed();
    let labels: Ui<'a> = column![
        text(step.title(tr))
            .size(14.0)
            .color(title_color)
            .width(Length::Fill)
            ._boxed(),
        text(tr.format(caption_key))
            .size(12.0)
            .color(palette.muted_foreground)
            .width(Length::Fill)
            ._boxed(),
    ]
    .spacing(1.0)
    .width(Length::Fill)
    ._boxed();
    let children: Vec<Ui<'a>> = if rtl {
        vec![labels, marker]
    } else {
        vec![marker, labels]
    };
    let surface = if active {
        Some(Background::Color(palette.muted))
    } else {
        None
    };
    let border_color = if active {
        palette.primary
    } else {
        iced::Color::TRANSPARENT
    };
    container(
        row(children)
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center),
    )
    .padding(iced::Padding::new(6.0).left(8.0).right(8.0))
    .width(Length::Fill)
    .style(move |_theme: &Theme| container::Style {
        background: surface,
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..container::Style::default()
    })
    ._boxed()
}
