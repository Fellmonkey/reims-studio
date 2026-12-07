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
    let filtered: Vec<(usize, String)> = studio
        .engines
        .iter()
        .enumerate()
        .filter(|(_, engine)| engine.channel == studio.channel)
        .map(|(index, engine)| (index, catalog::line(engine, &tr.translator)))
        .collect();
    let engine_items: Ui<'a> = if filtered.is_empty() {
        t::muted(theme, tr.tr("engine-none-channel"))
    } else {
        widgets::choice_list(
            theme,
            studio.locale.rtl(),
            filtered,
            studio.selected_engine,
            Message::SelectEngine,
        )
    };
    let detail: Ui<'a> = match selected(studio) {
        Some(engine) => {
            let installed = crate::catalog::engine_is_installed(&studio.portable_root, engine);
            let install_control: Ui<'a> = if studio.engine_install.installing {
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
            };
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
                    Some(changelog) => t::scroll_box_dir(
                        studio.locale.rtl(),
                        text(changelog).size(12.0).width(Length::Fill),
                    ),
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
                t::scroll_box_dir(studio.locale.rtl(), accordion)
            };
            column![
                text(&engine.engine_id).size(15.0).width(Length::Fill),
                t::muted(
                    theme,
                    tr.tr_args(
                        "engine-meta-line",
                        &crate::i18n::make_args([
                            ("abi", crate::i18n::num_arg(u64::from(engine.abi_version))),
                            ("range", crate::i18n::str_arg(&engine.supported_macos_range)),
                            (
                                "size",
                                crate::i18n::owned_arg(format::bytes(engine.archive_size))
                            ),
                        ]),
                    )
                ),
                row![
                    column![
                        widgets::kv(
                            theme,
                            studio.locale.rtl(),
                            tr.tr("kv-channel"),
                            engine.channel.to_string()
                        ),
                        widgets::kv(
                            theme,
                            studio.locale.rtl(),
                            tr.tr("kv-host"),
                            engine.os.to_string()
                        ),
                        format::maybe(engine.built_at.as_deref().map(|built| {
                            widgets::kv(
                                theme,
                                studio.locale.rtl(),
                                tr.tr("kv-built"),
                                catalog::human_date(built, &tr.translator),
                            )
                        })),
                        format::maybe(engine.source_revision.as_deref().map(|revision| {
                            copy_kv(
                                studio,
                                theme,
                                tr.tr("kv-source-commit"),
                                catalog::short_sha(revision),
                                revision.to_owned(),
                            )
                        })),
                        format::maybe(engine.qemu_revision.as_deref().map(|revision| {
                            copy_kv(
                                studio,
                                theme,
                                tr.tr("kv-qemu-commit"),
                                catalog::short_sha(revision),
                                revision.to_owned(),
                            )
                        })),
                        copy_kv(
                            studio,
                            theme,
                            "SHA-256",
                            engine.archive_sha256.chars().take(16).collect(),
                            engine.archive_sha256.clone(),
                        ),
                        format::maybe(summary_view),
                    ]
                    .spacing(tokens::GAP_SM)
                    .width(Length::FillPortion(2)),
                    column![t::muted(theme, tr.tr("engine-history")), changelog_view,]
                        .spacing(tokens::GAP_XS)
                        .width(Length::FillPortion(3)),
                ]
                .spacing(tokens::GAP_LG)
                .height(Length::Fill),
                row![
                    install_control,
                    t::icon_action(
                        "copy",
                        tr.tr("engine-copy-url"),
                        Some(Message::CopyEngineUrl),
                    ),
                    t::secondary(tr.tr("engine-open-release"), Message::OpenRelease),
                ]
                .spacing(tokens::GAP_SM)
                .wrap(),
            ]
            .spacing(tokens::GAP_SM)
            .into()
        }
        None => t::muted(theme, tr.tr("engine-select-hint")),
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
        column![
            widgets::enum_tabs(
                widgets::labels_vec(&CHANNEL_LABELS),
                studio.channel,
                channel_at,
                Message::Channel,
            ),
            t::muted(theme, channel_help),
            engine_items,
            detail,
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
        .into(),
    )
}

/// A metadata row with a copy button next to its muted label.
fn copy_kv<'a>(
    studio: &Studio,
    theme: &'a Theme,
    label: impl Into<String>,
    value: String,
    copy_value: String,
) -> Ui<'a> {
    row![
        widgets::kv(theme, studio.locale.rtl(), label, value),
        t::secondary(
            studio.locale.tr("action-copy"),
            Message::CopyText(copy_value)
        ),
    ]
    .spacing(tokens::GAP_SM)
    .into()
}
