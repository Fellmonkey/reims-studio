//! Window, navigation, logs, the setup wizard and tray actions.
//!
//! [`on_shell`] is the routing table; the moved groups live in their
//! submodules and are re-exported here where the router or a sibling
//! domain needs them.

use std::sync::atomic::Ordering;

use iced::{Task, clipboard};

use super::autoupdate::{
    on_dismiss_update, on_download_update, on_install_update, on_set_autoupdate,
    on_set_update_channel, on_update_check_finished, on_update_download_finished,
};
use super::list_snapshots_task;
use super::tick::{on_guest_window_discovered, on_tick};
use super::{apply_ui_prefs, persist_github_star_prefs};
use crate::ui::theme::{Notice, NoticeArg, Tone};
use crate::{
    Message, Stage, Studio, load_vm_config, open_url, run_doctor, setup_succeeded, start_bridge,
};

mod logs;
mod setup;
mod tray;
mod window;

pub(super) use logs::spawn_tail_read;
pub(super) use setup::rerun_setup;

use crate::log_view::{app_view_len, recompute_log_filter};
use logs::{
    copy_log_text, on_log_refresh, on_log_resize_move, on_log_tab_selected, on_log_tail_loaded,
    persist_log_height, snap_log_to_end,
};
use setup::on_setup_next;
use tray::{on_star_on_github, on_tray_screenshot, on_tray_screenshot_finished};
use window::{
    on_autostart_finished, on_set_autostart_app, on_set_autostart_vm, on_set_hide_to_tray,
    on_window_close_requested, on_window_hidden_applied, save_locale_prefs,
};

/// Records first-run setup as done (`setup_done.flag`), logging once
/// on failure. Shared by the wizard finish and the
/// exit-to-dashboard door for existing setups.
fn write_setup_done_flag(studio: &mut Studio) {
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
}

