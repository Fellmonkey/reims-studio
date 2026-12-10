//! The launcher UI, built on shadcn-iced components and tokens.

mod appearance;
pub mod doctor;
pub mod element;
pub mod format;
pub mod help;
mod prefs;
pub mod screens;
pub mod shell;
pub mod telemetry;
pub mod theme;
pub mod toast;
pub mod tokens;
mod update_card;
pub mod widgets;

#[cfg(test)]
mod liveness_tests;

pub use appearance::detect_system_mode;
use iced::advanced::Widget as _;
pub(crate) use prefs::ENGINE_UPDATE_CHANNEL_ORDER;
pub use prefs::{UiPrefs, load_ui_prefs, save_ui_prefs, theme_for};

use iced::widget::{column, container, row, text};
use iced::{Length, Theme};
use shadcn_iced::button as si_button;

use crate::state::Page;
use crate::ui::element::Ui;
use crate::ui::update_card::update_card_overlay;
use crate::{Message, Modal, Studio};

/// Renders the whole window.
pub fn view(studio: &Studio) -> Ui<'_> {
    let theme = &studio.theme.theme;
    let content = match studio.stage {
        Page::Setup(step) => screens::setup::view(studio, theme, step),
        Page::Dashboard => shell::frame(studio, theme, screens::dashboard::view(studio, theme)),
        Page::Engine => shell::frame(studio, theme, screens::engine::view(studio, theme)),
        Page::Settings => shell::frame(studio, theme, screens::settings::view(studio, theme)),
        Page::About => shell::frame(studio, theme, screens::about::view(studio, theme)),
    };
    let page: Ui<'_> = container(content)
        .padding(tokens::PAGE_PADDING)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::page_style)
        ._boxed();
    // One modal slot means precedence is a plain `match`, not a pair of flags
    // whose combination decides what is visible.
    let modal: Ui<'_> = match studio.form.modal {
        None => page,
        Some(Modal::FixHelp { help }) => fix_help(page, studio, theme, help),
    };
    let modal = update_card_overlay(modal, studio, theme);
    toast::toaster(
        modal,
        &studio.toasts,
        Message::DismissToast,
        theme,
        studio.locale.rtl(),
    )
}

/// A Doctor finding's step-by-step explanation.
fn fix_help<'a>(
    page: Ui<'a>,
    studio: &Studio,
    theme: &'a Theme,
    help: &'static crate::ui::help::HelpEntry,
) -> Ui<'a> {
    let steps: Vec<Ui<'a>> = help
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let number: Ui<'a> = text(studio.locale.digits(&format!("{}.", index + 1)))
                .size(13.0)
                ._boxed();
            let body: Ui<'a> = text(studio.locale.tr(step))
                .size(14.0)
                .align_x(studio.locale.start_align())
                ._boxed();
            let items = if studio.locale.rtl() {
                vec![body, number]
            } else {
                vec![number, body]
            };
            row(items).spacing(tokens::GAP_SM)._boxed()
        })
        .collect();
    let mut buttons: Vec<Ui<'a>> = vec![
        si_button::button(studio.locale.tr("help-close"))
            .variant(si_button::Variant::Outline)
            .on_press(Message::CloseFixHelp)
            .into(),
    ];
    for (label, url) in help.docs {
        buttons.push(
            si_button::button(studio.locale.tr(label))
                .variant(si_button::Variant::Ghost)
                .on_press(Message::OpenDoc((*url).to_owned()))
                .into(),
        );
    }
    let body: Ui<'a> = column![
        text(studio.locale.tr("help-steps")).size(13.0),
        theme::list_tray(
            theme,
            column(steps).spacing(tokens::GAP_SM).width(Length::Fill),
        ),
        text(studio.locale.tr("help-docs")).size(13.0),
    ]
    .spacing(tokens::GAP_MD)
    ._boxed();
    widgets::modal(
        studio.locale.rtl(),
        page,
        studio.locale.tr(help.title_key),
        studio.locale.tr(help.description_key),
        body,
        buttons,
        Message::CloseFixHelp,
    )
}
