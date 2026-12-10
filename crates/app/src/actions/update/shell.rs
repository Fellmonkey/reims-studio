//! Window, navigation, logs, the setup wizard and tray actions.

use std::sync::atomic::Ordering;

use iced::{Task, clipboard};

use super::autoupdate::{
    on_dismiss_update, on_download_update, on_install_update, on_set_autoupdate,
    on_update_check_finished, on_update_download_finished,
};
use super::list_snapshots_task;
use super::tick::{on_guest_window_discovered, on_tick};
use super::{apply_ui_prefs, current_ui_prefs};
use crate::state::Job;
use crate::ui::theme::Notice;
use crate::ui::toast::Kind as ToastKind;
use crate::{
    ActionKind, Message, SetupStep, Stage, Studio, apply_host_settings_sync, can_continue,
    create_vm, load_vm_config, open_url, prepare_installer_task, run_doctor, setup_succeeded,
    start_disk_import_task, stop_bridge, vm_create_job,
};

/// Window, navigation, logs and the setup wizard.
pub(super) fn on_shell(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::Tick => on_tick(studio),
        Message::GuestWindowDiscovered(generation, pid, window) => {
            on_guest_window_discovered(studio, generation, pid, window)
        }
        Message::AnimationTick => Task::none(),
        Message::DismissToast(id) => {
            studio.toasts.dismiss(id);
            Task::none()
        }
        Message::Stage(stage) => {
            let dashboard = matches!(stage, Stage::Dashboard);
            if dashboard {
                studio.vm_config = load_vm_config(&studio.portable_root, &studio.vm_name);
            }
            studio.stage = stage;
            if dashboard {
                list_snapshots_task(studio)
            } else {
                Task::none()
            }
        }
        Message::SetTheme(mode) => {
            studio.theme.mode = mode;
            studio.theme.follow_system = false;
            apply_ui_prefs(studio);
            Task::none()
        }
        Message::SetThemeSystem => {
            studio.theme.follow_system = true;
            // The probe spawns a platform tool (reg.exe on Windows); keep it
            // off the UI thread so switching never blocks a frame on it.
            let fallback = studio.theme.mode;
            Task::perform(
                async move {
                    tokio::task::spawn_blocking(crate::ui::detect_system_mode)
                        .await
                        .unwrap_or(fallback)
                },
                Message::SystemModeDetected,
            )
        }
        Message::SystemModeDetected(mode) => {
            studio.theme.mode = mode;
            apply_ui_prefs(studio);
            Task::none()
        }
        Message::WindowResized(size) => {
            studio.theme.viewport_w = size.width;
            Task::none()
        }
        Message::SetUiBase(base) => {
            studio.theme.base = base;
            studio.theme.open_dropdown = None;
            apply_ui_prefs(studio);
            Task::none()
        }
        Message::SetUiAccent(accent) => {
            studio.theme.accent = accent;
            studio.theme.open_dropdown = None;
            apply_ui_prefs(studio);
            Task::none()
        }
        Message::ToggleDropdown(dropdown) => {
            studio.theme.open_dropdown = if studio.theme.open_dropdown == Some(dropdown) {
                None
            } else {
                Some(dropdown)
            };
            Task::none()
        }
        Message::SetUiRadius(radius) => {
            studio.theme.radius = radius;
            apply_ui_prefs(studio);
            Task::none()
        }
        Message::SetLanguage(locale) => {
            studio.locale.set_explicit(locale);
            studio.theme.open_dropdown = None;
            save_locale_prefs(studio);
            Task::none()
        }
        Message::SetLanguageSystem => {
            studio.locale.set_follow_system();
            save_locale_prefs(studio);
            Task::none()
        }
        Message::LanguageQuery(query) => {
            studio.locale.query = query;
            Task::none()
        }
        Message::SetupNext => on_setup_next(studio),
        Message::SetupBack => {
            if let Stage::Setup(step) = studio.stage
                && let Some(previous) = step.previous()
            {
                studio.stage = Stage::Setup(previous);
            }
            Task::none()
        }
        Message::FinishSetup => {
            if !setup_succeeded(studio) {
                studio.status = Notice::error(studio.locale.tr("act-setup-incomplete"));
                return Task::none();
            }
            let flag = studio.portable_root.join("setup_done.flag");
            if let Some(parent) = flag.parent()
                && std::fs::create_dir_all(parent).is_ok()
                && let Err(error) = std::fs::write(&flag, b"done")
            {
                studio.push_log(
                    studio
                        .locale
                        .tr_error("act-setup-flag-written", error.to_string()),
                );
            }
            studio.stage = Stage::Dashboard;
            studio.vm_config = load_vm_config(&studio.portable_root, &studio.vm_name);
            studio.status = Notice::success(studio.locale.tr("act-setup-complete"));
            studio.push_log(studio.locale.tr("act-setup-complete-log"));
            Task::none()
        }
        Message::RerunSetup => rerun_setup(studio),
        Message::OpenDoc(url) => {
            match open_url(&url) {
                Ok(()) => {
                    studio.status = Notice::success(studio.locale.tr_args(
                        "act-opened-doc",
                        &crate::i18n::make_args([("url", crate::i18n::str_arg(&url))]),
                    ));
                }
                Err(error) => {
                    studio.status =
                        Notice::error(studio.locale.tr_error("act-browser-failed", error));
                }
            }
            Task::none()
        }
        Message::CopyLogs => clipboard::write(studio.logs.page(0, studio.logs.len()))
            .map(|_| Message::ClipboardWritten),
        Message::CopyText(value) => {
            studio.status = Notice::success(studio.locale.tr("act-copied"));
            clipboard::write(value).map(|_| Message::ClipboardWritten)
        }
        Message::ExportDiagnostics => {
            let root = studio.portable_root.clone();
            let generated_at_unix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| {
                    i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
                });
            let findings: Vec<String> = studio
                .doctor
                .report
                .as_ref()
                .map(|report| crate::diagnostics::format_doctor_findings(&report.findings))
                .unwrap_or_default();
            let app_log = studio.logs.page(0, studio.logs.len());
            let vm_name = studio.vm_name.clone();
            // File reads, redaction and ZIP building run on a blocking
            // worker, never inside the UI update tick.
            Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || -> Result<String, String> {
                        let mut logs: Vec<(String, String)> = vec![(String::from("app"), app_log)];
                        logs.extend(crate::diagnostics::collect_logs(&root, &vm_name));
                        let config_json = crate::vm::read_vm_config(&root, &vm_name)
                            .ok()
                            .and_then(|config| serde_json::to_value(config).ok());
                        let target =
                            crate::diagnostics::default_export_path(&root, generated_at_unix);
                        let display = target.display().to_string();
                        crate::diagnostics::write_export(
                            &root,
                            &target,
                            generated_at_unix,
                            findings,
                            logs,
                            config_json,
                        )?;
                        Ok(display)
                    })
                    .await
                    .unwrap_or_else(|error| Err(format!("diagnostics task failed: {error}")))
                },
                Message::DiagnosticsExported,
            )
        }
        Message::DiagnosticsExported(result) => {
            match result {
                Ok(path) => {
                    studio.status = Notice::success(studio.locale.tr_args(
                        "act-export-diagnostics-done",
                        &crate::i18n::make_args([("path", crate::i18n::owned_arg(path))]),
                    ));
                }
                Err(error) => {
                    studio.status = Notice::error(
                        studio
                            .locale
                            .tr_error("act-export-diagnostics-failed", error),
                    );
                }
            }
            Task::none()
        }
        Message::OpenPath(path) => {
            match crate::open_path(&path) {
                Ok(()) => {
                    studio.status = Notice::success(studio.locale.tr_args(
                        "act-opened-path",
                        &crate::i18n::make_args([("path", crate::i18n::str_arg(&path))]),
                    ));
                }
                Err(error) => {
                    studio.status = Notice::error(studio.locale.tr_args(
                        "act-could-not-open",
                        &crate::i18n::make_args([
                            ("path", crate::i18n::str_arg(&path)),
                            ("error", crate::i18n::owned_arg(error)),
                        ]),
                    ));
                }
            }
            Task::none()
        }
        Message::ToggleLogs => {
            studio.show_logs = !studio.show_logs;
            Task::none()
        }
        Message::LogPage(value) => {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "LogPage is only built from page_position(last_page) (inspector), an integral page count far below 2^24, so the f32 value is a small non-negative integer"
            )]
            let page = value as usize;
            studio.log_page = page;
            Task::none()
        }
        Message::Pause => {
            studio.paused = !studio.paused;
            studio.push_log(studio.locale.tr(if studio.paused {
                "act-log-paused"
            } else {
                "act-log-resumed"
            }));
            Task::none()
        }
        Message::Exit => {
            stop_bridge(studio);
            iced::exit()
        }
        Message::UpdateCheckFinished(result) => on_update_check_finished(studio, result),
        Message::UpdateDownloadFinished(result) => on_update_download_finished(studio, result),
        Message::DownloadUpdate => on_download_update(studio),
        Message::InstallUpdate => on_install_update(studio),
        Message::CancelUpdateDownload => {
            if studio.update.state.is_downloading() {
                studio.update.cancel.store(true, Ordering::Relaxed);
                studio.status = Notice::warning(studio.locale.tr("act-cancelling-update"));
            }
            Task::none()
        }
        Message::DismissUpdate => on_dismiss_update(studio),
        Message::ToggleUpdateCard => {
            studio.update.card_open = !studio.update.card_open;
            Task::none()
        }
        Message::SetAutoUpdate(enabled) => on_set_autoupdate(studio, enabled),
        Message::TrayOpen => crate::tray::tray_open_task(),
        Message::WindowCloseRequested(id) => on_window_close_requested(studio, id),
        Message::SetTrayMinimize(enabled) => on_set_tray_minimize(studio, enabled),
        _ => Task::none(),
    }
}

