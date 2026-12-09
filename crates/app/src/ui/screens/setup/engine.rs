//! Engine step: pick a published build, install it and read its changelog.

use crate::ui::element::Ui;
use crate::ui::screens::engine::{CHANNEL_LABELS, channel_at};
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{format, tokens, widgets};
use crate::{Message, Studio, catalog, selected};
use iced::Length;
use iced::Theme;
use iced::widget::{column, container, row, text};
use reims_core::prelude::EngineRelease;

/// Renders the engine selection card.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    if studio.engines.is_empty() {
        return t::empty_state(
            tr.tr("engine-empty-title"),
            tr.tr("engine-empty-hint"),
            tr.tr("engine-empty-action"),
            Message::RefreshCatalog,
        );
    }
    let rows: Vec<Ui<'a>> = studio
        .engines
        .iter()
        .enumerate()
        .filter(|(_, engine)| engine.channel == studio.channel)
        .map(|(index, engine)| build_row(studio, theme, index, engine))
        .collect();
    let engine_items: Ui<'a> = if rows.is_empty() {
        t::muted(theme, tr.tr("engine-none-channel"))
    } else {
        let list = t::list_tray(
            theme,
            column(rows).spacing(tokens::GAP_XS).width(Length::Fill),
        );
        shadcn_iced::scroll_area::scroll_area(list)
            .width(Length::Fill)
            .height(Length::Fixed(360.0))
            .into()
    };
    let detail: Ui<'a> = match selected(studio) {
        Some(engine) => {
            let entries = engine
                .changelog
                .as_deref()
                .map(catalog::parse_changelog)
                .unwrap_or_default();
            let summary_view = engine
                .changelog
                .as_deref()
                .and_then(catalog::changelog_summary)
                .map(|summary| {
                    column![
                        t::badge(tr.tr("engine-ai-summary"), Tone::Success),
                        container(t::scroll_box_dir(
                            studio.locale.rtl(),
                            text(summary).size(12.0).width(Length::Fill)
                        ))
                        .height(tokens::LOG_VIEW_H),
                    ]
                    .spacing(tokens::GAP_XS)
                    .into()
                });
            let changelog_view: Ui<'a> = if entries.is_empty() {
                match engine.changelog.as_deref() {
                    Some(changelog) => container(t::scroll_box_dir(
                        studio.locale.rtl(),
                        text(changelog).size(12.0).width(Length::Fill),
                    ))
                    .height(tokens::LOG_VIEW_H)
                    .width(Length::Fill)
                    .into(),
                    None => t::muted(theme, tr.tr("engine-no-changelog")),
                }
            } else {
                let mut accordion = shadcn_iced::accordion::accordion().bordered(true);
                for entry in entries {
                    accordion = accordion.item(
                        format!(
                            "{} · {}",
                            catalog::short_sha(&entry.sha),
                            catalog::human_date(&entry.date, &tr.translator)
                        ),
                        column![
                            text(entry.subject).size(13.0).width(Length::Fill),
                            text(entry.body).size(12.0).width(Length::Fill)
                        ]
                        .spacing(tokens::GAP_XS),
                    );
                }
                container(t::scroll_box_dir(studio.locale.rtl(), accordion))
                    .height(tokens::LOG_VIEW_H)
                    .width(Length::Fill)
                    .into()
            };
            // Right column: the chosen build's AI summary and commit
            // history. Everything else about the build (channel, host,
            // size, macOS range, date) already reads in the list rows, so
            // no metadata block repeats it here.
            column![
                text(catalog::engine_label(engine, &tr.translator))
                    .size(15.0)
                    .width(Length::Fill),
                text(&engine.engine_id)
                    .size(11.0)
                    .font(iced::Font::MONOSPACE)
                    .color(shadcn_iced::tokens(theme).palette.muted_foreground)
                    .width(Length::Fill),
                format::maybe(summary_view),
                t::muted(theme, tr.tr("engine-history")),
                changelog_view,
            ]
            .spacing(tokens::GAP_SM)
            .into()
        }
        None => t::muted(theme, tr.tr("engine-select-hint")),
    };
    let actions: Ui<'a> = match selected(studio) {
        Some(engine) => row![
            install_control(studio, theme, engine),
            t::icon_action(
                "copy",
                tr.tr("engine-copy-url"),
                Some(Message::CopyEngineUrl),
            ),
            t::secondary(tr.tr("engine-open-release"), Message::OpenRelease),
        ]
        .spacing(tokens::GAP_SM)
        .wrap()
        .into(),
        None => widgets::placeholder(),
    };
    // Two columns: the build list and the selected build's
    // summary/history (mirrored in RTL).
    let list_col: Ui<'a> = container(engine_items).width(Length::FillPortion(2)).into();
    let detail_col: Ui<'a> = container(detail).width(Length::FillPortion(3)).into();
    let two_cols: Ui<'a> = {
        let items: Vec<Ui<'a>> = if studio.locale.rtl() {
            vec![detail_col, list_col]
        } else {
            vec![list_col, detail_col]
        };
        row(items).spacing(tokens::GAP_LG).into()
    };
    let channel_help = tr.tr(match studio.channel {
        reims_core::prelude::Channel::Master => "channel-help-master",
        reims_core::prelude::Channel::Development => "channel-help-development",
        reims_core::prelude::Channel::Patched => "channel-help-patched",
    });
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("engine-eyebrow"),
        tr.tr("engine-title"),
        tr.tr("engine-meta"),
        t::scroll_box_dir(
            studio.locale.rtl(),
            column![
                widgets::enum_tabs(
                    widgets::labels_vec(&CHANNEL_LABELS),
                    studio.channel,
                    channel_at,
                    Message::Channel,
                ),
                t::muted(theme, channel_help),
                two_cols,
                actions,
                row![
                    t::secondary(tr.tr("engine-refresh"), Message::RefreshCatalog),
                    t::muted(
                        theme,
                        tr.tr(match studio.catalog_state {
                            crate::CatalogState::Remote => "engine-source-remote",
                            crate::CatalogState::Cached => "engine-source-cached",
                            crate::CatalogState::Empty => "engine-source-none",
                        })
                    ),
                ]
                .spacing(tokens::GAP_MD),
            ]
            .spacing(tokens::GAP_LG)
            .width(Length::Fill),
        ),
    )
}

