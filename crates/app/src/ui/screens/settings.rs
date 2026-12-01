//! Settings screen: theme, engine, ports and setup controls.

use iced::widget::column;
use iced::{Length, Theme};
use shadcn_iced::Mode;

use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::widgets::{self, field};
use crate::ui::{Ui, format, tokens};
use crate::{Channel, Field, Message, Studio, catalog};

/// Engine channels in tab order; the tab index is an index into this list.
const CHANNELS: [Channel; 3] = [Channel::Master, Channel::Development, Channel::Patched];
/// Tab labels, in the same order as [`CHANNELS`].
const CHANNEL_LABELS: [&str; CHANNELS.len()] = ["master", "development", "patched"];

/// Maps a tab index back to its channel.
fn channel_at(index: usize) -> Channel {
    CHANNELS.get(index).copied().unwrap_or(Channel::Patched)
}

/// Renders the settings screen.
pub fn view<'a>(studio: &'a Studio, theme: &Theme) -> Ui<'a> {
    let channel_tabs = widgets::enum_tabs(
        &CHANNEL_LABELS,
        studio.channel,
        channel_at,
        Message::Channel,
    );

    let engine_items = widgets::choice_list(
        studio.engines.iter().map(catalog::line),
        studio.selected_engine,
        Message::SelectEngine,
    );

    let mut fix_items: Vec<Ui<'a>> = Vec::new();
    if studio.host_fixes.is_empty() {
        fix_items.push(t::empty_state(
            "Nothing to tune",
            "Run host checks in setup to see available fixes.",
            "Re-run checks",
            Message::RunDoctor,
        ));
    }
    for (index, fix) in studio.host_fixes.iter().enumerate() {
        fix_items.push(
            column![
                iced::widget::row![
                    t::body(theme, fix.title.clone()),
                    t::badge(
                        if fix.done {
                            "Applied"
                        } else {
                            "Needs attention"
                        },
                        if fix.done {
                            Tone::Success
                        } else {
                            Tone::Warning
                        }
                    ),
                ]
                .spacing(tokens::GAP_SM),
                t::muted(theme, fix.detail.clone()),
                format::maybe(
                    (!fix.done).then(|| t::secondary(
                        "Apply with elevation",
                        Message::ApplyHostFix(index)
                    ))
                ),
            ]
            .spacing(tokens::GAP_XS)
            .into(),
        );
    }

    column![
        t::card_headed(
            "Preferences",
            "Appearance",
            "Theme",
            column![
                t::muted(theme, "Dark and light use the same shadcn tokens."),
                iced::widget::row![
                    t::choice(
                        "Dark",
                        Message::SetTheme(Mode::Dark),
                        studio.mode == Mode::Dark,
                    ),
                    t::choice(
                        "Light",
                        Message::SetTheme(Mode::Light),
                        studio.mode == Mode::Light,
                    ),
                ]
                .spacing(tokens::GAP_SM),
            ]
            .spacing(tokens::GAP_MD)
            .into(),
        ),
        t::card_headed(
            "Engine",
            "Active build",
            "GitHub release",
            column![
                channel_tabs,
                engine_items,
                iced::widget::row![
                    t::secondary("Refresh from GitHub", Message::RefreshCatalog),
                    t::secondary("Open release page", Message::OpenRelease),
                    t::secondary("Use for VM", Message::ApplyEngine),
                ]
                .spacing(tokens::GAP_MD),
            ]
            .spacing(tokens::GAP_MD)
            .into(),
        ),
        t::card_headed(
            "Advanced",
            "Ports and saves",
            "settings.toml",
            column![
                field(
                    "Bridge port",
                    &studio.bridge_port,
                    crate::constants::DEFAULT_BRIDGE_PORT,
                    |value| Message::Edit(Field::BridgePort, value),
                ),
                field(
                    "QMP port",
                    &studio.qmp_port,
                    crate::constants::DEFAULT_QMP_PORT,
                    |value| Message::Edit(Field::QmpPort, value),
                ),
                field(
                    "Vulkan GPU",
                    &studio.gpu_select,
                    "10de:2204 (blank = host default)",
                    |value| Message::Edit(Field::GpuSelect, value),
                ),
                iced::widget::row![
                    t::primary("Save settings", Message::SaveSettings),
                    t::secondary("Re-run checks", Message::RunDoctor),
                    t::secondary("Rerun setup", Message::RerunSetup),
                    t::secondary("Create arm64 VM", Message::CreateArmVm),
                ]
                .spacing(tokens::GAP_MD),
            ]
            .spacing(tokens::GAP_MD)
            .into(),
        ),
        t::card_headed(
            "Diagnostics",
            "Host checks",
            "Re-run from here",
            match &studio.preflight {
                Some(report) => {
                    t::scroll_box(widgets::finding_list(theme, &report.findings, |_| None))
                }
                None => t::empty_state(
                    "No report yet.",
                    "Press Re-run checks to probe this PC.",
                    "Re-run checks",
                    Message::RunDoctor,
                ),
            },
        ),
        t::card_headed(
            "Host tuning",
            "Upstream host setup",
            "Elevation required",
            column(fix_items).spacing(tokens::GAP_MD).into(),
        ),
    ]
    .spacing(tokens::GAP_LG)
    .height(Length::Fill)
    .into()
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
        // A stale index can only come from the widget, never from the contract.
        assert_eq!(channel_at(CHANNELS.len()), Channel::Patched);
    }
}
