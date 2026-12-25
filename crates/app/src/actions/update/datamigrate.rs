//! Settings "Move data folder" flow: pick/edit the destination,
//! confirm the optional old-folder deletion, run the copy on a
//! worker with progress/cancel atomics, and report the outcome.
//!
//! The copy itself is [`crate::datamigrate::migrate_data_sync`]; a
//! running VM refuses locally (the core's own gates refuse again on
//! the worker). On success the launch-at-login entry is rewritten
//! onto the copied executable in the new folder when the autostart
//! preference is on, reusing the boot self-heal task — the detached
//! helper that would delete the old executable after exit is phase 3
//! and deliberately absent here.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use iced::Task;

use crate::Studio;
use crate::datamigrate::{MigrateOptions, MigrationError};
use crate::state::Message;
use crate::ui::theme::Notice;

/// Routes the data-folder messages.
pub(super) fn on_datamigrate(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::OpenDataFolder => {
            studio.form.modal = Some(crate::Modal::DataFolder);
            Task::none()
        }
        Message::CloseDataFolder => {
            // Keep the dialog open while the copy runs: closing it would
            // let the wizard continue writing into the old folder mid-move.
            if !studio.data_migrate.running
                && matches!(studio.form.modal, Some(crate::Modal::DataFolder))
            {
                studio.form.modal = None;
            }
            Task::none()
        }
        Message::PickDataDest => pick_data_dest(studio),
        Message::DataDestEdited(text) => {
            studio.data_migrate.dest_text = text;
            Task::none()
        }
        Message::ToggleDeleteOldData(on) => {
            if on {
                studio.data_migrate.delete_old_confirm = true;
            } else {
                studio.data_migrate.delete_old = false;
                studio.data_migrate.delete_old_confirm = false;
            }
            Task::none()
        }
        Message::AskDeleteOldData => {
            if !studio.data_migrate.running {
                studio.data_migrate.delete_old_confirm = true;
            }
            Task::none()
        }
        Message::ConfirmDeleteOldData => {
            studio.data_migrate.delete_old = true;
            studio.data_migrate.delete_old_confirm = false;
            Task::none()
        }
        Message::CancelDeleteOldData => {
            studio.data_migrate.delete_old_confirm = false;
            Task::none()
        }
        Message::StartDataMigration => start_data_migration(studio),
        Message::CancelDataMigration => {
            if studio.data_migrate.running {
                studio.data_migrate.cancel.store(true, Ordering::Relaxed);
                studio.status = Notice::warning(studio.locale.tr("act-data-migrate-cancelling"));
            }
            Task::none()
        }
        Message::DataMigrationFinished {
            dst,
            cancelled,
            result,
        } => finish_data_migration(studio, &dst, cancelled, result),
        _ => Task::none(),
    }
}

/// Opens the native folder picker for the destination; cancelling
/// leaves the typed text untouched. The text field stays the
/// fallback everywhere (and the only path where `rfd` has no backend).
fn pick_data_dest(studio: &mut Studio) -> Task<Message> {
    if studio.data_migrate.running {
        return Task::none();
    }
    let picked = rfd::FileDialog::new()
        .set_title(studio.locale.tr("set-data-dest-label"))
        .pick_folder();
    match picked {
        Some(path) => {
            studio.data_migrate.dest_text = path.display().to_string();
        }
        None => {
            // On Linux without an xdg-desktop-portal/zenity/kdialog
            // backend, `rfd` returns None without ever showing a
            // dialog, indistinguishable from Cancel — say so and
            // point at the typeable field, like the installer picker.
            #[cfg(target_os = "linux")]
            {
                let text = studio.locale.tr("set-data-dest-placeholder");
                studio.status = Notice::warning(text.clone());
                studio.push_log(text);
            }
        }
    }
    Task::none()
}

