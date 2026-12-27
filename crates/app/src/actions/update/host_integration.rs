//! Settings host-integration cleanup: refresh the cleanup plan of recorded
//! host-side changes outside the portable folder, open the inline
//! confirmation, run the cleanup on a blocking worker and report the result.

use iced::Task;

use reims_platform::host_mutations::{CleanupPlan, CleanupReport, HostMutations};

use crate::i18n::{make_args, num_arg};
use crate::ui::theme::{Notice, NoticeArg, Tone};
use crate::{Message, Studio};

/// Routes the host-integration messages.
pub(super) fn on_host_integration(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::RefreshHostIntegration => refresh_host_integration(studio),
        Message::HostIntegrationLoaded(result) => {
            studio.host_integration.loading = false;
            studio.host_integration.confirming = false;
            studio.host_integration.confirmed_ids.clear();
            match result {
                Ok(plan) => {
                    studio.host_integration.plan = Some(plan);
                    studio.host_integration.error = None;
                }
                Err(error) => {
                    studio.host_integration.plan = None;
                    studio.host_integration.error = Some(error.clone());
                    studio.status = Notice::key_error("act-host-integration-load-failed", &error);
                    studio.push_log(
                        studio
                            .locale
                            .tr_error("act-host-integration-load-failed-log", error),
                    );
                }
            }
            Task::none()
        }
        Message::AskHostIntegrationCleanup => {
            if studio.host_integration.loading || studio.host_integration.running {
                return Task::none();
            }
            let removable_ids = studio
                .host_integration
                .plan
                .as_ref()
                .map(removal_ids)
                .unwrap_or_default();
            if removable_ids.is_empty() {
                studio.host_integration.confirming = false;
                studio.host_integration.confirmed_ids.clear();
                studio.status = Notice::key(Tone::Info, "act-host-integration-nothing");
            } else {
                studio.host_integration.confirmed_ids = removable_ids;
                studio.host_integration.confirming = true;
            }
            Task::none()
        }
        Message::CancelHostIntegrationCleanup => {
            studio.host_integration.confirming = false;
            studio.host_integration.confirmed_ids.clear();
            Task::none()
        }
        Message::ConfirmHostIntegrationCleanup => {
            if !studio.host_integration.confirming
                || studio.host_integration.loading
                || studio.host_integration.running
            {
                return Task::none();
            }
            confirm_cleanup(studio)
        }
        Message::HostIntegrationCleaned { cleanup, plan } => {
            finish_cleanup(studio, cleanup, plan);
            Task::none()
        }
        _ => Task::none(),
    }
}

/// Starts a background cleanup-plan refresh; one refresh at a time.
fn refresh_host_integration(studio: &mut Studio) -> Task<Message> {
    if studio.host_integration.loading || studio.host_integration.running {
        return Task::none();
    }
    studio.host_integration.loading = true;
    studio.host_integration.confirming = false;
    studio.host_integration.confirmed_ids.clear();
    studio.host_integration.error = None;
    let root = studio.portable_root.clone();
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                HostMutations::new(root)
                    .cleanup_plan()
                    .map_err(|error| error.to_string())
            })
            .await
            .unwrap_or_else(|error| Err(format!("host integration task failed: {error}")))
        },
        Message::HostIntegrationLoaded,
    )
}

/// Mutation ids the plan would remove, in execution order.
fn removal_ids(plan: &CleanupPlan) -> Vec<String> {
    plan.items
        .iter()
        .filter(|item| item.will_remove)
        .map(|item| item.id.clone())
        .collect()
}

/// Whether the live plan still matches the ids the user confirmed.
fn plan_matches_confirmation(plan: &CleanupPlan, expected: &[String]) -> bool {
    removal_ids(plan) == expected
}

/// Starts the confirmed cleanup on a blocking worker and refreshes the plan
/// right after, so the result message carries both. The live plan must still
/// match the ids the user confirmed; otherwise cleanup refuses and refreshes.
fn confirm_cleanup(studio: &mut Studio) -> Task<Message> {
    studio.host_integration.running = true;
    studio.host_integration.confirming = false;
    studio.host_integration.report = None;
    let expected = std::mem::take(&mut studio.host_integration.confirmed_ids);
    let root = studio.portable_root.clone();
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let host = HostMutations::new(root);
                let current = match host.cleanup_plan() {
                    Ok(plan) => plan,
                    Err(error) => {
                        let message = error.to_string();
                        return (Err(message.clone()), Err(message));
                    }
                };
                if !plan_matches_confirmation(&current, &expected) {
                    return (
                        Err(String::from(
                            "host integration changed; review the updated cleanup plan",
                        )),
                        Ok(current),
                    );
                }
                let cleanup = host.cleanup().map_err(|error| error.to_string());
                let plan = host.cleanup_plan().map_err(|error| error.to_string());
                (cleanup, plan)
            })
            .await
            .unwrap_or_else(|error| {
                let message = format!("host integration task failed: {error}");
                (Err(message.clone()), Err(message))
            })
        },
        |(cleanup, plan)| Message::HostIntegrationCleaned { cleanup, plan },
    )
}

