//! Doctor step: host checks, findings and their inline fixes.

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::tokens;
use crate::{Message, Studio};
use iced::Theme;
use iced::advanced::Widget as _;
use iced::widget::{checkbox, column, container, row};
use reims_platform::PreflightReport;

/// Whether the user accepted the advisory findings currently on screen.
///
/// Doctor can re-run and produce a different set, so the checkbox follows the
/// stored signature rather than a boolean that outlives the report.
pub(crate) fn acknowledged(studio: &Studio, report: &PreflightReport) -> bool {
    crate::settings::setup_warning_signature(studio, report).is_some_and(|signature| {
        studio.doctor.warning_signature.as_deref() == Some(signature.as_str())
    })
}

/// Renders the diagnostics card.
pub(super) fn view<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let palette = shadcn_iced::tokens(theme).palette;
    let checking = studio
        .pending_action
        .as_ref()
        .is_some_and(|job| job.kind == crate::ActionKind::Doctor && job.is_busy());
    let restart_pending = studio.bridge.restart_pending || studio.doctor.whpx_pending_reboot;

    let report_body: Ui<'a> = match &studio.doctor.report {
        None => {
            if checking {
                let spinner: Ui<'a> = shadcn_iced::spinner::spinner()
                    .size(16.0)
                    .color(palette.primary)
                    .into();
                t::inset_panel(
                    theme,
                    column![
                        row![spinner, t::body(theme, tr.tr("doctor-checking"))]
                            .spacing(tokens::GAP_SM)
                            .align_y(iced::Alignment::Center),
                        t::muted(theme, tr.tr("doctor-probes-hint")),
                    ]
                    .spacing(tokens::GAP_XS),
                )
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
            if crate::settings::setup_warning_signature(studio, report).is_some() {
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
                .padding(tokens::GAP_MD)
                .width(iced::Length::Fill)
                .style(move |_| {
                    let surface = if checked {
                        palette.muted
                    } else {
                        palette.background
                    };
                    iced::widget::container::Style {
                        background: Some(iced::Background::Color(surface)),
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
            t::scroll_box_dir(rtl, column(items).spacing(tokens::GAP_SM))
        }
    };

    // Footer actions sit outside the scroll area so Re-run checks and the
    // restart confirmation stay reachable while the findings list scrolls.
    let mut actions_vec: Vec<Ui<'a>> =
        vec![t::secondary(tr.tr("doctor-rerun"), Message::RunDoctor)];
    if restart_pending {
        let label = tr.tr(if studio.bridge.restart_confirm {
            "doctor-restart-confirm"
        } else {
            "doctor-restart"
        });
        actions_vec.push(t::destructive_enabled(label, Some(Message::RestartHost)));
    }
    let footer: Ui<'a> = column![
        row(actions_vec)
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap(),
        t::muted(theme, tr.tr("doctor-best-effort")),
    ]
    .spacing(tokens::GAP_XS)
    .width(iced::Length::Fill)
    ._boxed();

    t::card_headed(
        rtl,
        tr.tr("doctor-eyebrow"),
        tr.tr("doctor-title"),
        tr.tr("doctor-meta"),
        column![report_body, footer]
            .spacing(tokens::GAP_MD)
            .width(iced::Length::Fill)
            ._boxed(),
    )
}