/// Drops the setup-done flag and reopens the setup wizard at Welcome: the
/// shared reset behind RerunSetup and a full VM deletion (a deleted VM has
/// no setup left to skip).
pub(super) fn rerun_setup(studio: &mut Studio) -> Task<Message> {
    let flag = studio.portable_root.join("setup_done.flag");
    if let Err(error) = std::fs::remove_file(&flag)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        studio.push_log(
            studio
                .locale
                .tr_error("act-setup-flag-removed", error.to_string()),
        );
    }
    studio.stage = Stage::Setup(SetupStep::Welcome);
    Task::none()
}

/// A close request intercepted from the window (see `window_settings`):
/// with tray-minimize on the window minimizes instead of quitting — the
/// tray icon (or the taskbar button) brings it back. With it off, or
/// from the tray Quit item and the Exit button, the launcher exits for
/// real through the normal Exit message.
fn on_window_close_requested(studio: &mut Studio, id: iced::window::Id) -> Task<Message> {
    if studio.tray.minimize {
        studio.push_log(studio.locale.tr("act-window-minimized-log"));
        iced::window::minimize(id, true)
    } else {
        Task::done(Message::Exit)
    }
}

/// Persists the locale choice through the same single prefs builder every
/// other toggle uses, then confirms in the *new* language — the status
/// line is the first proof the switch took effect.
fn save_locale_prefs(studio: &mut Studio) {
    let prefs = current_ui_prefs(studio);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) => studio.status = Notice::success(studio.locale.tr("language-saved")),
        Err(error) => {
            studio.status = Notice::error(studio.locale.tr_error("language-not-saved", error));
        }
    }
}

