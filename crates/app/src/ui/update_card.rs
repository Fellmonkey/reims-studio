//! The floating app-update card and its overlay placement.

use iced::advanced::Widget as _;
use std::sync::atomic::Ordering;

use iced::alignment::Horizontal;
use iced::widget::{column, container, row, text};
use iced::{Length, Theme};
use shadcn_iced::button as si_button;
use shadcn_iced::prelude::Icon;
use shadcn_iced::primitive::layer::{self, Layer};

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{toast, tokens};
use crate::update_check::{UpdateState, ring_fraction};
use crate::{Message, Studio};

/// Layers the floating update card in the bottom-right corner, above the
/// toast stack's corner. Idle leaves the base untouched.
pub(crate) fn update_card_overlay<'a>(base: Ui<'a>, studio: &Studio, theme: &Theme) -> Ui<'a> {
    if matches!(studio.update.state, UpdateState::Idle) {
        return base;
    }
    Layer::new(base, update_card(studio, theme), true)
        .backdrop(None)
        .modal(false)
        .animation(layer::Animation::None)
        .align_x(if studio.locale.rtl() {
            Horizontal::Left
        } else {
            Horizontal::Right
        })
        .align_y(iced::alignment::Vertical::Bottom)
        .padding(tokens::TOAST_EDGE_PADDING)
        .into()
}

/// The floating update card: a collapsed pill, or the expanded card for the
/// current update state.
fn update_card<'a>(studio: &Studio, theme: &Theme) -> Ui<'a> {
    if !studio.update.card_open {
        let version = studio
            .update
            .state
            .version()
            .unwrap_or(env!("CARGO_PKG_VERSION"));
        let pill_label = studio.locale.tr_args(
            "update-pill",
            &crate::i18n::make_args([("version", crate::i18n::owned_arg(version.to_owned()))]),
        );
        let mut pill = si_button::button(pill_label)
            .variant(si_button::Variant::Secondary)
            .on_press(Message::ToggleUpdateCard);
        if let Some(icon) = Icon::from_name("arrow-up") {
            pill = pill.icon(icon);
        }
        return pill.into();
    }
    let body: Ui<'a> = match &studio.update.state {
        UpdateState::Idle => text("")._boxed(),
        UpdateState::Available { candidate } => column![
            update_header(studio, &studio.locale.tr("update-available"), true),
            t::body(
                theme,
                studio.locale.tr_args(
                    "update-available-body",
                    &crate::i18n::make_args([
                        ("version", crate::i18n::owned_arg(candidate.version.clone())),
                        (
                            "current",
                            crate::i18n::owned_arg(env!("CARGO_PKG_VERSION").to_owned())
                        ),
                    ]),
                ),
            ),
            row![t::primary(
                studio.locale.tr("update-download"),
                Message::DownloadUpdate
            ),]
            .spacing(tokens::GAP_SM),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
        UpdateState::Downloading { candidate } => {
            let done = studio.update.downloaded.load(Ordering::Relaxed);
            let total = studio.update.total.load(Ordering::Relaxed);
            let speed = studio.update.speed.load(Ordering::Relaxed);
            let progress = if total > 0 {
                studio.locale.tr_args(
                    "update-progress",
                    &crate::i18n::make_args([
                        (
                            "done",
                            crate::i18n::owned_arg(crate::ui::format::bytes(done)),
                        ),
                        (
                            "total",
                            crate::i18n::owned_arg(crate::ui::format::bytes(total)),
                        ),
                        (
                            "rate",
                            crate::i18n::owned_arg(crate::ui::format::bytes(speed)),
                        ),
                    ]),
                )
            } else {
                studio.locale.tr_args(
                    "update-progress-done",
                    &crate::i18n::make_args([
                        (
                            "done",
                            crate::i18n::owned_arg(crate::ui::format::bytes(done)),
                        ),
                        (
                            "rate",
                            crate::i18n::owned_arg(crate::ui::format::bytes(speed)),
                        ),
                    ]),
                )
            };
            let ring: Ui<'a> = t::progress_ring(ring_fraction(done, total), 56.0);
            let labels: Ui<'a> = column![
                text(studio.locale.tr_args(
                    "update-downloading",
                    &crate::i18n::make_args([(
                        "version",
                        crate::i18n::owned_arg(candidate.version.clone())
                    )]),
                ))
                .size(14.0)
                .align_x(studio.locale.start_align()),
                t::muted(theme, progress),
                t::secondary(
                    studio.locale.tr("update-cancel"),
                    Message::CancelUpdateDownload
                ),
            ]
            .spacing(tokens::GAP_SM)
            .width(Length::Fill)
            .align_x(studio.locale.start_align())
            ._boxed();
            let items = if studio.locale.rtl() {
                vec![labels, ring]
            } else {
                vec![ring, labels]
            };
            row(items)
                .spacing(tokens::GAP_MD)
                .align_y(iced::Alignment::Center)
                ._boxed()
        }
        UpdateState::Ready { candidate, .. } => column![
            update_header(studio, &studio.locale.tr("update-ready"), false),
            t::body(
                theme,
                studio.locale.tr_args(
                    "update-ready-body",
                    &crate::i18n::make_args([(
                        "version",
                        crate::i18n::owned_arg(candidate.version.clone())
                    )]),
                ),
            ),
            row![t::primary(
                studio.locale.tr("update-restart-install"),
                Message::InstallUpdate
            ),]
            .spacing(tokens::GAP_SM),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
        UpdateState::Failed { message, candidate } => column![
            update_header(studio, &studio.locale.tr("update-failed"), true),
            t::body(theme, message.clone()),
            row![t::primary_enabled(
                studio.locale.tr("update-retry"),
                candidate.is_some().then_some(Message::DownloadUpdate),
            ),]
            .spacing(tokens::GAP_SM),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    };
    container(body)
        .padding(tokens::FLOATING_CARD_PADDING)
        .width(Length::Fill.max(tokens::FLOATING_CARD_W))
        .style(toast::surface)
        ._boxed()
}

/// Card header: title, collapse chevron and (optionally) the dismiss cross.
fn update_header<'a>(studio: &Studio, title: &str, dismissible: bool) -> Ui<'a> {
    let mut items: Vec<Ui<'a>> = vec![
        text(title.to_owned()).size(15.0)._boxed(),
        iced::widget::Space::new()
            .width(Length::Fill)
            .height(Length::Shrink)
            ._boxed(),
        t::icon_action(
            "chevron-down",
            studio.locale.tr("update-collapse"),
            Some(Message::ToggleUpdateCard),
        ),
    ];
    if dismissible {
        items.push(t::icon_action(
            "x",
            studio.locale.tr("update-dismiss"),
            Some(Message::DismissUpdate),
        ));
    }
    if studio.locale.rtl() {
        items.reverse();
    }
    row(items)
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        ._boxed()
}
