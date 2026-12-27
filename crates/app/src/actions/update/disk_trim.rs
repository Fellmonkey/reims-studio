//! Guest-aware trim (`shrink_preflight` + `shrink`) for the running VM.
//!
//! The preflight decides whether the guest volume is APFS and supports trim;
//! only then is `shrink` submitted. Both jobs run on the user channel of the
//! per-VM guest app service (A3 `AppsJobService`), never blocking the UI, and
//! never stopping or compacting the VM automatically.

use iced::Task;
use reims_guest_bridge::{AppOp, AppsChannel, AppsJobService};
use reims_stream::session_sm::SessionStatus;

use crate::bridge::apps::AppsJobClient;
use crate::disk::{
    TrimDecision, TrimOutcome, TrimUnsupported, parse_shrink_preflight, parse_shrink_result,
    trim_decision,
};
use crate::i18n::{make_args, owned_arg};
use crate::state::Studio;
use crate::ui::format::bytes;
use crate::ui::theme::{Notice, NoticeArg, Tone};
use crate::{Message, stream_session};

/// Routes one trim message.
pub(super) fn on_message(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::TrimGuestDisk => on_trim(studio),
        Message::TrimGuestFinished { vm, result } => {
            on_trim_finished(studio, &vm, result);
            Task::none()
        }
        _ => Task::none(),
    }
}

/// Wakes a paused Stream session before submitting guest jobs (A3
/// `wake_if_paused` logic), logging a wake failure without aborting the trim.
fn wake_if_paused(studio: &mut Studio, vm: &str) {
    let status = stream_session::status_for(studio, vm);
    if let Some(result) =
        wake_paused_if_needed(&status, || stream_session::resume(studio, vm).map(|_| ()))
        && let Err(error) = result
    {
        studio.push_log(format!(
            "disk trim: {vm}: could not wake the paused VM: {error}"
        ));
    }
}

/// Pure wake gate over one Stream status: only an attached paused session
/// wakes.
fn wake_paused_if_needed(
    status: &crate::stream_session::StreamStatus,
    wake: impl FnOnce() -> Result<(), String>,
) -> Option<Result<(), String>> {
    (status.active && matches!(status.status, SessionStatus::Paused)).then(wake)
}

/// Starts a guest trim for the running active VM.
pub(super) fn on_trim(studio: &mut Studio) -> Task<Message> {
    let vm = studio.vm.name.clone();
    if !studio.vm.launched {
        let text = studio.locale.tr("disk-trim-not-running");
        studio.status = Notice::key(Tone::Warning, "disk-trim-not-running");
        studio.push_log(text);
        return Task::none();
    }
    if studio.snapshots.trim_busy {
        studio.status = Notice::key(Tone::Warning, "disk-trim-busy");
        return Task::none();
    }
    let Some(service) = crate::bridge::sessions::apps_jobs(studio, &vm) else {
        let text = studio.locale.tr("disk-trim-no-service");
        studio.status = Notice::key(Tone::Error, "disk-trim-no-service");
        studio.push_log(text);
        return Task::none();
    };
    wake_if_paused(studio, &vm);
    studio.snapshots.trim_busy = true;
    studio.snapshots.trim_last = None;
    let reply_vm = vm.clone();
    Task::perform(
        async move { run_trim(service).await.map_err(|error| error.to_string()) },
        move |result| Message::TrimGuestFinished {
            vm: reply_vm.clone(),
            result,
        },
    )
}

