//! Engine page: browse published builds, install one and make it the VM engine.
//!
//! The wizard's engine step stays a single card because it is one step of a
//! fixed flow. This page is the permanent home for the same data, with room for
//! provenance, changelog and the actions a returning user needs.

use iced::widget::{column, container, row, text};
use iced::{Length, Theme};

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{format, tokens, widgets};
use crate::{CatalogState, Message, Studio, catalog, selected};
use reims_core::prelude::{Channel, EngineRelease};

/// Engine channels in tab order; the tab index is an index into this list.
pub(crate) const CHANNELS: [Channel; 3] = [Channel::Master, Channel::Development, Channel::Patched];
/// Tab labels, in the same order as [`CHANNELS`].
pub(crate) const CHANNEL_LABELS: [&str; CHANNELS.len()] = ["master", "development", "patched"];

/// One-line description of each channel, in the same order as [`CHANNELS`].
pub(crate) const CHANNEL_HELP: [&str; CHANNELS.len()] = [
    "Pinned upstream revision — the default, conservative channel.",
    "Newest pinned upstream revisions with the latest WHPX and iGPU fixes (opt-in).",
    "Pinned upstream plus maintainer patches from `patches/*.patch` (opt-in).",
];

/// Shortens a revision for display; canonical hashes stay copyable in full.
/// Deliberately unlike `catalog::short_sha` (8 chars plus an ellipsis for
/// commit entries): revisions here are truncated bare at nine characters.
fn short_revision(revision: &str) -> String {
    revision.chars().take(9).collect()
}

/// One metadata cell of the two-column detail grid.
fn kv_cell<'a>(theme: &'a Theme, label: &'static str, value: String) -> Ui<'a> {
    container(widgets::kv(theme, label, value))
        .width(Length::FillPortion(1))
        .into()
}

/// Maps a tab index back to its channel.
pub(crate) fn channel_at(index: usize) -> Channel {
    CHANNELS.get(index).copied().unwrap_or(Channel::Patched)
}

/// Renders the engine page.
pub fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    if studio.engines.is_empty() {
        return t::scroll_box(t::empty_state(
            "No engine builds yet",
            "Download the published index from GitHub, then pick a build for this host.",
            "Refresh from GitHub",
            Message::RefreshCatalog,
        ));
    }
    let builds = build_list(studio, theme);
    let detail = detail(studio, theme);
    t::scroll_box(
        column![
            summary(studio, theme),
            // Natural height: the outer scroll_box owns scrolling. A Fill
            // height here clipped the detail card (and its actions) at the
            // viewport edge once the summary strip took vertical room.
            row![
                column![builds].width(Length::Fixed(380.0)),
                column![detail].width(Length::Fill),
            ]
            .spacing(tokens::GAP_LG),
        ]
        .spacing(tokens::GAP_LG)
        .width(Length::Fill),
    )
}

/// Top strip: which engine the VM runs now, where engines come from, and what
/// the channels mean — the context the old page made users infer.
fn summary<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let active = studio
        .installed_engine_id
        .as_deref()
        .unwrap_or("no engine installed yet");
    let installed = studio
        .engines
        .iter()
        .filter(|engine| crate::catalog::engine_is_installed(&studio.portable_root, engine))
        .count();
    let source = match studio.catalog_state {
        CatalogState::Remote => "GitHub release (fresh)",
        CatalogState::Cached => "local cache (offline copy)",
        CatalogState::Empty => "not downloaded yet",
    };
    t::card_headed(
        "Engine",
        "Active build & provenance",
        "whose build is this?",
        column![
            row![
                widgets::kv(theme, "Active for the VM", active.to_owned()),
                widgets::kv(theme, "Channel", studio.channel.to_string()),
                widgets::kv(theme, "Installed here", format!("{installed}")),
                widgets::kv(theme, "Catalog", source),
            ]
            .spacing(tokens::GAP_LG)
            .wrap(),
            t::muted(
                theme,
                "An engine is a CI-built bundle: the reims-vgpu guest drivers and virtual GPU \
                 (steelbrain/reims-vgpu) plus the patched QEMU (steelbrain/qemu-reims-vgpu). \
                 This launcher never compiles an engine; it downloads, verifies and selects one.",
            ),
            row![
                t::secondary("Refresh from GitHub", Message::RefreshCatalog),
                t::secondary(
                    "Build documentation",
                    Message::OpenDoc(
                        "https://github.com/Fellmonkey/reims-studio/blob/main/docs/ENGINE.md"
                            .to_owned(),
                    ),
                ),
            ]
            .spacing(tokens::GAP_SM)
            .wrap(),
        ]
        .spacing(tokens::GAP_SM)
        .into(),
    )
}

