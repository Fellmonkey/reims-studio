//! Post-setup home screen.

use iced::widget::{column, row, slider, text};
use iced::{Element, Length, Theme};

use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::{Message, Stage, Studio, catalog, selected};

fn vm_config(studio: &Studio) -> Option<reims_core::contracts::VmConfig> {
    let path = studio
        .portable_root
        .join("vms")
        .join(&studio.vm_name)
        .join("vm.toml");
    reims_core::contracts::load_toml(&path).ok()
}

/// Renders the compact dashboard.
pub fn view<'a>(studio: &'a Studio, theme: &Theme) -> Element<'a, Message, Theme> {
    let engine =
        selected(studio).map_or_else(|| String::from("No engine selected."), catalog::line);
    let log_page = studio
        .log_page
        .min(studio.logs.len().saturating_sub(crate::LOG_LINES));
    let verdict = studio.preflight.as_ref().map_or_else(
        || String::from("checks not run"),
        |report| {
            let blockers = report
                .findings
                .iter()
                .filter(|f| f.level == reims_platform::preflight::Level::Blocker)
                .count();
            let warnings = report
                .findings
                .iter()
                .filter(|f| f.level == reims_platform::preflight::Level::Warning)
                .count();
            if blockers > 0 {
                format!("host has {blockers} blocker(s)")
            } else if warnings > 0 {
                format!("host ready with {warnings} warning(s)")
            } else {
                "host ready".to_string()
            }
        },
    );
    let tone = if verdict == "host ready" {
        Tone::Success
    } else {
        Tone::Warning
    };
    column![
        t::card_headed(
            "Active setup",
            "Current engine",
            "Portable",
            column![
                t::badge(verdict, tone),
                t::body(theme, engine),
                t::muted(theme, format!("Channel: {}", studio.channel)),
                match &studio.installer {
                    crate::InstallerState::Ready => {
                        t::badge("Installer attached", Tone::Success)
                    }
                    crate::InstallerState::Failed(error) => {
                        t::badge(format!("Installer: {error}"), Tone::Error)
                    }
                    crate::InstallerState::Downloading(message) => {
                        t::badge(message.clone(), Tone::Warning)
                    }
                    crate::InstallerState::Idle => {
                        t::badge("Installer not prepared", Tone::Warning)
                    }
                },
                row![
                    t::secondary("Change engine", Message::Stage(Stage::Settings)),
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
                .spacing(8),
                if let Some(status) = &studio.vm_status {
                    t::muted(theme, format!("QMP status: {status}"))
                } else {
                    t::muted(theme, "QMP status not queried yet.")
                },
            ]
            .spacing(10)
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
                    vm_config(studio).map_or_else(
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
            .spacing(6)
            .into(),
        ),
        t::card_headed(
            "Telemetry",
            "Host / VM RAM",
            "Present mode",
            t::meter(theme, studio.ram_usage),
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
                row![
                    t::secondary(
                        if studio.paused { "Resume" } else { "Pause" },
                        Message::Pause
                    ),
                    t::secondary(
                        "Latest",
                        Message::LogPage(studio.logs.len().saturating_sub(crate::LOG_LINES) as f32)
                    ),
                    t::secondary("Copy page", Message::CopyLogs),
                ]
                .spacing(8),
            ]
            .spacing(8)
            .into(),
        ),
    ]
    .spacing(12)
    .height(Length::Fill)
    .into()
}