/// Window, navigation, logs and the setup wizard.
pub(super) fn on_shell(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::Tick => Task::batch([crate::launch_app::tick(studio), on_tick(studio)]),
        Message::AdoptProbed(outcome) => super::tick::on_adopt_probed(studio, outcome),
        Message::GuestWindowDiscovered(generation, pid, window) => {
            on_guest_window_discovered(studio, generation, pid, window)
        }
        Message::AnimationTick => {
            // The gated ~60 fps stream exists while a spinner, the
            // update ring or the star popup animates (see `boot`); the
            // popup's presence machine is the only state it advances.
            studio.github_star.advance(std::time::Instant::now());
            Task::none()
        }
        Message::DismissToast(id) => {
            studio.toasts.dismiss(id);
            Task::none()
        }
        Message::Stage(stage) => {
            let dashboard = matches!(stage, Stage::Dashboard);
            let vms = matches!(stage, Stage::Vms);
            let settings = matches!(stage, Stage::Settings);
            let apps = matches!(stage, Stage::Apps);
            if dashboard || apps {
                studio.vm_config = load_vm_config(&studio.portable_root, &studio.vm.name);
            }
            studio.stage = stage;
            let base = if dashboard {
                list_snapshots_task(studio)
            } else if vms {
                super::scan_vms_task(studio)
            } else {
                Task::none()
            };
            if settings {
                Task::batch([
                    base,
                    Task::done(Message::RefreshHostIntegration),
                    Task::done(Message::RefreshShortcuts),
                ])
            } else {
                base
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
                studio.status = Notice::key(Tone::Error, "act-setup-incomplete");
                return Task::none();
            }
            write_setup_done_flag(studio);
            studio.stage = Stage::Dashboard;
            studio.vm_config = load_vm_config(&studio.portable_root, &studio.vm.name);
            studio.status = Notice::key(Tone::Success, "act-setup-complete");
            studio.push_log(studio.locale.tr("act-setup-complete-log"));
            Task::none()
        }
        Message::ExitSetup => {
            // Existing VMs are already set up — the wizard's job is
            // done by definition. Record the flag, land on the
            // dashboard, and run the same launch-time kicks boot
            // runs there (Doctor probes, guest bridge for an
            // already-launched VM).
            write_setup_done_flag(studio);
            studio.stage = Stage::Dashboard;
            studio.vm_config = load_vm_config(&studio.portable_root, &studio.vm.name);
            studio.status = Notice::key(Tone::Success, "act-setup-skipped");
            studio.push_log(studio.locale.tr("act-setup-skipped"));
            let doctor = run_doctor(studio);
            let bridge = if studio.vm.launched {
                start_bridge(studio)
            } else {
                Task::none()
            };
            Task::batch([doctor, bridge])
        }
        Message::RerunSetup => rerun_setup(studio),
        Message::OpenDoc(url) => {
            match open_url(&url) {
                Ok(()) => {
                    studio.status = Notice::key_args(
                        Tone::Success,
                        "act-opened-doc",
                        [("url", NoticeArg::text(url))],
                    );
                }
                Err(error) => {
                    studio.status = Notice::key_error("act-browser-failed", error);
                }
            }
            Task::none()
        }
        Message::CopyLogsVisible => copy_log_text(studio, false),
        Message::CopyLogsAll => copy_log_text(studio, true),
        Message::LogTabSelected(tab) => on_log_tab_selected(studio, tab),
        Message::LogQueryChanged(query) => {
            studio.logs_ui.query = query;
            studio.logs_ui.match_page = 0;
            recompute_log_filter(studio);
            Task::none()
        }
        Message::LogErrorsOnly(enabled) => {
            studio.logs_ui.errors_only = enabled;
            studio.logs_ui.match_page = 0;
            recompute_log_filter(studio);
            Task::none()
        }
        Message::LogScrolled(distance_to_end) => {
            studio.logs_ui.follow = distance_to_end < 24.0;
            Task::none()
        }
        Message::LogJumpLatest => {
            studio.logs_ui.paused = false;
            studio.logs_ui.frozen_len = None;
            studio.logs_ui.follow = true;
            studio.logs_ui.unseen_errors = 0;
            recompute_log_filter(studio);
            snap_log_to_end()
        }
        Message::LogRefresh => on_log_refresh(studio),
        Message::LogMatchesPage(delta) => {
            let page = &mut studio.logs_ui.match_page;
            if delta >= 0 {
                *page = page.saturating_add(usize::try_from(delta).unwrap_or(0));
            } else {
                *page = page.saturating_sub(usize::try_from(delta.unsigned_abs()).unwrap_or(0));
            }
            Task::none()
        }
        Message::LogTailLoaded {
            generation,
            tab,
            start,
            bytes,
            file_size,
            initial,
        } => on_log_tail_loaded(studio, generation, tab, start, bytes, file_size, initial),
        Message::LogResizeStart => {
            studio.logs_ui.resize_pending = true;
            studio.logs_ui.resize_press_y = None;
            Task::none()
        }
        Message::LogResizeMove(y) => {
            on_log_resize_move(studio, y);
            Task::none()
        }
        Message::LogResizeEnd => {
            let was_dragging = studio.logs_ui.resize_press_y.is_some();
            studio.logs_ui.resize_pending = false;
            studio.logs_ui.resize_press_y = None;
            if was_dragging {
                persist_log_height(studio);
            }
            Task::none()
        }
        Message::LogResizeReset => {
            studio.logs_ui.height_px = crate::ui::LOG_HEIGHT_DEFAULT;
            persist_log_height(studio);
            Task::none()
        }
        Message::CloseLargeCopy => {
            studio.form.modal = None;
            studio.logs_ui.large_copy_pending = None;
            Task::none()
        }
        Message::CopyLargeAnyway => {
            studio.form.modal = None;
            match studio.logs_ui.large_copy_pending.take() {
                Some(text) => {
                    studio.status = Notice::key(Tone::Success, "act-copied");
                    clipboard::write(text).map(|_| Message::ClipboardWritten)
                }
                None => Task::none(),
            }
        }
        Message::CopyText(value) => {
            studio.status = Notice::key(Tone::Success, "act-copied");
            clipboard::write(value).map(|_| Message::ClipboardWritten)
        }
        Message::ExportDiagnostics => {
            if studio.logs_ui.export_in_flight {
                return Task::none();
            }
            studio.logs_ui.export_in_flight = true;
            // The large-copy confirmation lives in the same single modal
            // slot the result dialog will take; closing it now (rather
            // than letting the async completion swap it) means the slot
            // is free for the whole export and no stale pending text
            // survives behind the result.
            if matches!(studio.form.modal, Some(crate::Modal::LargeLogCopy)) {
                studio.form.modal = None;
                studio.logs_ui.large_copy_pending = None;
            }
            let root = studio.portable_root.clone();
            let generated_at_unix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| {
                    i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
                });
            // The stored Doctor report, when there is one, feeds both the
            // bundle and the dialog; without one a fresh diagnosis runs
            // inside the worker (as the CLI export does), so the dialog
            // always has findings to show.
            let saved_findings: Option<Vec<reims_platform::Finding>> = studio
                .doctor
                .report
                .as_ref()
                .map(|report| report.findings.clone());
            let app_log = studio.logs.page(0, studio.logs.len());
            let vm_name = studio.vm.name.clone();
            let agent_state = crate::guest_agent_state(
                studio.bridge.network_report.as_deref(),
                crate::vm::GUEST_AGENT_EXPECTED_VERSION,
            );
            // File reads, redaction and ZIP building run on a blocking
            // worker, never inside the UI update tick.
            Task::perform(
                async move {
                    tokio::task::spawn_blocking(
                        move || -> Result<crate::DiagnosticsDialogData, String> {
                            let mut logs: Vec<(String, String)> =
                                vec![(String::from("app"), app_log)];
                            logs.extend(crate::diagnostics::collect_logs(&root, &vm_name));
                            let config = crate::vm::read_vm_config(&root, &vm_name).ok();
                            let config_json = config
                                .as_ref()
                                .and_then(|config| serde_json::to_value(config).ok());
                            let all_findings = match saved_findings {
                                Some(findings) => findings,
                                None => {
                                    let ram = config.map_or_else(
                                        || crate::DEFAULT_RAM_MIB.to_string(),
                                        |config| config.ram_mib.to_string(),
                                    );
                                    crate::diagnose(&root, &ram, agent_state).report.findings
                                }
                            };
                            let findings = all_findings
                                .iter()
                                .filter(|finding| finding.level != reims_platform::Level::Ok)
                                .cloned()
                                .collect();
                            let doctor_lines =
                                crate::diagnostics::format_doctor_findings(&all_findings);
                            let target =
                                crate::diagnostics::default_export_path(&root, generated_at_unix);
                            let outcome = crate::diagnostics::write_export_detailed(
                                &root,
                                &target,
                                generated_at_unix,
                                doctor_lines,
                                logs,
                                config_json,
                            )?;
                            Ok(crate::DiagnosticsDialogData { outcome, findings })
                        },
                    )
                    .await
                    .unwrap_or_else(|error| Err(format!("diagnostics task failed: {error}")))
                },
                Message::DiagnosticsExported,
            )
        }
        Message::DiagnosticsExported(result) => {
            studio.logs_ui.export_in_flight = false;
            match result {
                Ok(data) => {
                    let path = data.outcome.path.display().to_string();
                    studio.logs_ui.diagnostics_dialog = Some(data);
                    studio.form.modal = Some(crate::Modal::DiagnosticsExport);
                    studio.status = Notice::key_args(
                        Tone::Success,
                        "act-export-diagnostics-done",
                        [("path", NoticeArg::text(path))],
                    );
                }
                Err(error) => {
                    studio.status = Notice::key_error("act-export-diagnostics-failed", error);
                }
            }
            Task::none()
        }
        Message::CloseDiagnosticsExport => {
            studio.form.modal = None;
            studio.logs_ui.diagnostics_dialog = None;
            Task::none()
        }
        Message::OpenPath(path) => {
            match crate::open_path(&path) {
                Ok(()) => {
                    studio.status = Notice::key_args(
                        Tone::Success,
                        "act-opened-path",
                        [("path", NoticeArg::text(&path))],
                    );
                }
                Err(error) => {
                    studio.status = Notice::key_args(
                        Tone::Error,
                        "act-could-not-open",
                        [
                            ("path", NoticeArg::text(&path)),
                            ("error", NoticeArg::text(error)),
                        ],
                    );
                }
            }
            Task::none()
        }
        Message::ToggleLogs => {
            studio.logs_ui.show_logs = !studio.logs_ui.show_logs;
            if studio.logs_ui.show_logs {
                studio.logs_ui.unseen_errors = 0;
                recompute_log_filter(studio);
                // Opening the panel refreshes the vm-launch section and
                // (when following) starts pinned to the newest line.
                let mut tasks = Vec::new();
                if studio.logs_ui.tab == crate::log_view::LogTab::App {
                    tasks.push(spawn_tail_read(studio, crate::log_view::LogTab::App, true));
                }
                if studio.logs_ui.follow {
                    tasks.push(snap_log_to_end());
                }
                Task::batch(tasks)
            } else {
                Task::none()
            }
        }
        Message::Pause => {
            studio.logs_ui.paused = !studio.logs_ui.paused;
            if studio.logs_ui.paused {
                // Freeze the App view where it stands; ingest keeps
                // appending underneath and shows again on resume.
                studio.logs_ui.frozen_len = Some(app_view_len(studio));
            } else {
                studio.logs_ui.frozen_len = None;
                recompute_log_filter(studio);
            }
            studio.push_log(studio.locale.tr(if studio.logs_ui.paused {
                "act-log-paused"
            } else {
                "act-log-resumed"
            }));
            Task::none()
        }
        Message::Exit => {
            crate::stream_session::shutdown(studio);
            crate::bridge::stop_all_bridges(studio);
            iced::exit()
        }
        Message::UpdateCheckFinished { channel, result } => {
            on_update_check_finished(studio, channel, result)
        }
        Message::UpdateDownloadFinished(result) => on_update_download_finished(studio, result),
        Message::DownloadUpdate => on_download_update(studio),
        Message::InstallUpdate => on_install_update(studio),
        Message::CancelUpdateDownload => {
            if studio.update.state.is_downloading() {
                studio.update.cancel.store(true, Ordering::Relaxed);
                studio.status = Notice::key(Tone::Warning, "act-cancelling-update");
            }
            Task::none()
        }
        Message::DismissUpdate => on_dismiss_update(studio),
        Message::StarOnGithub => on_star_on_github(studio),
        Message::DismissGithubStarPopup => {
            let now = std::time::Instant::now();
            studio.github_star.popup_dismissed_unix = crate::ui::github_star::now_unix();
            studio.github_star.begin_exit(now);
            persist_github_star_prefs(studio);
            Task::none()
        }
        Message::ToggleUpdateCard => {
            studio.update.card_open = !studio.update.card_open;
            Task::none()
        }
        Message::SetAutoUpdate(enabled) => on_set_autoupdate(studio, enabled),
        Message::SetUpdateChannel(channel) => on_set_update_channel(studio, channel),
        Message::TrayOpen => crate::tray::tray_open_task(studio),
        Message::TrayEvent(event) => match crate::tray::message_for_tray_event(studio, event) {
            Some(message) => Task::done(message),
            None => Task::none(),
        },
        Message::WindowCloseRequested(id) => on_window_close_requested(studio, id),
        Message::WindowHiddenApplied(id, applied) => on_window_hidden_applied(studio, id, applied),
        Message::SetHideToTray(enabled) => on_set_hide_to_tray(studio, enabled),
        Message::SetAutostartApp(enabled) => on_set_autostart_app(studio, enabled),
        Message::SetAutostartVm(enabled) => on_set_autostart_vm(studio, enabled),
        Message::AutostartFinished { enabled, result } => {
            on_autostart_finished(studio, enabled, result)
        }
        Message::TrayScreenshot => on_tray_screenshot(studio),
        Message::TrayScreenshotFinished(result) => on_tray_screenshot_finished(studio, result),
        _ => Task::none(),
    }
}

#[cfg(test)]
mod routing_tests;
