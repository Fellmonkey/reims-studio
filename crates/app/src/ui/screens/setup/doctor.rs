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
    let tr = &studio.locale;
    let body: Ui<'a> = match &studio.doctor.report {
        None => {
            let checking = studio
                .pending_action
                .as_ref()
                .is_some_and(|job| job.kind == crate::ActionKind::Doctor && job.is_busy());
            if checking {
                column![
                    t::body(theme, tr.tr("doctor-checking")),
                    t::muted(theme, tr.tr("doctor-probes-hint")),
                ]
                .spacing(tokens::GAP_SM)
                .into()
            } else {
                t::empty_state(
                    tr.tr("doctor-not-run-title"),
                    tr.tr("doctor-not-run-hint"),
                    tr.tr("action-run-checks"),
                    Message::RunDoctor,
                )
            }
        }
        Some(report) => {
            let blockers = format::count_findings(report, Level::Blocker);
            let warnings = format::count_findings(report, Level::Warning) - blockers;
            let passed = report.findings.len() - blockers - warnings;
            let count = |key: &str, value: usize| {
                tr.tr_args(
                    key,
                    &crate::i18n::make_args([(
                        "count",
                        crate::i18n::num_arg(u64::try_from(value).unwrap_or(u64::MAX)),
                    )]),
                )
            };
            let mut items: Vec<Ui<'a>> = vec![
                row![
                    t::badge(count("doctor-blockers", blockers), Tone::Error),
                    t::badge(count("doctor-warnings", warnings), Tone::Warning),
                    t::badge(count("doctor-passed", passed), Tone::Success),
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
                        shadcn_iced::button::button(tr.tr_args(
                            "doctor-apply-fix",
                            &crate::i18n::make_args([(
                                "title",
                                crate::i18n::owned_arg(fix.title.clone()),
                            )]),
                        ))
                        .variant(shadcn_iced::button::Variant::Secondary)
                        .on_press(Message::ApplyDoctorFix(finding.code.to_string()))
                        .into(),
                    )
                } else if finding.level != Level::Ok {
                    Some(t::secondary(
                        tr.tr("doctor-how-to-fix"),
                        Message::ShowFixHelp(finding.code),
                    ))
                } else {
                    None
                }
            };
            items.push(crate::ui::doctor::panel(
                theme,
                &studio.locale.translator,
                report,
                &actions,
            ));
            if studio.bridge.restart_pending || studio.doctor.whpx_pending_reboot {
                items.push(
                    shadcn_iced::button::button(tr.tr(if studio.bridge.restart_confirm {
                        "doctor-restart-confirm"
                    } else {
                        "doctor-restart"
                    }))
                    .variant(shadcn_iced::button::Variant::Secondary)
                    .on_press(Message::RestartHost)
                    .into(),
                );
            }
            if warning_signature(report).is_some() {
                let checked = acknowledged(studio, report);
                let confirm = container(
                    column![
                        t::body(theme, tr.tr("doctor-ack-body")),
                        checkbox(checked)
                            .label(tr.tr("doctor-ack-label"))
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
            items.push(t::muted(theme, tr.tr("doctor-best-effort")));
            t::scroll_box_dir(studio.locale.rtl(), column(items).spacing(tokens::GAP_SM))
        }
    };
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("doctor-eyebrow"),
        tr.tr("doctor-title"),
        tr.tr("doctor-meta"),
        column![
            if studio.doctor.report.is_some() {
                t::badge(tr.tr("doctor-badge-complete"), Tone::Success)
            } else {
                t::badge(tr.tr("doctor-badge-not-run"), Tone::Warning)
            },
            body,
            t::secondary(tr.tr("doctor-rerun"), Message::RunDoctor)
        ]
        .spacing(tokens::GAP_LG)
        .into(),
    )
}