/// Runs `shrink_preflight` then, when supported, `shrink`.
async fn run_trim(service: AppsJobService) -> Result<TrimOutcome, String> {
    let client = AppsJobClient::new(service);
    let preflight_value = client
        .submit_and_wait(
            AppsChannel::User,
            AppOp::ShrinkPreflight,
            serde_json::json!({}),
        )
        .await
        .map_err(|error| error.to_string())?;
    let preflight = parse_shrink_preflight(&preflight_value)?;
    match trim_decision(&preflight) {
        TrimDecision::Unsupported(reason) => Ok(TrimOutcome::Unsupported {
            free_bytes: preflight.free_bytes,
            volume: preflight.volume,
            reason,
        }),
        TrimDecision::Shrink => {
            let shrink_value = client
                .submit_and_wait(AppsChannel::User, AppOp::Shrink, serde_json::json!({}))
                .await
                .map_err(|error| error.to_string())?;
            let result = parse_shrink_result(&shrink_value)?;
            if !result.supported {
                return Ok(TrimOutcome::Unsupported {
                    free_bytes: preflight.free_bytes,
                    volume: preflight.volume,
                    reason: TrimUnsupported::TrimNotSupported,
                });
            }
            Ok(TrimOutcome::Trimmed {
                trimmed_bytes: result.trimmed_bytes,
                free_bytes: preflight.free_bytes,
                volume: preflight.volume,
                method: result.method,
            })
        }
    }
}

