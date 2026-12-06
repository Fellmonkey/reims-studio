//! Engine step: pick a published build, install it and read its changelog.

use crate::ui::element::Ui;
use crate::ui::screens::engine::{CHANNEL_HELP, CHANNEL_LABELS, CHANNELS, channel_at};
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{format, tokens, widgets};
use crate::{Message, Studio, catalog, selected};
use iced::Length;
use iced::Theme;
use iced::widget::{column, container, row, text};

/// Renders the engine selection card.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    if studio.engines.is_empty() {
        return t::empty_state(
            "No engine builds yet",
            "Download the published index from GitHub, then pick a build for this host.",
            "Download from GitHub",
            Message::RefreshCatalog,
        );
    }
    let filtered: Vec<(usize, String)> = studio
        .engines
        .iter()
        .enumerate()
        .filter(|(_, engine)| engine.channel == studio.channel)
        .map(|(index, engine)| (index, catalog::line(engine)))
        .collect();
    let engine_items: Ui<'a> = if filtered.is_empty() {
        t::muted(
            theme,
            "No builds published for this channel yet. Refresh from GitHub or pick another channel.",
        )
    } else {
        widgets::choice_list(
            theme,
            filtered,
            studio.selected_engine,
            Message::SelectEngine,
        )
    };
    let channel_index = CHANNELS
        .iter()
        .position(|channel| *channel == studio.channel)
        .unwrap_or(0);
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
                    t::secondary("Cancel download", Message::CancelInstall),
                ]
                .spacing(tokens::GAP_SM)
                .into()
            } else if studio.engine_install.failed {
                column![
                    t::badge("Download failed", Tone::Error),
                    t::primary("Retry install", Message::RetryInstall),
                ]
                .spacing(tokens::GAP_SM)
                .into()
            } else if installed {
                t::badge("Installed", Tone::Success)
            } else {
                t::primary("Download and install", Message::InstallEngine)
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
                        t::badge("AI summary", Tone::Success),
                        container(t::scroll_box(text(summary).size(12.0).width(Length::Fill)))
                            .height(tokens::LOG_VIEW_H),
                    ]
                    .spacing(tokens::GAP_XS)
                    .into()
                });
            let changelog_view: Ui<'a> = if entries.is_empty() {
                match engine.changelog.as_deref() {
                    Some(changelog) => {
                        t::scroll_box(text(changelog).size(12.0).width(Length::Fill))
                    }
                    None => t::muted(theme, "No changelog published yet."),
                }
            } else {
                let mut accordion = shadcn_iced::accordion::accordion().bordered(true);
                for entry in entries {
                    accordion = accordion.item(
                        format!(
                            "{} · {}",
                            catalog::short_sha(&entry.sha),
                            catalog::human_date(&entry.date)
                        ),
                        column![
                            text(entry.subject).size(13.0).width(Length::Fill),
                            text(entry.body).size(12.0).width(Length::Fill)
                        ]
                        .spacing(tokens::GAP_XS),
                    );
                }
                t::scroll_box(accordion)
            };
            column![
                text(&engine.engine_id).size(15.0).width(Length::Fill),
                t::muted(
                    theme,
                    format!(
                        "ABI {} · macOS {} · {}",
                        engine.abi_version,
                        engine.supported_macos_range,
                        format::bytes(engine.archive_size)
                    )
                ),
                row![
                    column![
                        widgets::kv(theme, "Channel", engine.channel.to_string()),
                        widgets::kv(theme, "Host", engine.os.to_string()),
                        format::maybe(engine.built_at.as_deref().map(|built| {
                            widgets::kv(theme, "Built", catalog::human_date(built))
                        })),
                        format::maybe(engine.source_revision.as_deref().map(|revision| {
                            copy_kv(
                                theme,
                                "Source commit",
                                catalog::short_sha(revision),
                                revision.to_owned(),
                            )
                        })),
                        format::maybe(engine.qemu_revision.as_deref().map(|revision| {
                            copy_kv(
                                theme,
                                "QEMU commit",
                                catalog::short_sha(revision),
                                revision.to_owned(),
                            )
                        })),
                        copy_kv(
                            theme,
                            "SHA-256",
                            engine.archive_sha256.chars().take(16).collect(),
                            engine.archive_sha256.clone(),
                        ),
                        format::maybe(summary_view),
                    ]
                    .spacing(tokens::GAP_SM)
                    .width(Length::FillPortion(2)),
                    column![t::muted(theme, "Commit history"), changelog_view,]
                        .spacing(tokens::GAP_XS)
                        .width(Length::FillPortion(3)),
                ]
                .spacing(tokens::GAP_LG)
                .height(Length::Fill),
                row![
                    install_control,
                    t::icon_action("copy", "Copy download URL", Some(Message::CopyEngineUrl)),
                    t::secondary("Open release page", Message::OpenRelease),
                ]
                .spacing(tokens::GAP_SM)
                .wrap(),
            ]
            .spacing(tokens::GAP_SM)
            .into()
        }
        None => t::muted(theme, "Select a build to see its details."),
    };
    t::card_headed(
        "Engine selection",
        "Choose an engine",
        "GitHub release",
        column![
            widgets::enum_tabs(
                &CHANNEL_LABELS,
                studio.channel,
                channel_at,
                Message::Channel,
            ),
            t::muted(theme, CHANNEL_HELP[channel_index]),
            engine_items,
            detail,
            row![
                t::secondary("Refresh from GitHub", Message::RefreshCatalog),
                t::muted(
                    theme,
                    match studio.catalog_state {
                        crate::CatalogState::Remote => "Source: GitHub release",
                        crate::CatalogState::Cached => "Source: local cache",
                        crate::CatalogState::Empty => "Source: none",
                    }
                ),
            ]
            .spacing(tokens::GAP_MD),
        ]
        .spacing(tokens::GAP_LG)
        .into(),
    )
}

/// A metadata row with a copy button next to its muted label.
fn copy_kv<'a>(theme: &'a Theme, label: &'static str, value: String, copy_value: String) -> Ui<'a> {
    row![
        widgets::kv(theme, label, value),
        t::secondary("Copy", Message::CopyText(copy_value)),
    ]
    .spacing(tokens::GAP_SM)
    .into()
}
