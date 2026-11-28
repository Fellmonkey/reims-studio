//! Settings screen: theme, engine, ports and setup controls.

use iced::widget::column;
use iced::{Element, Length, Theme};
use shadcn_iced::Mode;
use shadcn_iced::button as si_button;

use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::widgets::field;
use crate::{Channel, Message, Studio, catalog};

/// Renders the settings screen.
pub fn view<'a>(studio: &'a Studio, theme: &Theme) -> Element<'a, Message, Theme> {
    const CHANNELS: [&str; 3] = ["master", "development", "patched"];
    let index = match studio.channel {
        Channel::Master => 0,
        Channel::Development => 1,
        Channel::Patched => 2,
    };
    let channel_tabs: Element<'_, Message, Theme> = shadcn_iced::tabs::tabs(index, |index| {
        Message::Channel(match index {
            0 => Channel::Master,
            1 => Channel::Development,
            _ => Channel::Patched,
        })
    })
    .tab(0, CHANNELS[0])
    .tab(1, CHANNELS[1])
    .tab(2, CHANNELS[2])
    .into();

    let mut engine_items = Vec::new();
    for (index, engine) in studio.engines.iter().enumerate() {
        engine_items.push(
            si_button::button(catalog::line(engine))
                .variant(if studio.selected_engine == Some(index) {
                    si_button::Variant::Secondary
                } else {
                    si_button::Variant::Ghost
                })
                .on_press(Message::SelectEngine(index))
                .into(),
        );
    }

    let mut fix_items: Vec<iced::Element<'_, Message, Theme>> = Vec::new();
    if studio.host_fixes.is_empty() {
        fix_items.push(t::muted(
            theme,
            "Run host checks in setup to see available fixes.",
        ));
    }
    for (index, fix) in studio.host_fixes.iter().enumerate() {
        fix_items.push(
            iced::widget::column![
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
                .spacing(8),
                t::muted(theme, fix.detail.clone()),
                if fix.done {
                    iced::Element::from(iced::widget::Space::new())
                } else {
                    t::secondary("Apply with elevation", Message::ApplyHostFix(index))
                },
            ]
            .spacing(6)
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
                .spacing(8),
            ]
            .spacing(10)
            .into(),
        ),
        t::card_headed(
            "Engine",
            "Active build",
            "GitHub release",
            column![
                channel_tabs,
                column(engine_items).spacing(6),
                iced::widget::row![
                    t::secondary("Refresh from GitHub", Message::RefreshCatalog),
                    t::secondary("Open release page", Message::OpenRelease),
                    t::secondary("Use for VM", Message::ApplyEngine),
                ]
                .spacing(10),
            ]
            .spacing(10)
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
                    "8080",
                    Message::BridgePort
                ),
                field("QMP port", &studio.qmp_port, "4444", Message::QmpPort),
                field(
                    "Vulkan GPU",
                    &studio.gpu_select,
                    "10de:2204 (blank = host default)",
                    Message::GpuSelect
                ),
                iced::widget::row![
                    t::primary("Save settings", Message::SaveSettings),
                    t::secondary("Re-run checks", Message::RunDoctor),
                    t::secondary("Rerun setup", Message::RerunSetup),
                    t::secondary("Create arm64 VM", Message::CreateArmVm),
                ]
                .spacing(10),
            ]
            .spacing(10)
            .into(),
        ),
        t::card_headed(
            "Diagnostics",
            "Host checks",
            "Re-run from here",
            match &studio.preflight {
                Some(report) => {
                    let mut items: Vec<iced::Element<'_, Message, Theme>> = Vec::new();
                    for finding in &report.findings {
                        let tone = match finding.level {
                            reims_platform::preflight::Level::Ok => Tone::Success,
                            reims_platform::preflight::Level::Warning => Tone::Warning,
                            reims_platform::preflight::Level::Blocker => Tone::Error,
                        };
                        items.push(
                            iced::widget::row![
                                t::badge(finding.code, tone),
                                t::body(theme, finding.message.clone())
                            ]
                            .spacing(8)
                            .into(),
                        );
                    }
                    t::scroll_box(column(items).spacing(6))
                }
                None => t::muted(theme, "No report yet. Press Re-run checks."),
            },
        ),
        t::card_headed(
            "Host tuning",
            "Upstream host setup",
            "Elevation required",
            column(fix_items).spacing(10).into(),
        ),
    ]
    .spacing(12)
    .height(Length::Fill)
    .into()
}
