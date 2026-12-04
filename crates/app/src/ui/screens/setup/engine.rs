//! Engine step: pick a published build, install it and read its changelog.

use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{Ui, format, tokens, widgets};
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
    let engine_items = widgets::choice_list(
        studio.engines.iter().map(catalog::line),
        studio.selected_engine,
        Message::SelectEngine,
    );
    let detail: Ui<'a> = match selected(studio) {
        Some(engine) => {
            let installed = crate::engine_is_installed(&studio.portable_root, engine);
            let install_control: Ui<'a> = if studio.installing {
                // The bar is the only progress display; the busy toast carries
                // the same numbers, so the card does not repeat them.
                column![
                    t::bytes(studio.install_progress, studio.install_total),
                    t::secondary("Cancel download", Message::CancelInstall),
                ]
                .spacing(tokens::GAP_SM)
                .into()
            } else if studio.install_failed {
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
            let changelog = engine
                .changelog
                .as_deref()
                .unwrap_or("No changelog published yet.");
            let entries = catalog::parse_changelog(changelog);
            let summary_view = catalog::changelog_summary(changelog).map(|summary| {
                column![
                    t::badge("AI summary", Tone::Success),
                    container(t::scroll_box(text(summary).size(12.0))).height(tokens::LOG_VIEW_H),
                ]
                .spacing(tokens::GAP_XS)
                .into()
            });
            let changelog_view: Ui<'a> = if entries.is_empty() {
                t::scroll_box(text(changelog).size(12.0).width(Length::Fill))
            } else {
                let mut accordion = shadcn_iced::accordion::accordion();
                for entry in entries {
                    accordion = accordion.item(
                        format!(
                            "{} · {}",
                            catalog::short_sha(&entry.sha),
                            catalog::human_date(&entry.date)
                        ),
                        column![text(entry.subject).size(13.0), text(entry.body).size(12.0)]
                            .spacing(tokens::GAP_XS),
                    );
                }
                t::scroll_box(accordion)
            };
            column![
                text(&engine.engine_id).size(15.0),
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
                        format::maybe(
                            engine.built_at.as_deref().map(|built| {
                                widgets::kv(theme, "Built", catalog::human_date(built))
                            })
                        ),
                        format::maybe(
                            engine.source_revision.as_deref().map(|revision| {
                                copy_kv(
                                    theme,
                                    "Source commit",
                                    catalog::short_sha(revision),
                                    revision.to_owned(),
                                )
                            })
                        ),
                        format::maybe(
                            engine.qemu_revision.as_deref().map(|revision| {
                                copy_kv(
                                    theme,
                                    "QEMU commit",
                                    catalog::short_sha(revision),
                                    revision.to_owned(),
                                )
                            })
                        ),
                        format::maybe(summary_view),
                    ]
                    .spacing(tokens::GAP_SM)
                    .width(Length::FillPortion(2)),
                    column![
                        t::muted(theme, "Commit history"),
                        changelog_view,
                    ]
                    .spacing(tokens::GAP_XS)
                    .width(Length::FillPortion(3)),
                ]
                .spacing(tokens::GAP_LG)
                .height(Length::Fill),
                row![
                    install_control,
                    t::secondary("Copy download URL", Message::CopyEngineUrl),
                    t::secondary("Open release page", Message::OpenRelease),
                ]
                .spacing(tokens::GAP_SM),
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
fn copy_kv<'a>(
    theme: &'a Theme,
    label: &'static str,
    value: String,
    copy_value: String,
) -> Ui<'a> {
    row![
        widgets::kv(theme, label, value),
        t::secondary("Copy", Message::CopyText(copy_value)),
    ]
    .spacing(tokens::GAP_SM)
    .into()
}
