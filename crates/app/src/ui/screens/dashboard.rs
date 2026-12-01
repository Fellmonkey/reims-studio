//! Post-setup home screen.

use iced::widget::{column, row, slider, text};
use iced::{Length, Theme};

use crate::ui::theme as t;
use crate::ui::{Ui, format, tokens, widgets};
use crate::{Message, Page, Studio, catalog, selected};

/// Renders the compact dashboard.
pub fn view<'a>(studio: &'a Studio, theme: &Theme) -> Ui<'a> {
    let engine =
        selected(studio).map_or_else(|| String::from("No engine selected."), catalog::line);
    let log_page = studio
        .log_page
        .min(studio.logs.len().saturating_sub(crate::LOG_LINES));
    let (verdict, verdict_tone) = format::verdict(studio.preflight.as_ref());
    let (installer_text, installer_tone) = format::badge_for(&studio.installer);
    column![
        t::card_headed(
            "Active setup",
            "Current engine",
            "Portable",
            column![
                t::badge(verdict, verdict_tone),
                t::body(theme, engine),
                t::muted(theme, format!("Channel: {}", studio.channel)),
                t::badge(installer_text, installer_tone),
                row![
                    t::secondary("Change engine", Message::Stage(Page::Settings)),
                    t::secondary("Open release page", Message::OpenRelease),
                    t::secondary("Render QEMU command", Message::BuildCommand),
                    t::secondary("Eject installer", Message::EjectInstaller),
                    t::secondary("Prepare installer", Message::PrepareInstaller),
                    t::primary("Start VM", Message::StartVm),
                    t::secondary("Stop VM", Message::StopVm),
                    t::secondary("VM status", Message::VmStatus),
                    t::secondary("Snapshot", Message::SnapshotVm),
                    t::secondary("Re-run checks", Message::RunDoctor),
                ]
                .spacing(tokens::GAP_SM)
                .wrap(),
                if let Some(status) = &studio.vm_status {
                    t::muted(theme, format!("QMP status: {status}"))
                } else {
                    t::muted(theme, "QMP status not queried yet.")
                },
            ]
            .spacing(tokens::GAP_MD)
            .into(),
        ),
        t::card_headed(
            "Inspector",
            "VM configuration",
            "vm.toml",
            column![
                t::muted(
                    theme,
                    format!(
                        "{} · {} MiB · {} vCPUs · {}",
                        studio.vm_name, studio.ram, studio.vcpus, studio.resolution
                    )
                ),
                t::muted(
                    theme,
                    studio.vm_config.as_ref().map_or_else(
                        || String::from("No vm.toml found."),
                        |config| format!(
                            "Graphics: {:?} · disk: {:?} · installer: {}",
                            config.graphics,
                            config.disk_bus,
                            if config.installer_attached {
                                "attached"
                            } else {
                                "ejected"
                            }
                        ),
                    )
                ),
            ]
            .spacing(tokens::GAP_XS)
            .into(),
        ),
        t::card_headed(
            "Telemetry",
            "Memory",
            "Last host check",
            t::muted(
                theme,
                match studio.host_available_mib {
                    Some(mib) => format!(
                        "VM {} MiB planned · host {mib} MiB available to VMs",
                        studio.ram
                    ),
                    None => String::from("Run host checks to measure available memory."),
                },
            ),
        ),
        t::card_headed(
            "Diagnostics",
            "Launcher log",
            "Live",
            column![
                t::scroll_box(text(studio.logs.page(log_page, crate::LOG_LINES)).size(12.0)),
                slider(
                    0.0..=studio.logs.len().saturating_sub(crate::LOG_LINES) as f32,
                    log_page as f32,
                    Message::LogPage,
                ),
                widgets::action_bar(
                    Vec::new(),
                    vec![
                        t::secondary(
                            if studio.paused { "Resume" } else { "Pause" },
                            Message::Pause
                        ),
                        t::secondary(
                            "Latest",
                            Message::LogPage(
                                studio.logs.len().saturating_sub(crate::LOG_LINES) as f32
                            )
                        ),
                        t::secondary("Copy page", Message::CopyLogs),
                    ],
                ),
            ]
            .spacing(tokens::GAP_SM)
            .into(),
        ),
    ]
    .spacing(tokens::GAP_LG)
    .height(Length::Fill)
    .into()
}
