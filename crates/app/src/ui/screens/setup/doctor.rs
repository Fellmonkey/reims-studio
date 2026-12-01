//! Doctor step: host checks, findings and their inline fixes.

use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{Ui, format, tokens};
use crate::{Message, Studio, warning_signature};
use iced::Theme;
use iced::widget::{checkbox, column, row};
use reims_platform::preflight::Level;

/// Renders the diagnostics card.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let body: Ui<'a> = match &studio.preflight {
        None => {
            let checking = studio
                .pending_action
                .as_ref()
                .is_some_and(|job| job.kind == crate::ActionKind::Doctor && job.is_busy());
            column![
                t::body(
                    theme,
                    if checking {
                        "Checking this PC..."
                    } else {
                        "Checks have not run yet."
                    }
                ),
                t::muted(
                    theme,
                    if checking {
                        "Host probes can take a few seconds."
                    } else {
                        "Press Run checks on the previous step."
                    }
                ),
            ]
            .spacing(tokens::GAP_SM)
            .into()
        }
        Some(report) => {
            let blockers = format::count_findings(report, Level::Blocker);
            let warnings = format::count_findings(report, Level::Warning) - blockers;
            let passed = report.findings.len() - blockers - warnings;
            let mut items: Vec<Ui<'a>> = vec![
                row![
                    t::badge(format!("{blockers} blockers"), Tone::Error),
                    t::badge(format!("{warnings} warnings"), Tone::Warning),
                    t::badge(format!("{passed} passed"), Tone::Success),
                ]
                .spacing(tokens::GAP_SM)
                .into(),
            ];
            for finding in &report.findings {
                let tone = t::tone_for(finding.level);
                items.push(
                    row![
                        t::badge(finding.code, tone),
                        t::body(theme, finding.message.clone())
                    ]
                    .spacing(tokens::GAP_MD)
                    .into(),
                );
                let automatic = studio
                    .host_fixes
                    .iter()
                    .find(|fix| fix.code == finding.code && !fix.done);
                if let Some(fix) = automatic {
                    items.push(
                        shadcn_iced::button::button(format!("Apply fix: {}", fix.title))
                            .variant(shadcn_iced::button::Variant::Secondary)
                            .on_press(Message::ApplyDoctorFix(finding.code.to_string()))
                            .into(),
                    );
                } else if finding.level != Level::Ok {
                    items.push(t::secondary(
                        "How to fix this",
                        Message::ShowFixHelp(finding.code),
                    ));
                }
            }
            if studio.restart_pending || studio.whpx_pending_reboot {
                items.push(
                    shadcn_iced::button::button(if studio.restart_confirm {
                        "Click again to confirm restart"
                    } else {
                        "Restart PC"
                    })
                    .variant(shadcn_iced::button::Variant::Secondary)
                    .on_press(Message::RestartHost)
                    .into(),
                );
            }
            if let Some(signature) = warning_signature(report) {
                let acknowledged = studio.warning_signature.as_deref() == Some(signature.as_str());
                items.push(
                    checkbox(acknowledged)
                        .label("I understand the advisory findings")
                        .on_toggle(Message::AckWarnings)
                        .into(),
                );
            }
            items.push(t::muted(
                theme,
                "Some host facts are best-effort; blockers are always enforced.",
            ));
            t::scroll_box(column(items).spacing(tokens::GAP_SM))
        }
    };
    t::card_headed(
        "Diagnostics",
        "Host checks",
        "Real host probes",
        column![
            if studio.preflight.is_some() {
                t::badge("Checks complete", Tone::Success)
            } else {
                t::badge("Checks not run", Tone::Warning)
            },
            body,
            t::secondary("Re-run checks", Message::RunDoctor)
        ]
        .spacing(tokens::GAP_LG)
        .into(),
    )
}
