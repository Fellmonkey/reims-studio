//! Engine page: browse published builds, install one and make it the VM engine.
//!
//! The wizard's engine step stays a single card because it is one step of a
//! fixed flow. This page is the permanent home for the same data, with room for
//! provenance, changelog and the actions a returning user needs.

use iced::widget::{column, container, row, text};
use iced::{Length, Theme};
use shadcn_iced::button as si_button;

use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{Ui, format, tokens, widgets};
use crate::{CatalogState, Message, Studio, catalog, selected};
use reims_core::prelude::{Channel, EngineRelease};

/// Engine channels in tab order; the tab index is an index into this list.
const CHANNELS: [Channel; 3] = [Channel::Master, Channel::Development, Channel::Patched];
/// Tab labels, in the same order as [`CHANNELS`].
const CHANNEL_LABELS: [&str; CHANNELS.len()] = ["master", "development", "patched"];

/// Maps a tab index back to its channel.
fn channel_at(index: usize) -> Channel {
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
        row![
            column![builds].width(Length::Fixed(360.0)),
            column![detail].width(Length::Fill),
        ]
        .spacing(tokens::GAP_LG)
        .height(Length::Fill),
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
    let rows: Vec<Ui<'a>> = if studio.engines.is_empty() {
        vec![t::muted(
            theme,
            "No builds yet. Download the published index to see what is available for this host.",
        )]
    } else {
        studio
            .engines
            .iter()
            .enumerate()
            .map(|(index, engine)| build_row(studio, theme, index, engine))
            .collect()
    };
    t::card_headed(
        "Engine",
        "Published builds",
        "GitHub release",
        column![
            channel_tabs,
            column(rows).spacing(tokens::GAP_XS),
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
    let installed = crate::engine_is_installed(&studio.portable_root, engine);
    let active = studio.installed_engine_id.as_deref() == Some(engine.engine_id.as_str());
    let mut badges: Vec<Ui<'a>> = Vec::new();
    if active {
        badges.push(t::badge("Active", Tone::Success));
    } else if installed {
        badges.push(t::badge("Installed", Tone::Info));
    }
    let content: Ui<'a> = column![
        row![
            text(&engine.engine_id).size(14.0),
            row(badges).spacing(tokens::GAP_XS),
        ]
        .spacing(tokens::GAP_XS)
        .align_y(iced::Alignment::Center),
        t::muted(
            theme,
            format!(
                "{} · {} · macOS {}",
                engine.channel,
                format::bytes(engine.archive_size),
                engine.supported_macos_range
            )
        ),
    ]
    .spacing(2)
    .into();
    si_button::Button::new(content)
        .variant(if studio.selected_engine == Some(index) {
            si_button::Variant::Secondary
        } else {
            si_button::Variant::Ghost
        })
        .width(Length::Fill)
        .on_press(Message::SelectEngine(index))
        .into()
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
    let installed = crate::engine_is_installed(&studio.portable_root, engine);
    let active = studio.installed_engine_id.as_deref() == Some(engine.engine_id.as_str());
    let mut badges: Vec<Ui<'a>> = vec![t::badge(engine.channel.to_string(), Tone::Info)];
    if active {
        badges.push(t::badge("Active for the VM", Tone::Success));
    } else if installed {
        badges.push(t::badge("Installed", Tone::Success));
    } else {
        badges.push(t::badge("Not installed", Tone::Warning));
    }

    let install_control: Ui<'a> = if studio.installing {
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
        t::badge("Ready to use", Tone::Success)
    } else {
        t::primary("Download and install", Message::InstallEngine)
    };

    let use_for_vm = t::primary_enabled(
        "Use for the VM",
        (installed && !active).then_some(Message::ApplyEngine),
    );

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
                format!("{} · {}", entry.sha, entry.date),
                column![text(entry.subject).size(13.0), text(entry.body).size(12.0)]
                    .spacing(tokens::GAP_XS),
            );
        }
        t::scroll_box(accordion)
    };

    t::card_headed(
        "Engine",
        "Selected build",
        "Details and release notes",
        column![
            row![
                text(&engine.engine_id).size(18.0),
                row(badges).spacing(tokens::GAP_XS)
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
            widgets::kv(theme, "ABI", engine.abi_version.to_string()),
            widgets::kv(theme, "macOS", engine.supported_macos_range.clone()),
            widgets::kv(theme, "Archive", format::bytes(engine.archive_size)),
            widgets::kv(
                theme,
                "Built",
                engine
                    .built_at
                    .clone()
                    .unwrap_or_else(|| String::from("unknown")),
            ),
            widgets::kv(
                theme,
                "Source",
                engine
                    .source_revision
                    .clone()
                    .unwrap_or_else(|| String::from("unknown")),
            ),
            widgets::kv(
                theme,
                "QEMU",
                engine
                    .qemu_revision
                    .clone()
                    .unwrap_or_else(|| String::from("unknown")),
            ),
            row![
                install_control,
                use_for_vm,
                t::secondary("Copy URL", Message::CopyEngineUrl),
                t::secondary("Release page", Message::OpenRelease),
            ]
            .spacing(tokens::GAP_SM)
            .wrap(),
            t::muted(theme, "Commit history"),
            format::maybe(summary_view),
            changelog_view,
        ]
        .spacing(tokens::GAP_SM)
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_tabs_have_one_source_of_truth() {
        for (index, channel) in CHANNELS.iter().enumerate() {
            assert_eq!(CHANNEL_LABELS[index], channel.to_string(), "{channel:?}");
            assert_eq!(channel_at(index), *channel, "tab {index}");
        }
        assert_eq!(channel_at(CHANNELS.len()), Channel::Patched);
    }
}
