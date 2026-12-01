//! Summary step: the chosen engine, the VM and the host verdict side by side.

use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{Ui, format, tokens, widgets};
use crate::{Studio, selected};
use iced::Theme;
use iced::widget::{column, row};
use reims_platform::preflight::Level;

/// Renders the summary card.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let engine = selected(studio).map_or_else(
        || String::from("none"),
        |engine| {
            format!(
                "{} ({}, ABI {})",
                engine.engine_id, engine.channel, engine.abi_version
            )
        },
    );
    let verdict = studio.preflight.as_ref().map_or_else(
        || String::from("not run"),
        |report| {
            let blockers = format::count_findings(report, Level::Blocker);
            let warnings = format::count_findings(report, Level::Warning) - blockers;
            let passed = report.findings.len() - blockers - warnings;
            format!("{blockers} blockers · {warnings} warnings · {passed} passed")
        },
    );
    let mut rows: Vec<Ui<'_>> = vec![
        widgets::kv(theme, "Engine", engine),
        widgets::kv(theme, "macOS", studio.macos_version.clone()),
        widgets::kv(theme, "VM", studio.vm_name.clone()),
        row![
            t::muted(theme, "Installer"),
            match &studio.installer {
                crate::InstallerState::Ready => t::badge("attached", Tone::Success),
                crate::InstallerState::Failed(error) => {
                    t::badge(error.clone(), Tone::Error)
                }
                crate::InstallerState::Downloading(_) => {
                    t::badge("Preparing installer", Tone::Warning)
                }
                crate::InstallerState::Idle => t::badge("not prepared", Tone::Warning),
            }
        ]
        .spacing(tokens::GAP_LG)
        .into(),
        row![
            t::muted(theme, "QEMU"),
            if studio.vm_launched {
                t::badge("running", Tone::Success)
            } else {
                t::badge(
                    studio.vm_launch_error.as_deref().unwrap_or("not started"),
                    Tone::Error,
                )
            }
        ]
        .spacing(tokens::GAP_LG)
        .into(),
        widgets::kv_rows(
            theme,
            &[
                ("Host checks", verdict),
                (
                    "Ports",
                    format!("bridge {} · QMP {}", studio.bridge_port, studio.qmp_port),
                ),
                (
                    "Portable folder",
                    studio.portable_root.display().to_string(),
                ),
            ],
        ),
    ];
    rows.insert(
        0,
        if crate::setup_succeeded(studio) {
            t::badge("Setup complete", Tone::Success)
        } else {
            t::badge(
                "Setup not complete: fix the VM or installer above",
                Tone::Error,
            )
        },
    );
    t::card("Summary", column(rows).spacing(tokens::GAP_SM).into())
}