/// Converts a count for Fluent's number arguments.
fn count(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

/// Lands the cleanup outcome, the refreshed plan and the status notice.
fn finish_cleanup(
    studio: &mut Studio,
    cleanup: Result<CleanupReport, String>,
    plan: Result<CleanupPlan, String>,
) {
    studio.host_integration.running = false;
    studio.host_integration.confirmed_ids.clear();
    match cleanup {
        Ok(report) => {
            let removed = count(report.removed);
            let skipped = count(report.skipped);
            let already_absent = count(report.already_absent);
            if report.failed > 0 {
                let failed = count(report.failed);
                studio.status = Notice::key_args(
                    Tone::Warning,
                    "act-host-integration-cleaned-with-failures",
                    [
                        ("removed", NoticeArg::number(removed)),
                        ("skipped", NoticeArg::number(skipped)),
                        ("failed", NoticeArg::number(failed)),
                    ],
                );
                studio.push_log(studio.locale.tr_args(
                    "act-host-integration-cleaned-with-failures-log",
                    &make_args([
                        ("removed", num_arg(removed)),
                        ("skipped", num_arg(skipped)),
                        ("failed", num_arg(failed)),
                    ]),
                ));
            } else {
                studio.status = Notice::key_args(
                    Tone::Success,
                    "act-host-integration-cleaned",
                    [
                        ("removed", NoticeArg::number(removed)),
                        ("skipped", NoticeArg::number(skipped)),
                        ("already_absent", NoticeArg::number(already_absent)),
                    ],
                );
                studio.push_log(studio.locale.tr_args(
                    "act-host-integration-cleaned-log",
                    &make_args([
                        ("removed", num_arg(removed)),
                        ("skipped", num_arg(skipped)),
                        ("already_absent", num_arg(already_absent)),
                    ]),
                ));
            }
            studio.host_integration.report = Some(report);
            studio.host_integration.error = None;
        }
        Err(error) => {
            studio.host_integration.error = Some(error.clone());
            studio.status = Notice::key_error("act-host-integration-clean-failed", &error);
            studio.push_log(
                studio
                    .locale
                    .tr_error("act-host-integration-clean-failed-log", error),
            );
        }
    }
    match plan {
        Ok(plan) => {
            studio.host_integration.plan = Some(plan);
        }
        Err(error) => {
            if studio.host_integration.error.is_none() {
                studio.host_integration.error = Some(error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{on_host_integration, plan_matches_confirmation, removal_ids};
    use crate::Message;
    use crate::test_support::test_studio;
    use crate::ui::theme::Tone;
    use reims_platform::host_mutations::{CleanupItem, CleanupPlan, CleanupReport, MutationStatus};

    fn plan(removable: usize, items: Vec<CleanupItem>) -> CleanupPlan {
        CleanupPlan {
            manifest_path: std::path::PathBuf::from("host-mutations.json"),
            items,
            removable,
            skipped: 0,
        }
    }

    fn item() -> CleanupItem {
        CleanupItem {
            id: String::from("autostart"),
            kind: String::from("autostart"),
            target: String::from("startup-entry"),
            description: String::from("Launch at login"),
            status: MutationStatus::Applied,
            supported: true,
            will_remove: true,
            steps: vec![String::from("remove entry")],
            note: None,
        }
    }

    fn report(removed: usize, failed: usize) -> CleanupReport {
        CleanupReport {
            manifest_path: std::path::PathBuf::from("host-mutations.json"),
            results: Vec::new(),
            removed,
            already_absent: 0,
            skipped: 0,
            failed,
            remaining: failed,
        }
    }

    #[test]
    fn refresh_sets_loading_and_clears_the_previous_error() {
        let (_root, mut studio) = test_studio();
        studio.host_integration.error = Some(String::from("old failure"));
        let _task = on_host_integration(&mut studio, Message::RefreshHostIntegration);
        assert!(studio.host_integration.loading);
        assert!(studio.host_integration.error.is_none());
    }

    #[test]
    fn refresh_is_ignored_while_a_cleanup_is_running() {
        let (_root, mut studio) = test_studio();
        studio.host_integration.running = true;
        let _task = on_host_integration(&mut studio, Message::RefreshHostIntegration);
        assert!(!studio.host_integration.loading);
    }

    #[test]
    fn loaded_error_clears_the_plan_and_sets_an_error_notice() {
        let (_root, mut studio) = test_studio();
        studio.host_integration.loading = true;
        studio.host_integration.plan = Some(plan(1, vec![item()]));
        let _task = on_host_integration(
            &mut studio,
            Message::HostIntegrationLoaded(Err(String::from("manifest unreadable"))),
        );
        assert!(!studio.host_integration.loading);
        assert!(studio.host_integration.plan.is_none());
        assert_eq!(
            studio.host_integration.error.as_deref(),
            Some("manifest unreadable")
        );
        assert_eq!(studio.status.tone, Tone::Error);
    }

    #[test]
    fn refresh_cancels_a_pending_confirmation_and_confirm_waits_for_it() {
        let (_root, mut studio) = test_studio();
        studio.host_integration.plan = Some(plan(1, vec![item()]));
        let _task = on_host_integration(&mut studio, Message::AskHostIntegrationCleanup);
        assert!(studio.host_integration.confirming);
        let _task = on_host_integration(&mut studio, Message::RefreshHostIntegration);
        assert!(studio.host_integration.loading);
        assert!(!studio.host_integration.confirming);
        studio.host_integration.confirming = true;
        studio.host_integration.plan = Some(plan(1, vec![item()]));
        let _task = on_host_integration(&mut studio, Message::ConfirmHostIntegrationCleanup);
        assert!(
            !studio.host_integration.running,
            "confirm is ignored while loading"
        );
        assert!(
            studio.host_integration.confirming,
            "the stale confirmation closes only when the refresh lands"
        );
    }

    #[test]
    fn ask_without_a_removable_plan_sets_an_info_notice_and_no_confirmation() {
        let (_root, mut studio) = test_studio();
        let _task = on_host_integration(&mut studio, Message::AskHostIntegrationCleanup);
        assert!(!studio.host_integration.confirming);
        assert_eq!(studio.status.tone, Tone::Info);
        assert_eq!(
            studio.status.resolve(&studio.locale.translator),
            studio.locale.tr("act-host-integration-nothing")
        );
    }

    #[test]
    fn ask_with_a_removable_plan_opens_confirmation_and_cancel_closes_it() {
        let (_root, mut studio) = test_studio();
        studio.host_integration.plan = Some(plan(1, vec![item()]));
        let _task = on_host_integration(&mut studio, Message::AskHostIntegrationCleanup);
        assert!(studio.host_integration.confirming);
        assert_eq!(studio.host_integration.confirmed_ids, vec!["autostart"]);
        let _task = on_host_integration(&mut studio, Message::CancelHostIntegrationCleanup);
        assert!(!studio.host_integration.confirming);
        assert!(studio.host_integration.confirmed_ids.is_empty());
    }

    #[test]
    fn confirmed_ids_follow_only_removable_plan_items() {
        let mut skipped = item();
        skipped.id = String::from("stale");
        skipped.will_remove = false;
        let mut removable = item();
        removable.id = String::from("usb");
        let current = plan(1, vec![skipped, removable]);
        assert_eq!(removal_ids(&current), vec!["usb"]);
        assert!(plan_matches_confirmation(&current, &[String::from("usb")]));
        assert!(!plan_matches_confirmation(
            &current,
            &[String::from("autostart")]
        ));
    }

    #[test]
    fn confirm_without_confirmation_does_not_start_a_cleanup() {
        let (_root, mut studio) = test_studio();
        studio.host_integration.plan = Some(plan(1, vec![item()]));
        let _task = on_host_integration(&mut studio, Message::ConfirmHostIntegrationCleanup);
        assert!(!studio.host_integration.running);
        assert!(!studio.host_integration.confirming);
    }

    #[test]
    fn cleaned_success_stores_the_report_and_refreshes_the_plan() {
        let (_root, mut studio) = test_studio();
        studio.host_integration.running = true;
        studio.host_integration.confirming = true;
        let _task = on_host_integration(
            &mut studio,
            Message::HostIntegrationCleaned {
                cleanup: Ok(report(2, 0)),
                plan: Ok(plan(0, Vec::new())),
            },
        );
        assert!(!studio.host_integration.running);
        assert!(studio.host_integration.report.is_some());
        assert!(studio.host_integration.plan.is_some());
        assert!(studio.host_integration.error.is_none());
        assert_eq!(studio.status.tone, Tone::Success);
        let text = studio.status.resolve(&studio.locale.translator);
        assert!(text.contains('2'), "{text}");
    }

    #[test]
    fn cleaned_failures_report_a_warning_and_a_failed_cleanup_sets_error() {
        let (_root, mut studio) = test_studio();
        studio.host_integration.running = true;
        let _task = on_host_integration(
            &mut studio,
            Message::HostIntegrationCleaned {
                cleanup: Ok(report(0, 1)),
                plan: Ok(plan(0, Vec::new())),
            },
        );
        assert!(!studio.host_integration.running);
        assert_eq!(studio.status.tone, Tone::Warning);
        assert!(studio.host_integration.report.is_some());

        let _task = on_host_integration(
            &mut studio,
            Message::HostIntegrationCleaned {
                cleanup: Err(String::from("access denied")),
                plan: Err(String::from("manifest unreadable")),
            },
        );
        assert_eq!(studio.status.tone, Tone::Error);
        assert_eq!(
            studio.host_integration.error.as_deref(),
            Some("access denied")
        );
    }
}
