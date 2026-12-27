//! Settings "Shortcuts and file types" card actions: load the live summary,
//! apply/remove per-app shortcuts and file associations, repair recorded
//! entries, confirm remove-all and refresh the summary afterwards. Host
//! probing and mutation run on blocking workers.

use iced::Task;

use crate::app_integration::{self, BatchReport};
use crate::i18n::{make_args, str_arg};
use crate::state::{ShortcutAction, ShortcutActionOutcome};
use crate::ui::theme::{Notice, NoticeArg, NoticeText, Tone};
use crate::{Kind, Message, Stage, Studio};

/// Routes the shortcuts-card messages.
pub(super) fn on_message(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::RefreshShortcuts => start_refresh(studio),
        Message::ShortcutsLoaded(result) => {
            finish_load(studio, result);
            Task::none()
        }
        Message::ShortcutsSetShortcuts(enabled) => {
            if enabled {
                start_action(studio, ShortcutAction::ApplyAll, |root, vm| {
                    app_integration::apply_all_shortcuts(&root, &vm)
                })
            } else {
                start_action(studio, ShortcutAction::RemoveShortcuts, |root, _vm| {
                    app_integration::remove_all_shortcuts(&root)
                })
            }
        }
        Message::ShortcutsRepair => start_action(studio, ShortcutAction::Repair, |root, vm| {
            app_integration::repair(&root, &vm)
        }),
        Message::ShortcutsSetAssociations(enabled) => {
            if enabled {
                start_action(studio, ShortcutAction::AssociationsOn, |root, _vm| {
                    app_integration::apply_associations(&root)
                })
            } else {
                start_action(studio, ShortcutAction::AssociationsOff, |root, _vm| {
                    app_integration::remove_associations(&root)
                })
            }
        }
        Message::ShortcutsSetAppShortcut { bundle, create } => {
            if create {
                start_action(studio, ShortcutAction::ApplyApp, move |root, vm| {
                    app_integration::apply_app_shortcut(&root, &vm, &bundle)
                })
            } else {
                start_action(studio, ShortcutAction::RemoveApp, move |root, _vm| {
                    app_integration::remove_app_shortcut(&root, &bundle)
                })
            }
        }
        Message::ShortcutsAskRemoveAll => ask_remove_all(studio),
        Message::ShortcutsRemoveAllCancel => {
            studio.shortcuts.confirming_remove_all = false;
            Task::none()
        }
        Message::ShortcutsRemoveAllConfirm => {
            if !studio.shortcuts.confirming_remove_all || studio.shortcuts.busy() {
                return Task::none();
            }
            studio.shortcuts.confirming_remove_all = false;
            start_action(studio, ShortcutAction::RemoveAll, |root, _vm| {
                app_integration::remove_all(&root)
            })
        }
        Message::ShortcutsActionDone { action, result } => {
            finish_action(studio, action, result);
            start_refresh(studio)
        }
        Message::AppsShortcutRetired { result } => {
            match result {
                Ok(true) => {
                    studio.push_log(String::from(
                        "shortcuts: removed the owned shortcut of an uninstalled app",
                    ));
                    if studio.stage == Stage::Settings && !studio.shortcuts.busy() {
                        return start_refresh(studio);
                    }
                }
                Ok(false) => {}
                Err(error) => {
                    studio.push_log(format!("shortcuts: uninstall cleanup failed: {error}"));
                }
            }
            Task::none()
        }
        _ => Task::none(),
    }
}

/// Starts loading the live summary on a blocking worker; one refresh at a
/// time.
fn start_refresh(studio: &mut Studio) -> Task<Message> {
    if studio.shortcuts.busy() {
        return Task::none();
    }
    studio.shortcuts.loading = true;
    studio.shortcuts.confirming_remove_all = false;
    let root = studio.portable_root.clone();
    let vm = studio.vm.name.clone();
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || app_integration::load_summary(&root, &vm))
                .await
                .unwrap_or_else(|error| Err(format!("shortcuts task failed: {error}")))
        },
        Message::ShortcutsLoaded,
    )
}

fn finish_load(studio: &mut Studio, result: Result<app_integration::ShortcutSummary, String>) {
    studio.shortcuts.loading = false;
    match result {
        Ok(summary) => {
            studio.shortcuts.summary = Some(summary);
            studio.shortcuts.error = None;
        }
        Err(error) => {
            studio.shortcuts.summary = None;
            studio.shortcuts.error = Some(error.clone());
            let notice =
                NoticeText::key_args("shortcuts-failed", [("error", NoticeArg::text(error))]);
            let line = notice.resolve(&studio.locale.translator);
            studio.status = Notice::localized(Tone::Error, notice);
            studio.push_log(studio.locale.tr_args(
                "shortcuts-saved-log",
                &make_args([("message", str_arg(&line))]),
            ));
        }
    }
}