/// Flips the close-to-tray preference and persists it.
fn on_set_tray_minimize(studio: &mut Studio, enabled: bool) -> Task<Message> {
    studio.tray.minimize = enabled;
    let prefs = current_ui_prefs(studio);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr(if enabled {
                "act-tray-minimize-on"
            } else {
                "act-tray-minimize-off"
            }));
        }
        Err(error) => {
            studio.status = Notice::error(studio.locale.tr_error("act-tray-not-saved", error));
        }
    }
    Task::none()
}

/// Advance in the wizard, creating the VM on a worker thread when needed.
fn on_setup_next(studio: &mut Studio) -> Task<Message> {
    let step = match studio.stage {
        Stage::Setup(step) => step,
        _ => return Task::none(),
    };
    let (allowed, reason) = can_continue(studio, step);
    if !allowed {
        studio.status = Notice::warning(reason);
        return Task::none();
    }
    let mut task = Task::none();
    match step {
        SetupStep::Welcome => task = run_doctor(studio),
        SetupStep::Configure if studio.form.vm_created => {
            // An existing-disk VM (re)starts its import here when the
            // auto-start after creation did not run or failed; an
            // installer VM prepares its installer as before.
            task = if studio.installer.kind == crate::InstallerKind::ExistingDisk {
                match studio.disk_import.state {
                    crate::DiskImportState::Idle | crate::DiskImportState::Failed(_) => {
                        start_disk_import_task(studio)
                    }
                    crate::DiskImportState::Running | crate::DiskImportState::Ready => Task::none(),
                }
            } else {
                prepare_installer_task(studio)
            };
        }
        SetupStep::Configure => {
            // OpenCore generation and thin disk creation can take seconds;
            // show a spinner and do them off the UI thread so the window never
            // looks frozen on "Create VM".
            let job = match vm_create_job(studio) {
                Ok(job) => job,
                Err(error) => {
                    let error = error.to_string();
                    studio.status = Notice::error(error.clone());
                    studio.toasts.push(
                        studio.locale.tr("act-vm-not-created"),
                        Some(error),
                        ToastKind::Error,
                    );
                    return Task::none();
                }
            };
            studio.pending_action = Some(Job::start(ActionKind::Vm));
            studio.toasts.busy(
                studio.locale.tr("act-creating-vm"),
                Some(studio.locale.tr_args(
                    "act-writing-vm",
                    &crate::i18n::make_args([("name", crate::i18n::str_arg(&job.name))]),
                )),
            );
            return Task::perform(
                async move {
                    match tokio::task::spawn_blocking(move || {
                        let config = create_vm(&job).map_err(|error| error.to_string())?;
                        let host_settings = apply_host_settings_sync(&job.root, &job.name).err();
                        Ok((config, host_settings))
                    })
                    .await
                    {
                        Ok(result) => result,
                        Err(error) => Err(format!("VM creation task failed: {error}")),
                    }
                },
                Message::VmCreated,
            );
        }
        SetupStep::Doctor | SetupStep::Engine | SetupStep::Install => {}
    }
    if let Some(next) = step.next() {
        studio.stage = Stage::Setup(next);
    }
    task
}
