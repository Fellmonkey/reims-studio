//! Settings screen: theme, engine, ports and setup controls.

use iced::widget::column;
use iced::{Length, Theme};
use shadcn_iced::Mode;

use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::widgets::{self, field};
use crate::ui::{Ui, format, tokens};
use crate::{Channel, Field, Message, Studio, catalog};

/// Renders the settings screen.
pub fn view<'a>(studio: &'a Studio, theme: &Theme) -> Ui<'a> {
    const CHANNELS: [&str; 3] = ["master", "development", "patched"];
    let channel_tabs = widgets::enum_tabs(
        &CHANNELS,
        studio.channel,
        |index| match index {
            0 => Channel::Master,
            1 => Channel::Development,
            _ => Channel::Patched,
        },
        Message::Channel,
    );

    let engine_items = widgets::choice_list(
        studio.engines.iter().map(catalog::line),
        studio.selected_engine,
        Message::SelectEngine,
    );

    let mut fix_items: Vec<Ui<'a>> = Vec::new();
    if studio.host_fixes.is_empty() {
        fix_items.push(t::muted(
            theme,
            "Run host checks in setup to see available fixes.",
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
                    t::secondary("Dark", Message::SetTheme(Mode::Dark)),
                    t::secondary("Light", Message::SetTheme(Mode::Light)),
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
                field("Bridge port", &studio.bridge_port, "8080", |value| {
                    Message::Edit(Field::BridgePort, value)
                }),
                field("QMP port", &studio.qmp_port, "4444", |value| {
                    Message::Edit(Field::QmpPort, value)
                }),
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
                    let mut items: Vec<Ui<'a>> = Vec::new();
                    for finding in &report.findings {
                        let tone = t::tone_for(finding.level);
                        items.push(
                            iced::widget::row![
                                t::badge(finding.code, tone),
                                t::body(theme, finding.message.clone())
                            ]
                            .spacing(tokens::GAP_SM)
                            .into(),
                        );
                    }
                    t::scroll_box(column(items).spacing(tokens::GAP_XS))
                }
                None => t::muted(theme, "No report yet. Press Re-run checks."),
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