/// Left column: channel tabs, catalog source and one row per build.
fn build_list<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let channel_tabs = widgets::enum_tabs(
        &CHANNEL_LABELS,
        studio.channel,
        channel_at,
        Message::Channel,
    );
    let source = match studio.catalog_state {
        CatalogState::Remote => "Source: GitHub release",
        CatalogState::Cached => "Source: local cache",
        CatalogState::Empty => "Source: none",
    };
    let rows: Vec<Ui<'a>> = studio
        .engines
        .iter()
        .enumerate()
        .filter(|(_, engine)| engine.channel == studio.channel)
        .map(|(index, engine)| build_row(studio, theme, index, engine))
        .collect();
    let rows: Ui<'a> = if rows.is_empty() {
        t::muted(
            theme,
            "No builds published for this channel yet. Refresh from GitHub or pick another channel.",
        )
    } else {
        t::list_tray(
            theme,
            column(rows).spacing(tokens::GAP_XS).width(Length::Fill),
        )
    };
    let channel_index = CHANNELS
        .iter()
        .position(|channel| *channel == studio.channel)
        .unwrap_or(0);
    t::card_headed(
        "Engine",
        "Published builds",
        "GitHub release",
        column![
            channel_tabs,
            t::muted(theme, CHANNEL_HELP[channel_index]),
            rows,
            row![
                t::secondary("Refresh from GitHub", Message::RefreshCatalog),
                t::muted(theme, source),
            ]
            .spacing(tokens::GAP_SM)
            .wrap(),
        ]
        .spacing(tokens::GAP_MD)
        .into(),
    )
}