/// One selectable build, mirroring the engine page's row.
fn build_row<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    index: usize,
    engine: &'a EngineRelease,
) -> Ui<'a> {
    let installed = catalog::engine_is_installed(&studio.portable_root, engine);
    let active = studio.installed_engine_id.as_deref() == Some(engine.engine_id.as_str());
    let tr = &studio.locale;
    let mut badges: Vec<Ui<'a>> = Vec::new();
    if active {
        badges.push(t::badge(tr.tr("ep-badge-active"), Tone::Success));
    } else if installed {
        badges.push(t::badge(tr.tr("engine-installed"), Tone::Info));
    }
    let content: Ui<'a> = column![
        row![
            text(catalog::engine_label(engine, &tr.translator))
                .size(14.0)
                .width(Length::Fill),
            row(badges).spacing(tokens::GAP_XS),
        ]
        .spacing(tokens::GAP_XS)
        .align_y(iced::Alignment::Center),
        t::muted(
            theme,
            tr.tr_args(
                "ep-row-meta",
                &crate::i18n::make_args([
                    (
                        "size",
                        crate::i18n::owned_arg(format::bytes(engine.archive_size))
                    ),
                    ("range", crate::i18n::str_arg(&engine.supported_macos_range)),
                ]),
            ),
        ),
    ]
    .spacing(2)
    .into();
    t::selectable_row(
        theme,
        studio.selected_engine == Some(index),
        content,
        Message::SelectEngine(index),
    )
}

/// Install control for the selected build: progress while downloading,
/// retry after a failure, an installed badge, or the download button.
fn install_control<'a>(studio: &'a Studio, _theme: &'a Theme, engine: &EngineRelease) -> Ui<'a> {
    let tr = &studio.locale;
    let installed = catalog::engine_is_installed(&studio.portable_root, engine);
    if studio.engine_install.installing {
        // The bar is the only progress display; the busy toast carries
        // the same numbers, so the card does not repeat them.
        column![
            t::bytes(
                studio.engine_install.downloaded,
                studio.engine_install.total
            ),
            t::secondary(tr.tr("engine-cancel-download"), Message::CancelInstall),
        ]
        .spacing(tokens::GAP_SM)
        .into()
    } else if studio.engine_install.failed {
        column![
            t::badge(tr.tr("engine-download-failed"), Tone::Error),
            t::primary(tr.tr("engine-retry-install"), Message::RetryInstall),
        ]
        .spacing(tokens::GAP_SM)
        .into()
    } else if installed {
        t::badge(tr.tr("engine-installed"), Tone::Success)
    } else {
        t::primary(tr.tr("engine-download-install"), Message::InstallEngine)
    }
}