/// Applies a finished guest trim: clears the busy gate, stores the last
/// result for the card and reports it through the status line and log.
pub(super) fn on_trim_finished(studio: &mut Studio, vm: &str, result: Result<TrimOutcome, String>) {
    studio.snapshots.trim_busy = false;
    if vm != studio.vm.name {
        if let Err(error) = result {
            studio.push_log(format!("disk trim: {vm}: failed: {error}"));
        }
        return;
    }
    match result {
        Ok(outcome) => {
            studio.snapshots.trim_last = Some((vm.to_owned(), outcome.clone()));
            match outcome {
                TrimOutcome::Trimmed {
                    trimmed_bytes,
                    free_bytes,
                    volume,
                    method,
                } => {
                    studio.status = Notice::key_args(
                        Tone::Success,
                        "disk-trim-done",
                        [
                            ("trimmed", NoticeArg::text(bytes(trimmed_bytes))),
                            ("free", NoticeArg::text(bytes(free_bytes))),
                            ("volume", NoticeArg::text(volume.clone())),
                        ],
                    );
                    let log_args = make_args([
                        ("trimmed", owned_arg(bytes(trimmed_bytes))),
                        ("free", owned_arg(bytes(free_bytes))),
                        ("volume", owned_arg(volume)),
                        ("method", owned_arg(method)),
                    ]);
                    studio.push_log(studio.locale.tr_args("disk-trim-done-log", &log_args));
                }
                TrimOutcome::Unsupported {
                    free_bytes,
                    volume,
                    reason,
                } => {
                    let key = match reason {
                        TrimUnsupported::NotApfs => "disk-trim-not-apfs",
                        TrimUnsupported::TrimNotSupported => "disk-trim-unsupported",
                    };
                    studio.status = Notice::key_args(
                        Tone::Warning,
                        key,
                        [
                            ("free", NoticeArg::text(bytes(free_bytes))),
                            ("volume", NoticeArg::text(volume.clone())),
                        ],
                    );
                    let args = make_args([
                        ("free", owned_arg(bytes(free_bytes))),
                        ("volume", owned_arg(volume)),
                    ]);
                    studio.push_log(studio.locale.tr_args(key, &args));
                }
            }
        }
        Err(error) => {
            studio.status = Notice::key_error("disk-trim-failed", &error);
            studio.push_log(studio.locale.tr_error("disk-trim-failed-log", error));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{on_trim, on_trim_finished, run_trim, wake_paused_if_needed};
    use crate::disk::{TrimOutcome, TrimUnsupported};
    use crate::ui::theme::Tone;
    use crate::{Studio, stream_session::StreamStatus};
    use reims_core::prelude::StreamView;
    use reims_guest_bridge::{AppErrorCode, AppJobEnvelope, AppOp, AppsChannel, AppsJobService};
    use reims_stream::session_sm::{PauseReason, SessionPhase, SessionStatus};
    use serde_json::json;

    fn notice_text(studio: &Studio) -> String {
        studio.status.resolve(&studio.locale.translator)
    }

    fn studio_with_service(root: &std::path::Path) -> (Studio, AppsJobService) {
        let mut studio = crate::test_support::boot_with_root(root);
        let vm = studio.vm.name.clone();
        let service = AppsJobService::new();
        crate::actions::update::apps::attach_test_session(&mut studio, &vm, service.clone());
        (studio, service)
    }

    fn reply(service: &AppsJobService, job_id: &str, result: serde_json::Value) {
        let body = serde_json::to_vec(&json!({
            "v": 1,
            "id": job_id,
            "ok": true,
            "result": result,
        }))
        .expect("json");
        service.submit_result_json(AppsChannel::User, &body);
    }

    async fn poll_job(service: &AppsJobService) -> AppJobEnvelope {
        for _ in 0..200 {
            if let Some(job) = service.poll_ready(AppsChannel::User) {
                return job;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("no job delivered");
    }

    #[tokio::test]
    async fn trim_runs_preflight_then_shrink_and_reports_trimmed_bytes() {
        let service = AppsJobService::new();
        let waiter = tokio::spawn(run_trim(service.clone()));
        let preflight = poll_job(&service).await;
        assert_eq!(preflight.op, AppOp::ShrinkPreflight);
        assert_eq!(preflight.args, json!({}));
        reply(
            &service,
            &preflight.id,
            json!({
                "free_bytes": 1000,
                "volume": "/System/Volumes/Data",
                "trim_supported": true,
                "apfs": true
            }),
        );
        let shrink = poll_job(&service).await;
        assert_eq!(shrink.op, AppOp::Shrink);
        assert_eq!(shrink.args, json!({}));
        reply(
            &service,
            &shrink.id,
            json!({"supported": true, "method": "apfs_trimspace", "trimmed_bytes": 512}),
        );
        let outcome = waiter.await.expect("join").expect("trim outcome");
        assert_eq!(
            outcome,
            TrimOutcome::Trimmed {
                trimmed_bytes: 512,
                free_bytes: 1000,
                volume: String::from("/System/Volumes/Data"),
                method: String::from("apfs_trimspace"),
            }
        );
    }

    #[tokio::test]
    async fn unsupported_preflight_never_submits_shrink() {
        for (apfs, trim_supported, expected) in [
            (false, true, TrimUnsupported::NotApfs),
            (true, false, TrimUnsupported::TrimNotSupported),
        ] {
            let service = AppsJobService::new();
            let waiter = tokio::spawn(run_trim(service.clone()));
            let job = poll_job(&service).await;
            assert_eq!(job.op, AppOp::ShrinkPreflight);
            reply(
                &service,
                &job.id,
                json!({
                    "free_bytes": 77,
                    "volume": "/Volumes/Test",
                    "trim_supported": trim_supported,
                    "apfs": apfs
                }),
            );
            let outcome = waiter.await.expect("join").expect("outcome");
            assert_eq!(
                outcome,
                TrimOutcome::Unsupported {
                    free_bytes: 77,
                    volume: String::from("/Volumes/Test"),
                    reason: expected,
                }
            );
            assert!(
                service.poll_ready(AppsChannel::User).is_none(),
                "an unsupported preflight must not submit shrink"
            );
        }
    }

    #[tokio::test]
    async fn guest_error_maps_to_failure_string() {
        let service = AppsJobService::new();
        let waiter = tokio::spawn(run_trim(service.clone()));
        let job = poll_job(&service).await;
        let failure = serde_json::to_vec(&json!({
            "v": 1,
            "id": job.id,
            "ok": false,
            "error": {"code": AppErrorCode::Busy.as_str(), "message": "busy"},
        }))
        .expect("json");
        service.submit_result_json(AppsChannel::User, &failure);
        let error = waiter.await.expect("join").expect_err("guest error");
        assert!(error.contains("Busy"), "{error}");
    }

    #[test]
    fn on_trim_guards_running_busy_and_missing_service() {
        let directory = tempfile::tempdir().expect("temp dir");
        let (mut studio, service) = studio_with_service(directory.path());

        let _ = on_trim(&mut studio);
        assert_eq!(studio.status.tone, Tone::Warning);
        assert!(notice_text(&studio).contains("Start the VM"));
        assert!(service.poll_ready(AppsChannel::User).is_none());

        studio.vm.launched = true;
        studio.snapshots.trim_busy = true;
        let _ = on_trim(&mut studio);
        assert_eq!(studio.status.tone, Tone::Warning);
        assert!(notice_text(&studio).contains("already running"));
        assert!(service.poll_ready(AppsChannel::User).is_none());

        studio.snapshots.trim_busy = false;
        studio.bridge.vms.clear();
        let _ = on_trim(&mut studio);
        assert_eq!(studio.status.tone, Tone::Error);
        assert!(notice_text(&studio).contains("guest app service"));
    }

    #[test]
    fn paused_stream_session_is_the_only_wake_case() {
        let mut paused = StreamStatus::stopped("vm", StreamView::AppWindows);
        paused.active = true;
        paused.status = SessionStatus::Paused;
        paused.phase = SessionPhase::Paused {
            reason: PauseReason::User,
        };
        let mut called = false;
        let result = wake_paused_if_needed(&paused, || {
            called = true;
            Ok(())
        });
        assert!(called);
        assert_eq!(result, Some(Ok(())));

        let mut connected = StreamStatus::stopped("vm", StreamView::AppWindows);
        connected.active = true;
        connected.status = SessionStatus::Connected;
        connected.phase = SessionPhase::Live;
        let mut connected_called = false;
        assert_eq!(
            wake_paused_if_needed(&connected, || {
                connected_called = true;
                Ok(())
            }),
            None
        );
        assert!(!connected_called);

        let mut inactive = StreamStatus::stopped("vm", StreamView::AppWindows);
        inactive.status = SessionStatus::Paused;
        inactive.phase = SessionPhase::Paused {
            reason: PauseReason::User,
        };
        let mut inactive_called = false;
        assert_eq!(
            wake_paused_if_needed(&inactive, || {
                inactive_called = true;
                Ok(())
            }),
            None
        );
        assert!(!inactive_called);
    }

    #[test]
    fn finished_trim_sets_notice_and_card_state() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        let vm = studio.vm.name.clone();
        studio.snapshots.trim_busy = true;
        on_trim_finished(
            &mut studio,
            &vm,
            Ok(TrimOutcome::Trimmed {
                trimmed_bytes: 4096,
                free_bytes: 8192,
                volume: String::from("/System/Volumes/Data"),
                method: String::from("apfs_trimspace"),
            }),
        );
        assert!(!studio.snapshots.trim_busy);
        assert!(studio.snapshots.trim_last.is_some());
        assert_eq!(studio.status.tone, Tone::Success);
        assert!(notice_text(&studio).contains("Trimmed"));

        on_trim_finished(
            &mut studio,
            &vm,
            Ok(TrimOutcome::Unsupported {
                free_bytes: 1,
                volume: String::from("/Volumes/X"),
                reason: TrimUnsupported::NotApfs,
            }),
        );
        assert_eq!(studio.status.tone, Tone::Warning);
        assert!(notice_text(&studio).contains("not an APFS"));

        on_trim_finished(&mut studio, &vm, Err(String::from("app job timed out")));
        assert_eq!(studio.status.tone, Tone::Error);
        assert!(notice_text(&studio).contains("timed out"));

        studio.snapshots.trim_last = None;
        studio.snapshots.trim_busy = true;
        on_trim_finished(
            &mut studio,
            "other-vm",
            Ok(TrimOutcome::Unsupported {
                free_bytes: 1,
                volume: String::from("/Volumes/X"),
                reason: TrimUnsupported::NotApfs,
            }),
        );
        assert!(!studio.snapshots.trim_busy);
        assert!(studio.snapshots.trim_last.is_none());
    }
}
