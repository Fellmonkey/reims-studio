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
                studio.status = Notice::info("Host checks are fresh; no need to re-run.");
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
            studio.doctor.warning_signature = value
                .then(|| {
                    studio
                        .doctor
                        .report
                        .as_ref()
                        .and_then(crate::warning_signature)
                })
                .flatten();
            Task::none()
        }
        Message::ApplyHostFix(index) => {
            let Some(fix) = studio.doctor.fixes.get(index).cloned() else {
                return Task::none();
            };
            studio.doctor.fix_busy = true;
            studio.status = Notice::info(format!("Applying {}...", fix.title));
            apply_fix_task(fix)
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
                studio.status = Notice::info(if has_restart {
                    "All quick fixes are applied; restart-required changes stay manual."
                } else {
                    "No quick fixes are pending."
                });
                return Task::none();
            }
            studio.doctor.fix_all_pending = true;
            apply_next_quick_fix(studio)
        }
        Message::FixApplied {
            label,
            result,
            restart,
        } => {
            studio.doctor.fix_busy = false;
            let mut applied = false;
            match result {
                Ok(output) => {
                    applied = true;
                    studio.status = Notice::success(format!(
                        "{label} applied. {}",
                        if output.is_empty() { "Done." } else { &output }
                    ));
                    studio.push_log(format!("host fix applied: {label}"));
                    if restart {
                        // A restart-required fix ends the quick-fix queue: the
                        // remaining changes need the reboot first.
                        studio.doctor.fix_all_pending = false;
                        studio.bridge.restart_pending = true;
                        studio.bridge.restart_confirm = false;
                        studio
                            .logs
                            .push("a restart is required for the new setting");
                    }
                    if let Some(fix) = studio
                        .doctor
                        .fixes
                        .iter_mut()
                        .find(|fix| fix.title == label)
                    {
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
            // blocker actually clears instead of requiring a manual click.
            if applied && !restart {
                studio.status = Notice::info("Fix applied. Re-running host checks...");
                return run_doctor(studio);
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
                studio.status = Notice::info("No restart is pending.");
            } else if !studio.bridge.restart_confirm {
                studio.bridge.restart_confirm = true;
                studio.status = Notice::warning("Click Restart PC again to confirm the restart.");
            } else {
                match host_setup::restart_host(HostOs::current()) {
                    Ok(()) => {
                        studio.status = Notice::info("Restart requested. The PC will reboot.");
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
        studio.status = Notice::success("All quick fixes applied.");
        return Task::none();
    };
    studio.doctor.fix_busy = true;
    studio.status = Notice::info(format!(
        "Applying {} — your OS will ask for administrator rights.",
        fix.title
    ));
    apply_fix_task(fix)
}
