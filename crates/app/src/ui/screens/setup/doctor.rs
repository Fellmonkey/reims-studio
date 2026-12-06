//! Doctor step: host checks, findings and their inline fixes.

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::{format, tokens};
use crate::{Message, Studio, warning_signature};
use iced::Theme;
use iced::widget::{checkbox, column, container, row};
use reims_platform::{Level, PreflightReport};

/// Whether the user accepted the advisory findings currently on screen.
///
/// Doctor can re-run and produce a different set, so the checkbox follows the
/// stored signature rather than a boolean that outlives the report.
pub(crate) fn acknowledged(studio: &Studio, report: &PreflightReport) -> bool {
    warning_signature(report).is_some_and(|signature| {
        studio.doctor.warning_signature.as_deref() == Some(signature.as_str())
    })
}

/// Renders the diagnostics card.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let body: Ui<'a> = match &studio.doctor.report {
        None => {
            let checking = studio
                .pending_action
                .as_ref()
                .is_some_and(|job| job.kind == crate::ActionKind::Doctor && job.is_busy());
            if checking {
                column![
                    t::body(theme, "Checking this PC..."),
                    t::muted(theme, "Host probes can take a few seconds."),
                ]
                .spacing(tokens::GAP_SM)
                .into()
            } else {
                t::empty_state(
                    "Checks have not run yet.",
                    "Press Run checks on the previous step.",
                    "Run checks",
                    Message::RunDoctor,
                )
            }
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
            let actions = |finding: &reims_platform::Finding| -> Option<Ui<'a>> {
                let automatic = studio
                    .doctor
                    .fixes
                    .iter()
                    .find(|fix| fix.code == finding.code && !fix.done);
                if let Some(fix) = automatic {
                    Some(
                        shadcn_iced::button::button(format!("Apply fix: {}", fix.title))
                            .variant(shadcn_iced::button::Variant::Secondary)
                            .on_press(Message::ApplyDoctorFix(finding.code.to_string()))
                            .into(),
                    )
                } else if finding.level != Level::Ok {
                    Some(t::secondary(
                        "How to fix this",
                        Message::ShowFixHelp(finding.code),
                    ))
                } else {
                    None
                }
            };
            items.push(crate::ui::doctor::panel(theme, report, &actions));
            if studio.bridge.restart_pending || studio.doctor.whpx_pending_reboot {
                items.push(
                    shadcn_iced::button::button(if studio.bridge.restart_confirm {
                        "Click again to confirm restart"
                    } else {
                        "Restart PC"
                    })
                    .variant(shadcn_iced::button::Variant::Secondary)
                    .on_press(Message::RestartHost)
                    .into(),
                );
            }
            if warning_signature(report).is_some() {
                let checked = acknowledged(studio, report);
                let confirm = container(
                    column![
                        t::body(
                            theme,
                            "Advisory findings need your confirmation to continue."
                        ),
                        checkbox(checked)
                            .label("I understand the advisory findings")
                            .on_toggle(Message::AckWarnings),
                    ]
                    .spacing(tokens::GAP_XS),
                )
                .padding(10)
                .width(iced::Length::Fill)
                .style(move |_| {
                    let palette = shadcn_iced::tokens(theme).palette;
                    iced::widget::container::Style {
                        border: iced::Border {
                            color: if checked {
                                palette.primary
                            } else {
                                palette.destructive
                            },
                            width: 1.0,
                            radius: 8.0.into(),
                        },
                        ..iced::widget::container::Style::default()
                    }
                });
                items.push(confirm.into());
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
            if studio.doctor.report.is_some() {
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