/// Starts the copy on a worker. An empty destination and a running
/// VM refuse locally with a notice; everything else is the core's
/// gates, reported through the finished message.
fn start_data_migration(studio: &mut Studio) -> Task<Message> {
    let state = &studio.data_migrate;
    if state.running {
        return Task::none();
    }
    let dst_text = state.dest_text.trim().to_owned();
    if dst_text.is_empty() {
        studio.status = Notice::error(studio.locale.tr("act-data-migrate-no-dest"));
        return Task::none();
    }
    if studio.vm.launched {
        let text = studio.locale.tr("act-data-migrate-vm-running");
        studio.status = Notice::warning(text.clone());
        studio.push_log(text);
        return Task::none();
    }
    let src = studio.portable_root.clone();
    let dst = PathBuf::from(&dst_text);
    let opts = MigrateOptions {
        skip_cache: false,
        delete_old: studio.data_migrate.delete_old,
    };
    let copied = studio.data_migrate.copied.clone();
    let total = studio.data_migrate.total.clone();
    let cancel = studio.data_migrate.cancel.clone();
    copied.store(0, Ordering::Relaxed);
    total.store(0, Ordering::Relaxed);
    cancel.store(false, Ordering::Relaxed);
    studio.data_migrate.running = true;
    studio.data_migrate.report = None;
    studio.data_migrate.done_dst = None;
    studio.data_migrate.error = None;
    studio.data_migrate.delete_old_confirm = false;
    studio.push_log(studio.locale.tr_args(
        "act-data-migrate-started-log",
        &crate::i18n::make_args([
            ("src", crate::i18n::owned_arg(src.display().to_string())),
            ("dst", crate::i18n::owned_arg(dst.display().to_string())),
        ]),
    ));
    let worker_dst = dst.clone();
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let progress = |done: u64, bytes: u64| {
                    copied.store(done, Ordering::Relaxed);
                    total.store(bytes, Ordering::Relaxed);
                };
                crate::datamigrate::migrate_data_sync(&src, &worker_dst, &opts, &progress, &cancel)
            })
            .await
        },
        move |joined| match joined {
            Ok(Ok(report)) => Message::DataMigrationFinished {
                dst: dst.clone(),
                cancelled: false,
                result: Ok(report),
            },
            Ok(Err(error)) => Message::DataMigrationFinished {
                dst: dst.clone(),
                cancelled: matches!(error, MigrationError::Cancelled),
                result: Err(error.to_string()),
            },
            Err(error) => Message::DataMigrationFinished {
                dst: dst.clone(),
                cancelled: false,
                result: Err(format!("data migration task failed: {error}")),
            },
        },
    )
}

