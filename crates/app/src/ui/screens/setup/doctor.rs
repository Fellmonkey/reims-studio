//! Doctor step: host checks, findings and their inline fixes.

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::tokens;
use crate::{Message, Studio, warning_signature};
use iced::Theme;
use iced::advanced::Widget as _;
use iced::widget::{checkbox, column, container};
use reims_platform::PreflightReport;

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
                ._boxed()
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
            // Fresh installs reach this step before the engine step has
            // run, so the engine bundle's not-ready finding is expected
            // noise here (see doctor_report_for_setup — the ack handler
            // and the continue gate apply the same filter). The panel
            // renders the counts itself, so no badge row here.
            let shown = crate::doctor_report_for_setup(studio, report);
            let filtered = shown.findings.len() != report.findings.len();
            let report = &shown;
            let mut items: Vec<Ui<'a>> = Vec::new();
            // The raw fix title, unlike Settings, which localizes it
            // (see widgets::doctor_fix_action for the shared builder).
            let actions = |finding: &reims_platform::Finding| -> Option<Ui<'a>> {
                let automatic = studio
                    .doctor
                    .fixes
                    .iter()
                    .find(|fix| fix.code == finding.code && !fix.done);
                crate::ui::widgets::doctor_fix_action(
                    studio,
                    finding,
                    automatic.map(|fix| fix.title.as_str()),
                )
            };
            items.push(crate::ui::doctor::panel(
                theme,
                &studio.locale.translator,
                report,
                &actions,
            ));
            if filtered {
                items.push(t::muted(theme, tr.tr("doctor-engine-after-choice")));
            }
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
                items.push(confirm._boxed());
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
        ._boxed(),
    )
}
