//! Summary step: the chosen engine, the VM and the host verdict side by side.

use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{Ui, format, tokens, widgets};
use crate::{Studio, selected};
use iced::Theme;
use iced::widget::{column, row};
use reims_platform::preflight::Level;

/// One row of the summary card, in display order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SummaryRow {
    /// A plain `label → value` line.
    Text(&'static str, String),
    /// The installer state badge.
    Installer,
    /// The QEMU state badge.
    Qemu,
}

/// Rows of the summary card, independent of any widget.
///
/// Keeping the model separate from rendering lets the order and the wording be
/// tested without an iced runtime.
fn summary_rows(studio: &Studio) -> Vec<SummaryRow> {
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
    vec![
        SummaryRow::Text("Engine", engine),
        SummaryRow::Text("macOS", studio.macos_version.clone()),
        SummaryRow::Text("VM", studio.vm_name.clone()),
        SummaryRow::Installer,
        SummaryRow::Qemu,
        SummaryRow::Text("Host checks", verdict),
        SummaryRow::Text(
            "Ports",
            format!("bridge {} · QMP {}", studio.bridge_port, studio.qmp_port),
        ),
        SummaryRow::Text(
            "Portable folder",
            studio.portable_root.display().to_string(),
        ),
    ]
}

/// Renders the summary card.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let mut rows: Vec<Ui<'a>> = summary_rows(studio)
        .into_iter()
        .map(|entry| match entry {
            SummaryRow::Text(label, value) => widgets::kv(theme, label, value),
            SummaryRow::Installer => installer_row(theme, studio),
            SummaryRow::Qemu => qemu_row(theme, studio),
        })
        .collect();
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

/// Installer state, as a badge next to its label.
fn installer_row<'a>(theme: &Theme, studio: &Studio) -> Ui<'a> {
    row![
        t::muted(theme, "Installer"),
        match &studio.installer {
            crate::InstallerState::Ready => t::badge("attached", Tone::Success),
            crate::InstallerState::Failed(error) => t::badge(error.clone(), Tone::Error),
            crate::InstallerState::Downloading(_) => {
                t::badge("Preparing installer", Tone::Warning)
            }
            crate::InstallerState::Idle => t::badge("not prepared", Tone::Warning),
        }
    ]
    .spacing(tokens::GAP_LG)
    .into()
}

/// QEMU state, as a badge next to its label.
fn qemu_row<'a>(theme: &Theme, studio: &Studio) -> Ui<'a> {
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
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn studio() -> (tempfile::TempDir, Studio) {
        let directory = tempfile::tempdir().expect("temp dir");
        let settings =
            reims_core::contracts::Settings::for_host(reims_core::contracts::HostOs::current());
        let studio = crate::boot_from(directory.path().to_path_buf(), settings, None).0;
        (directory, studio)
    }

    fn text(rows: &[SummaryRow], label: &str) -> String {
        rows.iter()
            .find_map(|row| match row {
                SummaryRow::Text(name, value) if *name == label => Some(value.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing row {label}"))
    }

    #[test]
    fn summary_rows_keep_their_order_and_wording() {
        let (_directory, mut studio) = studio();
        studio.bridge_port = String::from("8080");
        studio.qmp_port = String::from("4444");
        let rows = summary_rows(&studio);
        let labels: Vec<&str> = rows
            .iter()
            .map(|row| match row {
                SummaryRow::Text(label, _) => *label,
                SummaryRow::Installer => "Installer",
                SummaryRow::Qemu => "QEMU",
            })
            .collect();
        assert_eq!(
            labels,
            [
                "Engine",
                "macOS",
                "VM",
                "Installer",
                "QEMU",
                "Host checks",
                "Ports",
                "Portable folder",
            ]
        );
        assert_eq!(text(&rows, "Engine"), "none");
        assert_eq!(text(&rows, "Host checks"), "not run");
        assert_eq!(text(&rows, "Ports"), "bridge 8080 · QMP 4444");
        assert_eq!(
            text(&rows, "Portable folder"),
            studio.portable_root.display().to_string()
        );
    }
}