/// Runs one shortcut action on a blocking worker; ignored while busy.
fn start_action<F>(studio: &mut Studio, action: ShortcutAction, work: F) -> Task<Message>
where
    F: FnOnce(std::path::PathBuf, String) -> ShortcutActionOutcome + Send + 'static,
{
    if studio.shortcuts.busy() {
        return Task::none();
    }
    studio.shortcuts.running = true;
    studio.shortcuts.pending_action = Some(action);
    studio.shortcuts.confirming_remove_all = false;
    studio.shortcuts.error = None;
    let root = studio.portable_root.clone();
    let vm = studio.vm.name.clone();
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || work(root, vm))
                .await
                .unwrap_or_else(|error| Err(format!("shortcuts task failed: {error}")))
        },
        move |result| Message::ShortcutsActionDone { action, result },
    )
}

fn ask_remove_all(studio: &mut Studio) -> Task<Message> {
    if studio.shortcuts.busy() {
        return Task::none();
    }
    let removable = studio
        .shortcuts
        .summary
        .as_ref()
        .map_or(0, |summary| summary.removable);
    if removable == 0 {
        studio.shortcuts.confirming_remove_all = false;
        studio.status = Notice::key(Tone::Info, "shortcuts-nothing");
        return Task::none();
    }
    studio.shortcuts.confirming_remove_all = true;
    Task::none()
}

fn finish_action(studio: &mut Studio, action: ShortcutAction, result: ShortcutActionOutcome) {
    studio.shortcuts.running = false;
    studio.shortcuts.pending_action = None;
    match result {
        Ok(report) if !report.has_problems() => {
            announce_success(studio, action, &report);
        }
        Ok(report) => {
            let error = report.error_summary();
            announce_failure(studio, error, Tone::Error);
        }
        Err(error) => announce_failure(studio, error, Tone::Error),
    }
}

fn announce_success(studio: &mut Studio, action: ShortcutAction, report: &BatchReport) {
    let notice = match action {
        ShortcutAction::ApplyAll | ShortcutAction::ApplyApp | ShortcutAction::AssociationsOn => {
            NoticeText::key_args(
                "shortcuts-applied",
                [("count", NoticeArg::number(count(report.succeeded)))],
            )
        }
        ShortcutAction::RemoveAll
        | ShortcutAction::RemoveShortcuts
        | ShortcutAction::RemoveApp
        | ShortcutAction::AssociationsOff => NoticeText::key_args(
            "shortcuts-removed",
            [("count", NoticeArg::number(count(report.succeeded)))],
        ),
        ShortcutAction::Repair => NoticeText::key("shortcuts-repair-done"),
    };
    let line = notice.resolve(&studio.locale.translator);
    studio.status = Notice::localized(Tone::Success, notice.clone());
    studio.toasts.push_notice(notice, None, Kind::Success);
    studio.shortcuts.error = None;
    studio.push_log(studio.locale.tr_args(
        "shortcuts-saved-log",
        &make_args([("message", str_arg(&line))]),
    ));
}

fn announce_failure(studio: &mut Studio, error: String, tone: Tone) {
    let notice = NoticeText::key_args(
        "shortcuts-failed",
        [("error", NoticeArg::text(error.clone()))],
    );
    let line = notice.resolve(&studio.locale.translator);
    studio.status = Notice::localized(tone, notice.clone());
    studio.toasts.push_notice(notice, None, Kind::Error);
    studio.shortcuts.error = Some(error);
    studio.push_log(studio.locale.tr_args(
        "shortcuts-saved-log",
        &make_args([("message", str_arg(&line))]),
    ));
}