/// Lands a finished copy in the card state. Success keeps the report
/// for the done panel and rewrites the launch-at-login entry onto
/// the new folder's executable when autostart is on (the entry
/// points at the copy the migration just made, not at a path that
/// may not exist yet if the copy failed — hence only on `Ok`).
fn finish_data_migration(
    studio: &mut Studio,
    dst: &std::path::Path,
    cancelled: bool,
    result: Result<crate::datamigrate::MigrationReport, String>,
) -> Task<Message> {
    let dst = dst.to_path_buf();
    studio.data_migrate.running = false;
    studio.data_migrate.cancel.store(false, Ordering::Relaxed);
    match result {
        Ok(report) => {
            studio.push_log(studio.locale.tr_args(
                "act-data-migrate-done-log",
                &crate::i18n::make_args([
                    ("files", crate::i18n::num_arg(report.copied_files)),
                    ("bytes", crate::i18n::num_arg(report.copied_bytes)),
                    ("dst", crate::i18n::owned_arg(dst.display().to_string())),
                ]),
            ));
            studio.status = Notice::success(studio.locale.tr_args(
                "set-data-done",
                &crate::i18n::make_args([(
                    "path",
                    crate::i18n::owned_arg(dst.display().to_string()),
                )]),
            ));
            studio.data_migrate.report = Some(report);
            studio.data_migrate.done_dst = Some(dst.clone());
            studio.data_migrate.error = None;
            // A portable install carries the launcher beside the data, so the
            // autostart entry has to follow it into `dst`. An AppImage (or a
            // managed package) lives outside the data folder: its launch path
            // did not move, so there is nothing to rewrite.
            if studio.tray.autostart_app
                && crate::fsutil::appimage_path().is_none()
                && let Ok(exe) = std::env::current_exe()
                && let Some(name) = exe.file_name()
            {
                let new_exe = dst.join(name);
                if new_exe.is_file() {
                    return crate::tray::autostart_apply_task(true, new_exe, dst.clone());
                }
            }
            Task::none()
        }
        Err(error) => {
            studio.data_migrate.error = Some(error.clone());
            if cancelled {
                studio.status = Notice::warning(studio.locale.tr("act-data-migrate-cancelled"));
                studio.push_log(studio.locale.tr("act-data-migrate-cancelled-log"));
            } else {
                studio.status = Notice::error(
                    studio
                        .locale
                        .tr_error("act-data-migrate-failed", error.clone()),
                );
                studio.push_log(studio.locale.tr_error("act-data-migrate-failed-log", error));
            }
            Task::none()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::on_datamigrate;
    use crate::Message;

    #[test]
    fn start_refuses_a_running_vm_with_a_notice() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        studio.vm.launched = true;
        studio.data_migrate.dest_text = String::from("C:/elsewhere");
        let _task = on_datamigrate(&mut studio, Message::StartDataMigration);
        assert!(
            !studio.data_migrate.running,
            "no copy starts under a running VM"
        );
        assert!(
            studio.status.text.contains("Stop the running VM"),
            "{}",
            studio.status.text
        );
    }

    #[test]
    fn start_refuses_an_empty_destination() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        let _task = on_datamigrate(&mut studio, Message::StartDataMigration);
        assert!(!studio.data_migrate.running);
        assert!(
            studio.status.text.contains("destination"),
            "{}",
            studio.status.text
        );
    }

    #[test]
    fn delete_old_needs_its_confirmation_and_defaults_off() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        assert!(!studio.data_migrate.delete_old, "off by default");
        // Turning the switch on only opens the confirmation.
        let _task = on_datamigrate(&mut studio, Message::ToggleDeleteOldData(true));
        assert!(studio.data_migrate.delete_old_confirm);
        assert!(!studio.data_migrate.delete_old, "not armed before confirm");
        // Cancelling keeps it off.
        let _task = on_datamigrate(&mut studio, Message::CancelDeleteOldData);
        assert!(!studio.data_migrate.delete_old_confirm);
        assert!(!studio.data_migrate.delete_old);
        // Ask + confirm arms it; switching off disarms.
        let _task = on_datamigrate(&mut studio, Message::AskDeleteOldData);
        assert!(studio.data_migrate.delete_old_confirm);
        let _task = on_datamigrate(&mut studio, Message::ConfirmDeleteOldData);
        assert!(studio.data_migrate.delete_old);
        assert!(!studio.data_migrate.delete_old_confirm);
        let _task = on_datamigrate(&mut studio, Message::ToggleDeleteOldData(false));
        assert!(!studio.data_migrate.delete_old);
    }

    #[test]
    fn dest_edits_land_in_the_draft() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        let _task = on_datamigrate(
            &mut studio,
            Message::DataDestEdited(String::from("D:/Reims")),
        );
        assert_eq!(studio.data_migrate.dest_text, "D:/Reims");
    }

    #[test]
    fn data_folder_dialog_opens_and_closes_except_while_moving() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        let _task = on_datamigrate(&mut studio, Message::OpenDataFolder);
        assert!(matches!(studio.form.modal, Some(crate::Modal::DataFolder)));
        let _task = on_datamigrate(&mut studio, Message::CloseDataFolder);
        assert!(studio.form.modal.is_none());

        // While a copy runs the dialog stays open so the wizard cannot
        // continue writing into the old folder mid-move.
        let _task = on_datamigrate(&mut studio, Message::OpenDataFolder);
        studio.data_migrate.running = true;
        let _task = on_datamigrate(&mut studio, Message::CloseDataFolder);
        assert!(matches!(studio.form.modal, Some(crate::Modal::DataFolder)));
    }

    #[test]
    fn a_finished_move_reports_the_destination_and_clears_the_error() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        studio.data_migrate.running = true;
        studio.data_migrate.error = Some(String::from("old error"));
        let report = crate::datamigrate::MigrationReport {
            copied_files: 3,
            copied_bytes: 42,
            ..crate::datamigrate::MigrationReport::default()
        };
        let _task = super::finish_data_migration(
            &mut studio,
            std::path::Path::new("D:/ReimsData"),
            false,
            Ok(report.clone()),
        );
        assert!(!studio.data_migrate.running);
        assert_eq!(studio.data_migrate.report, Some(report));
        assert_eq!(
            studio.data_migrate.done_dst.as_deref(),
            Some(std::path::Path::new("D:/ReimsData"))
        );
        assert_eq!(studio.data_migrate.error, None);
        assert!(
            studio.status.text.contains("D:/ReimsData"),
            "{}",
            studio.status.text
        );
    }

    #[test]
    fn a_cancelled_or_failed_move_stores_the_error_and_no_report() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        studio.data_migrate.running = true;
        let _task = super::finish_data_migration(
            &mut studio,
            std::path::Path::new("D:/ReimsData"),
            true,
            Err(crate::datamigrate::MigrationError::Cancelled.to_string()),
        );
        assert!(!studio.data_migrate.running);
        assert!(studio.data_migrate.report.is_none());
        assert!(studio.data_migrate.done_dst.is_none());
        assert!(studio.data_migrate.error.is_some());
        assert!(
            studio.status.text.to_ascii_lowercase().contains("cancel"),
            "{}",
            studio.status.text
        );

        studio.data_migrate.error = None;
        studio.data_migrate.running = true;
        let _task = super::finish_data_migration(
            &mut studio,
            std::path::Path::new("D:/ReimsData"),
            false,
            Err(String::from("disk full")),
        );
        assert!(!studio.data_migrate.running);
        assert_eq!(studio.data_migrate.error.as_deref(), Some("disk full"));
        assert!(
            studio.status.text.contains("disk full"),
            "{}",
            studio.status.text
        );
    }
}
