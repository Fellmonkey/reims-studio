//! Host checks, quick fixes and their help.

use iced::Task;

use crate::ui::help::help_for;
use crate::ui::theme::Notice;
use reims_core::prelude::HostOs;

use crate::{
    Message, Modal, Studio, apply_doctor_fix, apply_fix_task, finish_doctor, host_setup, run_doctor,
};

/// Host checks, fixes and their help.
pub(super) fn on_doctor(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::RunDoctor => {
            if studio.doctor.busy {
                return Task::none();
            }
            // Fresh checks are not re-run: the Doctor runs on launch and after
            // each applied fix, so opening the page again must not probe the
            // host a second time while nothing changed.
            if let Some(ran_at) = studio.doctor.ran_at
                && ran_at.elapsed().as_secs() < DOCTOR_FRESH_SECS
                && studio.doctor.report.is_some()
            {
                studio.status = Notice::info(studio.locale.tr("act-doctor-fresh"));
                return Task::none();
            }
            run_doctor(studio)
        }
        Message::DoctorFinished(result) => {
            finish_doctor(studio, result);
            // "Fix all" queue: keep applying quick fixes while any remain.
            if studio.doctor.fix_all_pending {
                return apply_next_quick_fix(studio);
            }
            Task::none()
        }
        Message::AckWarnings(value) => {
            // Sign the report as the setup step shows it (fresh-install
            // engine filter), matching can_continue's gate.
            studio.doctor.warning_signature = value
                .then(|| {
                    studio.doctor.report.as_ref().and_then(|report| {
                        let shown = crate::doctor_report_for_setup(studio, report);
                        crate::warning_signature(&shown)
                    })
                })
                .flatten();
            Task::none()
        }
        Message::ApplyHostFix(index) => {
            let Some(fix) = studio.doctor.fixes.get(index).cloned() else {
                return Task::none();
            };
            studio.doctor.fix_busy = true;
            studio.status = Notice::info(studio.locale.tr_args(
                "act-applying-fix",
                &crate::i18n::make_args([(
                    "title",
                    crate::i18n::owned_arg(crate::ui::doctor::localized_fix_title(
                        &fix,
                        &studio.locale.translator,
                    )),
                )]),
            ));
            apply_fix_task(fix, &studio.locale.translator, &studio.portable_root)
        }
        Message::ApplyAllFixes => {
            if studio.doctor.fix_busy {
                return Task::none();
            }
            let quick_count = studio
                .doctor
                .fixes
                .iter()
                .filter(|fix| !fix.done && !fix.restart)
                .count();
            if quick_count == 0 {
                let has_restart = studio
                    .doctor
                    .fixes
                    .iter()
                    .any(|fix| !fix.done && fix.restart);
                studio.status = Notice::info(studio.locale.tr(if has_restart {
                    "act-fix-queue-restart-left"
                } else {
                    "act-no-quick-fixes"
                }));
                return Task::none();
            }
            studio.doctor.fix_all_pending = true;
            apply_next_quick_fix(studio)
        }
        Message::FixApplied {
            label,
            code,
            result,
            restart,
        } => {
            studio.doctor.fix_busy = false;
            let mut applied = false;
            match result {
                Ok(output) => {
                    applied = true;
                    studio.status = Notice::success(studio.locale.tr_args(
                        "act-fix-applied-status",
                        &crate::i18n::make_args([
                            ("label", crate::i18n::str_arg(&label)),
                            (
                                "output",
                                crate::i18n::owned_arg(if output.is_empty() {
                                    studio.locale.tr("act-done-word")
                                } else {
                                    output.clone()
                                }),
                            ),
                        ]),
                    ));
                    studio.push_log(studio.locale.tr_args(
                        "act-fix-applied-log",
                        &crate::i18n::make_args([("label", crate::i18n::str_arg(&label))]),
                    ));
                    if restart {
                        // A restart-required fix ends the quick-fix queue: the
                        // remaining changes need the reboot first.
                        studio.doctor.fix_all_pending = false;
                        studio.bridge.restart_pending = true;
                        studio.bridge.restart_confirm = false;
                        studio
                            .logs
                            .push(studio.locale.tr("act-restart-required-log"));
                    }
                    if let Some(fix) = studio.doctor.fixes.iter_mut().find(|fix| fix.code == code) {
                        fix.done = true;
                    }
                }
                Err(error) => {
                    // A cancelled/dismissed prompt stops the queue: retrying
                    // every remaining fix automatically would spam UAC.
                    studio.doctor.fix_all_pending = false;
                    studio.status = Notice::error(error);
                }
            }
            // A successful fix changes host facts; re-run Doctor so the
            // blocker actually clears instead of requiring a manual click, and
            // refresh the Settings host-integration plan from the manifest.
            if applied && !restart {
                studio.status = Notice::info(studio.locale.tr("act-fix-rerunning"));
                let doctor = run_doctor(studio);
                return Task::batch([doctor, Task::done(Message::RefreshHostIntegration)]);
            }
            if applied {
                return Task::done(Message::RefreshHostIntegration);
            }
            Task::none()
        }
        Message::ApplyDoctorFix(code) => apply_doctor_fix(studio, &code),
        Message::ShowFixHelp(code) => {
            studio.form.modal = Some(Modal::FixHelp {
                help: help_for(code),
            });
            Task::none()
        }
        Message::CloseFixHelp => {
            studio.form.modal = None;
            Task::none()
        }
        Message::RestartHost => {
            if !studio.bridge.restart_pending && !studio.doctor.whpx_pending_reboot {
                studio.status = Notice::info(studio.locale.tr("act-no-restart-pending"));
            } else if !studio.bridge.restart_confirm {
                studio.bridge.restart_confirm = true;
                studio.status = Notice::warning(studio.locale.tr("act-restart-confirm"));
            } else {
                match host_setup::restart_host(HostOs::current()) {
                    Ok(()) => {
                        studio.status = Notice::info(studio.locale.tr("act-restart-requested"));
                    }
                    Err(error) => studio.status = Notice::error(error),
                }
                studio.bridge.restart_pending = false;
                studio.bridge.restart_confirm = false;
            }
            Task::none()
        }
        _ => Task::none(),
    }
}

/// How long a completed Doctor run is treated as "fresh": opening the page or
/// pressing Run again inside this window does not re-probe the host.
const DOCTOR_FRESH_SECS: u64 = 10;

/// Applies the next pending quick fix (non-restart) in the "Fix all" queue.
/// When the queue is empty it clears the flag and reports success.
fn apply_next_quick_fix(studio: &mut Studio) -> Task<Message> {
    let Some(fix) = studio
        .doctor
        .fixes
        .iter()
        .find(|fix| !fix.done && !fix.restart)
        .cloned()
    else {
        studio.doctor.fix_all_pending = false;
        studio.status = Notice::success(studio.locale.tr("act-all-quick-applied"));
        return Task::none();
    };
    studio.doctor.fix_busy = true;
    studio.status = Notice::info(studio.locale.tr_args(
        "act-applying-fix-elevation",
        &crate::i18n::make_args([(
            "title",
            crate::i18n::owned_arg(crate::ui::doctor::localized_fix_title(
                &fix,
                &studio.locale.translator,
            )),
        )]),
    ));
    apply_fix_task(fix, &studio.locale.translator, &studio.portable_root)
}
