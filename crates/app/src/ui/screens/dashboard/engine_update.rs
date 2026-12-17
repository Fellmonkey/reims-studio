//! Engine update banner for a newer subscribed engine build.

use iced::advanced::Widget as _;
use iced::widget::{column, container, row, text};
use iced::{Length, Theme};

use crate::state::EngineUpdateState;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{format, tokens};
use crate::{Message, Studio, catalog};

/// Dashboard banner for a newer subscribed engine build, mirroring the
/// app update card's offer/dismiss shape. Collapsed it shrinks to one
/// slim row; a downloaded-but-unapplied build shows why applying waits.
pub(super) fn engine_update_banner<'a>(studio: &'a Studio, theme: &'a Theme) -> Option<Ui<'a>> {
    let tr = &studio.locale;
    let (candidate, current_id, ready) = match &studio.engine_update.state {
        EngineUpdateState::Idle => return None,
        EngineUpdateState::Available {
            candidate,
            current_id,
        } => (candidate, Some(current_id.as_str()), false),
        EngineUpdateState::ReadyToApply { candidate } => (candidate, None, true),
    };
    if !studio.engine_update.banner_open {
        return Some(
            row![
                t::badge(tr.tr("engine-update-available"), t::Tone::Warning),
                container(text(catalog::engine_label(candidate, &tr.translator)).size(13.0))
                    .width(Length::Fill)
                    ._boxed(),
                t::icon_action(
                    "chevron-down",
                    tr.tr("engine-update-expand"),
                    Some(Message::ToggleEngineUpdateBanner),
                ),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            ._boxed(),
        );
    }
    let channel = crate::ui::screens::engine::channel_label(tr, candidate.channel);
    let body = if ready {
        tr.tr_args(
            "engine-update-ready-body",
            &crate::i18n::make_args([
                (
                    "new",
                    crate::i18n::owned_arg(catalog::engine_label(candidate, &tr.translator)),
                ),
                ("channel", crate::i18n::owned_arg(channel)),
            ]),
        )
    } else {
        tr.tr_args(
            "engine-update-available-body",
            &crate::i18n::make_args([
                (
                    "current",
                    crate::i18n::owned_arg(catalog::engine_label_from_id(
                        current_id.unwrap_or_default(),
                        &tr.translator,
                    )),
                ),
                (
                    "new",
                    crate::i18n::owned_arg(catalog::engine_label(candidate, &tr.translator)),
                ),
                ("channel", crate::i18n::owned_arg(channel)),
            ]),
        )
    };
    let installing = studio.engine_install.installing;
    let mut buttons: Vec<Ui<'a>> = vec![t::primary_enabled(
        tr.tr(if ready {
            "engine-update-apply"
        } else {
            "engine-update-install"
        }),
        (!installing).then_some(Message::InstallEngineUpdate),
    )];
    if installing {
        buttons.push(t::secondary(
            tr.tr("engine-cancel-download"),
            Message::CancelInstall,
        ));
    }
    buttons.push(t::secondary(
        tr.tr("engine-update-view"),
        Message::ViewEngineUpdate,
    ));
    buttons.push(t::icon_action(
        "x",
        tr.tr("engine-update-dismiss"),
        (!installing).then_some(Message::DismissEngineUpdate),
    ));
    buttons.push(t::icon_action(
        "chevron-down",
        tr.tr("engine-update-collapse"),
        Some(Message::ToggleEngineUpdateBanner),
    ));
    let wait_note = (ready && studio.vm.launched)
        .then(|| tr.tr("engine-update-running-note"))
        .or_else(|| {
            (ready && studio.suspend.info.is_some()).then(|| tr.tr("engine-update-suspended-note"))
        });
    Some(
        column![
            t::callout(tr.tr("engine-update-available"), body, "arrow-up"),
            format::maybe(candidate.built_at.as_deref().map(|built| {
                t::muted(
                    theme,
                    tr.tr_args(
                        "engine-update-meta",
                        &crate::i18n::make_args([
                            (
                                "date",
                                crate::i18n::owned_arg(catalog::human_date(built, &tr.translator)),
                            ),
                            (
                                "size",
                                crate::i18n::owned_arg(format::bytes(candidate.archive_size)),
                            ),
                        ]),
                    ),
                )
            })),
            format::maybe(
                candidate
                    .changelog
                    .as_deref()
                    .and_then(catalog::changelog_summary)
                    .map(|summary| t::muted(theme, summary))
            ),
            format::maybe(wait_note.map(|note| t::muted(theme, note))),
            row(buttons).spacing(tokens::GAP_SM).wrap()._boxed(),
        ]
        .spacing(tokens::GAP_XS)
        ._boxed(),
    )
}