/// One selectable build, with its install state visible without opening it.
fn build_row<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    index: usize,
    engine: &'a EngineRelease,
) -> Ui<'a> {
    let installed = crate::catalog::engine_is_installed(&studio.portable_root, engine);
    let active = studio.installed_engine_id.as_deref() == Some(engine.engine_id.as_str());
    let mut badges: Vec<Ui<'a>> = Vec::new();
    if active {
        badges.push(t::badge("Active", Tone::Success));
    } else if installed {
        badges.push(t::badge("Installed", Tone::Info));
    }
    let content: Ui<'a> = column![
        row![
            text(&engine.engine_id).size(14.0).width(Length::Fill),
            row(badges).spacing(tokens::GAP_XS),
        ]
        .spacing(tokens::GAP_XS)
        .align_y(iced::Alignment::Center),
        t::muted(
            theme,
            format!(
                "{} · {} · macOS {}",
                engine
                    .built_at
                    .as_deref()
                    .map(catalog::human_date)
                    .unwrap_or_else(|| String::from("undated")),
                format::bytes(engine.archive_size),
                engine.supported_macos_range
            )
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

/// Right column: everything about the selected build.
fn detail<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let Some(engine) = selected(studio) else {
        return t::card_headed(
            "Engine",
            "No build selected",
            "GitHub release",
            t::empty_state(
                "Nothing to show yet",
                "Refresh the catalog from GitHub, then pick a build on the left.",
                "Refresh from GitHub",
                Message::RefreshCatalog,
            ),
        );
    };
    let installed = crate::catalog::engine_is_installed(&studio.portable_root, engine);
    let active = studio.installed_engine_id.as_deref() == Some(engine.engine_id.as_str());
    let mut badges: Vec<Ui<'a>> = vec![t::badge(engine.channel.to_string(), Tone::Info)];
    if active {
        badges.push(t::badge("Active for the VM", Tone::Success));
    } else if installed {
        badges.push(t::badge("Installed", Tone::Success));
    } else {
        badges.push(t::badge("Not installed", Tone::Warning));
    }

    let install_control: Ui<'a> = if studio.engine_install.installing {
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
        t::badge("Ready to use", Tone::Success)
    } else {
        t::primary("Download and install", Message::InstallEngine)
    };

    let use_for_vm = t::primary_enabled(
        "Use for the VM",
        (installed && !active).then_some(Message::ApplyEngine),
    );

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
    // Fixed height, like the summary above: a Fill-height scroll area inside
    // this column collapses the card's measured height and clips the rows
    // above it (the actions were unreachable).
    let changelog_view: Ui<'a> = if entries.is_empty() {
        match engine.changelog.as_deref() {
            Some(raw) => container(text(raw).size(12.0).width(Length::Fill))
                .height(tokens::LOG_VIEW_H)
                .into(),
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
        container(t::scroll_box(accordion))
            .height(tokens::LOG_VIEW_H)
            .into()
    };

    t::card_headed(
        "Engine",
        "Selected build",
        "Details and release notes",
        column![
            row![
                text(&engine.engine_id).size(18.0).width(Length::Fill),
                row(badges).spacing(tokens::GAP_XS)
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            t::muted(
                theme,
                "Provenance — pinned upstream revisions this bundle was built from:",
            ),
            row![
                kv_cell(theme, "Host", engine.os.to_string()),
                kv_cell(theme, "ABI", engine.abi_version.to_string()),
            ]
            .spacing(tokens::GAP_LG),
            row![
                kv_cell(theme, "macOS", engine.supported_macos_range.clone()),
                kv_cell(theme, "Archive", format::bytes(engine.archive_size)),
            ]
            .spacing(tokens::GAP_LG),
            row![
                kv_cell(
                    theme,
                    "Built",
                    engine
                        .built_at
                        .as_deref()
                        .map(catalog::human_date)
                        .unwrap_or_else(|| String::from("unknown")),
                ),
                kv_cell(
                    theme,
                    "reims-vgpu",
                    engine
                        .source_revision
                        .as_deref()
                        .map(short_revision)
                        .unwrap_or_else(|| String::from("unknown")),
                ),
            ]
            .spacing(tokens::GAP_LG),
            row![
                kv_cell(
                    theme,
                    "QEMU fork",
                    engine
                        .qemu_revision
                        .as_deref()
                        .map(short_revision)
                        .unwrap_or_else(|| String::from("unknown")),
                ),
                row![
                    widgets::kv(
                        theme,
                        "SHA-256",
                        engine.archive_sha256.chars().take(16).collect::<String>(),
                    ),
                    t::secondary("Copy", Message::CopyText(engine.archive_sha256.clone())),
                ]
                .spacing(tokens::GAP_SM)
                .width(Length::FillPortion(1)),
            ]
            .spacing(tokens::GAP_LG),
            row![
                install_control,
                use_for_vm,
                t::icon_action("copy", "Copy download URL", Some(Message::CopyEngineUrl)),
                t::secondary("Release page", Message::OpenRelease),
            ]
            .spacing(tokens::GAP_SM)
            .wrap(),
            format::maybe(summary_view),
            t::muted(theme, "Commit history"),
            changelog_view,
        ]
        .spacing(tokens::GAP_SM)
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use crate::ui::screens::engine::CHANNEL_HELP;
    use crate::ui::screens::engine::CHANNEL_LABELS;
    use crate::ui::screens::engine::CHANNELS;
    use crate::ui::screens::engine::channel_at;
    use crate::ui::screens::engine::short_revision;
    use reims_core::prelude::Channel;

    #[test]
    fn short_revision_truncates_long_revisions_only() {
        assert_eq!(
            short_revision("2d9abe049b8c4fc7717fabd8cb6893d875b9c7b1"),
            "2d9abe049"
        );
        assert_eq!(short_revision("abc"), "abc");
        assert_eq!(CHANNEL_HELP.len(), CHANNELS.len());
    }

    #[test]
    fn channel_tabs_have_one_source_of_truth() {
        for (index, channel) in CHANNELS.iter().enumerate() {
            assert_eq!(CHANNEL_LABELS[index], channel.to_string(), "{channel:?}");
            assert_eq!(channel_at(index), *channel, "tab {index}");
        }
        assert_eq!(channel_at(CHANNELS.len()), Channel::Patched);
    }
}