fn count(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_integration::{
        AppShortcutRow, BatchReport, IntegrationRow, IntegrationState, OverallState,
        ShortcutSummary,
    };

    fn summary(removable: usize) -> ShortcutSummary {
        ShortcutSummary {
            platform_supported: true,
            launcher: None,
            apps: vec![AppShortcutRow {
                bundle: String::from("com.example.App"),
                name: String::from("App"),
                installed: true,
                row: IntegrationRow {
                    state: IntegrationState::Active,
                    message: String::new(),
                    recorded: true,
                },
            }],
            associations: IntegrationRow {
                state: IntegrationState::Off,
                message: String::new(),
                recorded: false,
            },
            overall: if removable > 0 {
                OverallState::Active { count: 1 }
            } else {
                OverallState::None
            },
            repairable: false,
            removable,
        }
    }

    #[test]
    fn refresh_sets_loading_and_is_ignored_while_busy() {
        let (_root, mut studio) = crate::test_support::test_studio();
        let _ = on_message(&mut studio, Message::RefreshShortcuts);
        assert!(studio.shortcuts.loading);
        let _ = on_message(&mut studio, Message::ShortcutsSetShortcuts(true));
        assert!(!studio.shortcuts.running);
    }

    #[test]
    fn loaded_summary_and_error_update_the_card() {
        let (_root, mut studio) = crate::test_support::test_studio();
        studio.shortcuts.loading = true;
        let _ = on_message(&mut studio, Message::ShortcutsLoaded(Ok(summary(1))));
        assert!(!studio.shortcuts.loading);
        assert!(studio.shortcuts.summary.is_some());
        assert!(studio.shortcuts.error.is_none());
        studio.shortcuts.loading = true;
        let _ = on_message(
            &mut studio,
            Message::ShortcutsLoaded(Err(String::from("manifest corrupt"))),
        );
        assert!(studio.shortcuts.summary.is_none());
        assert_eq!(studio.shortcuts.error.as_deref(), Some("manifest corrupt"));
        assert_eq!(studio.status.tone, Tone::Error);
    }

    #[test]
    fn remove_all_requires_confirmation_and_nothing_skips_the_dialog() {
        let (_root, mut studio) = crate::test_support::test_studio();
        let _ = on_message(&mut studio, Message::ShortcutsAskRemoveAll);
        assert!(!studio.shortcuts.confirming_remove_all);
        assert_eq!(studio.status.tone, Tone::Info);
        studio.shortcuts.summary = Some(summary(2));
        let _ = on_message(&mut studio, Message::ShortcutsAskRemoveAll);
        assert!(studio.shortcuts.confirming_remove_all);
        let _ = on_message(&mut studio, Message::ShortcutsRemoveAllCancel);
        assert!(!studio.shortcuts.confirming_remove_all);
        studio.shortcuts.confirming_remove_all = true;
        let _ = on_message(&mut studio, Message::ShortcutsRemoveAllConfirm);
        assert!(!studio.shortcuts.confirming_remove_all);
        assert!(studio.shortcuts.running);
        assert_eq!(
            studio.shortcuts.pending_action,
            Some(ShortcutAction::RemoveAll)
        );
    }

    #[test]
    fn action_results_announce_success_and_failure() {
        let (_root, mut studio) = crate::test_support::test_studio();
        studio.shortcuts.running = true;
        studio.shortcuts.pending_action = Some(ShortcutAction::ApplyAll);
        let report = BatchReport {
            succeeded: 2,
            changed: 2,
            ..BatchReport::default()
        };
        let _ = on_message(
            &mut studio,
            Message::ShortcutsActionDone {
                action: ShortcutAction::ApplyAll,
                result: Ok(report),
            },
        );
        assert!(!studio.shortcuts.running);
        assert!(studio.shortcuts.loading, "a refresh follows the action");
        assert_eq!(studio.status.tone, Tone::Success);
        assert!(
            studio
                .status
                .resolve(&studio.locale.translator)
                .contains('2')
        );

        studio.shortcuts.loading = false;
        let _ = on_message(
            &mut studio,
            Message::ShortcutsActionDone {
                action: ShortcutAction::Repair,
                result: Ok(BatchReport {
                    failed: 1,
                    errors: vec![String::from("stale shortcut")],
                    ..BatchReport::default()
                }),
            },
        );
        assert_eq!(studio.status.tone, Tone::Error);
        assert_eq!(studio.shortcuts.error.as_deref(), Some("stale shortcut"));
        studio.shortcuts.loading = false;
        let _ = on_message(
            &mut studio,
            Message::ShortcutsActionDone {
                action: ShortcutAction::AssociationsOn,
                result: Err(String::from("foreign handler")),
            },
        );
        assert_eq!(studio.status.tone, Tone::Error);
    }

    #[test]
    fn retired_shortcut_logs_failures_and_refreshes_settings() {
        let (_root, mut studio) = crate::test_support::test_studio();
        studio.stage = Stage::Settings;
        let _ = on_message(
            &mut studio,
            Message::AppsShortcutRetired { result: Ok(true) },
        );
        assert!(studio.shortcuts.loading);
        studio.shortcuts.loading = false;
        let _ = on_message(
            &mut studio,
            Message::AppsShortcutRetired {
                result: Err(String::from("stale")),
            },
        );
        assert!(
            studio
                .logs
                .page(0, studio.logs.len())
                .contains("uninstall cleanup failed")
        );
    }
}
