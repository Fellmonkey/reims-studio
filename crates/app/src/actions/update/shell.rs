//! Window, navigation, logs, the setup wizard and tray actions.

use std::sync::atomic::Ordering;

use iced::{Task, clipboard};

use super::autoupdate::{
    on_dismiss_update, on_download_update, on_install_update, on_set_autoupdate,
    on_update_check_finished, on_update_download_finished,
};
use super::list_snapshots_task;
use super::tick::{on_guest_window_discovered, on_tick};
use super::{apply_ui_prefs, current_ui_prefs, persist_github_star_prefs};
use crate::state::Job;
use crate::ui::theme::Notice;
use crate::ui::toast::Kind as ToastKind;
use crate::{
    ActionKind, Message, SetupStep, Stage, Studio, apply_host_settings_sync, can_continue,
    create_vm, load_vm_config, open_url, prepare_installer_task, run_doctor, setup_succeeded,
    start_bridge, start_disk_import_task, stop_bridge, vm_create_job,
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
        Message::Tick => on_tick(studio),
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
            if dashboard {
                studio.vm_config = load_vm_config(&studio.portable_root, &studio.vm_name);
            }
            studio.stage = stage;
            if dashboard {
                list_snapshots_task(studio)
            } else if vms {
                super::scan_vms_task(studio)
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
            write_setup_done_flag(studio);
            studio.stage = Stage::Dashboard;
            studio.vm_config = load_vm_config(&studio.portable_root, &studio.vm_name);
            studio.status = Notice::success(studio.locale.tr("act-setup-complete"));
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
            studio.vm_config = load_vm_config(&studio.portable_root, &studio.vm_name);
            studio.status = Notice::success(studio.locale.tr("act-setup-skipped"));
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
            studio.paused = false;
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
                    studio.status = Notice::success(studio.locale.tr("act-copied"));
                    clipboard::write(text).map(|_| Message::ClipboardWritten)
                }
                None => Task::none(),
            }
        }
        Message::CopyText(value) => {
            studio.status = Notice::success(studio.locale.tr("act-copied"));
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
            let vm_name = studio.vm_name.clone();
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
        Message::CloseDiagnosticsExport => {
            studio.form.modal = None;
            studio.logs_ui.diagnostics_dialog = None;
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
            if studio.show_logs {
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
            studio.paused = !studio.paused;
            if studio.paused {
                // Freeze the App view where it stands; ingest keeps
                // appending underneath and shows again on resume.
                studio.logs_ui.frozen_len = Some(app_view_len(studio));
            } else {
                studio.logs_ui.frozen_len = None;
                recompute_log_filter(studio);
            }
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

/// Logical App lines the view may show: everything, or only up to the
/// freeze point while paused.
pub(super) fn app_view_len(studio: &Studio) -> usize {
    studio
        .logs_ui
        .frozen_len
        .map_or_else(|| studio.logs.len(), |frozen| frozen.min(studio.logs.len()))
}

/// Rebuilds the filtered-index cache for the active tab. Runs in update
/// handlers only — never in view — over logical lines (App duplicates
/// count once; their `(xN)` suffix is display-only).
pub(super) fn recompute_log_filter(studio: &mut Studio) {
    let tab = studio.logs_ui.tab;
    let query = studio.logs_ui.query.clone();
    let errors_only = studio.logs_ui.errors_only;
    let indices = match tab.file_index() {
        Some(index) => crate::log_view::filter_indices(
            studio.logs_ui.tails[index].lines.iter().map(String::as_str),
            &query,
            errors_only,
        ),
        None => {
            let end = app_view_len(studio);
            let texts: Vec<&str> = studio
                .logs
                .entries()
                .take(end)
                .map(|(text, _)| text)
                .collect();
            crate::log_view::filter_indices(texts.into_iter(), &query, errors_only)
        }
    };
    studio.logs_ui.filtered_cache = indices;
}

/// The rendered text of one logical App entry (the `(xN)` collapse).
fn render_app_entry(text: &str, repeats: usize) -> String {
    if repeats == 1 {
        text.to_owned()
    } else {
        format!("{text} (x{repeats})")
    }
}

/// The App buffer lines the view shows right now (post-freeze).
fn app_view_entries(studio: &Studio) -> Vec<String> {
    let end = app_view_len(studio);
    studio
        .logs
        .entries()
        .take(end)
        .map(|(text, repeats)| render_app_entry(text, repeats))
        .collect()
}

/// The currently visible log text (what Copy visible copies).
pub(super) fn visible_log_text(studio: &Studio) -> String {
    crate::log_view::visible_lines(studio).join("\n")
}

/// The whole active tab's text (what Copy all copies): the full App
/// buffer (frozen view shows its frozen prefix) plus vm-launch, or the
/// full retained file tail.
pub(super) fn all_log_text(studio: &Studio) -> String {
    match studio.logs_ui.tab.file_index() {
        Some(index) => studio.logs_ui.tails[index].text(),
        None => {
            let mut text = app_view_entries(studio).join("\n");
            if !studio.logs_ui.vm_launch_text.trim().is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(studio.logs_ui.vm_launch_text.trim_end_matches(['\n', '\r']));
            }
            text
        }
    }
}

/// Copies a log text, gating oversized texts behind the confirmation
/// modal ([`crate::log_view::needs_large_copy_guard`]).
fn copy_log_text(studio: &mut Studio, all: bool) -> Task<Message> {
    let text = if all {
        all_log_text(studio)
    } else {
        visible_log_text(studio)
    };
    if crate::log_view::needs_large_copy_guard(&text) {
        studio.logs_ui.large_copy_pending = Some(text);
        studio.form.modal = Some(crate::Modal::LargeLogCopy);
        return Task::none();
    }
    studio.status = Notice::success(studio.locale.tr("act-copied"));
    clipboard::write(text).map(|_| Message::ClipboardWritten)
}

/// Snaps the log scroll area to its newest line.
pub(super) fn snap_log_to_end() -> Task<Message> {
    iced::widget::operation::scrollable::snap_to_end(
        iced::widget::Id::new(crate::log_view::LOG_SCROLL_ID),
        iced::widget::operation::Animation::Instant,
    )
}

/// Selecting a tab: file tabs get their initial tail read on first
/// visit (a missing file is an empty tab, not an error); the App tab
/// refreshes its vm-launch section.
fn on_log_tab_selected(studio: &mut Studio, tab: crate::log_view::LogTab) -> Task<Message> {
    studio.logs_ui.tab = tab;
    studio.logs_ui.match_page = 0;
    match tab.file_index() {
        Some(index) if !studio.logs_ui.tails_loaded[index] => spawn_tail_read(studio, tab, true),
        Some(_) => {
            recompute_log_filter(studio);
            Task::none()
        }
        None => {
            recompute_log_filter(studio);
            spawn_tail_read(studio, tab, true)
        }
    }
}

/// Refresh: force a resync of the active tab (file reseed, or the App
/// vm-launch section), keeping the end pinned while following.
fn on_log_refresh(studio: &mut Studio) -> Task<Message> {
    let tab = studio.logs_ui.tab;
    let read = spawn_tail_read(studio, tab, true);
    if studio.logs_ui.follow {
        Task::batch([read, snap_log_to_end()])
    } else {
        read
    }
}

/// Spawns one off-thread tail read for `tab` (initial window reseed, or
/// a follow chunk from the tail's offset), minting a fresh generation so
/// any older in-flight read is superseded. The App tab reads its
/// vm-launch section the same way.
pub(super) fn spawn_tail_read(
    studio: &mut Studio,
    tab: crate::log_view::LogTab,
    initial: bool,
) -> Task<Message> {
    let paths = crate::diagnostics::log_paths(&studio.portable_root, &studio.vm_name);
    let path = match tab {
        crate::log_view::LogTab::App => paths.vm_launch,
        crate::log_view::LogTab::Qemu => paths.qemu,
        crate::log_view::LogTab::Serial => paths.serial,
    };
    let offset = match tab.file_index() {
        Some(index) if !initial => studio.logs_ui.tails[index].offset,
        _ => 0,
    };
    studio.logs_ui.tail_generation = studio.logs_ui.tail_generation.wrapping_add(1);
    let generation = studio.logs_ui.tail_generation;
    studio.logs_ui.tail_in_flight = true;
    if initial {
        studio.logs_ui.last_tail_poll = Some(std::time::Instant::now());
    }
    Task::perform(
        async move {
            let read = tokio::task::spawn_blocking(move || {
                if initial {
                    crate::diagnostics::initial_tail(
                        &path,
                        crate::diagnostics::INITIAL_TAIL_WINDOW_BYTES,
                    )
                } else {
                    crate::diagnostics::tail_chunk(
                        &path,
                        offset,
                        crate::diagnostics::TAIL_CHUNK_CAP_BYTES,
                    )
                }
            })
            .await
            .unwrap_or(crate::diagnostics::TailRead {
                start: offset,
                bytes: Vec::new(),
                file_size: offset,
            });
            (generation, tab, read, initial)
        },
        |(generation, tab, read, initial)| Message::LogTailLoaded {
            generation,
            tab,
            start: read.start,
            bytes: read.bytes,
            file_size: read.file_size,
            initial,
        },
    )
}

/// Applies a finished tail read. A stale generation (a newer read was
/// minted, or the VM boot changed under it) drops the result entirely.
fn on_log_tail_loaded(
    studio: &mut Studio,
    generation: u64,
    tab: crate::log_view::LogTab,
    start: u64,
    bytes: Vec<u8>,
    file_size: u64,
    initial: bool,
) -> Task<Message> {
    if generation != studio.logs_ui.tail_generation {
        return Task::none();
    }
    studio.logs_ui.tail_in_flight = false;
    studio.logs_ui.last_tail_poll = Some(std::time::Instant::now());
    match tab.file_index() {
        Some(index) => {
            if initial {
                let end = start.saturating_add(bytes.len() as u64);
                let mut tail = crate::log_view::FileTail::from_initial(&bytes, end);
                // A window cut drops older lines: say so in the pane.
                tail.truncated = start > 0;
                studio.logs_ui.tails[index] = tail;
                studio.logs_ui.tails_loaded[index] = true;
            } else {
                studio.logs_ui.tails[index].apply_chunk(&bytes, file_size);
            }
        }
        None => {
            studio.logs_ui.vm_launch_text = String::from_utf8_lossy(&bytes).into_owned();
        }
    }
    recompute_log_filter(studio);
    Task::none()
}

/// One resize-drag pointer move (handle-local Y). The first move after
/// the press anchors the drag; later moves resolve absolutely against
/// the anchor so the growing handle chasing the cursor cannot drift.
fn on_log_resize_move(studio: &mut Studio, y: f32) {
    if studio.logs_ui.resize_press_y.is_none() {
        if studio.logs_ui.resize_pending {
            studio.logs_ui.resize_press_y = Some(y);
            studio.logs_ui.resize_pending = false;
        }
        return;
    }
    if let Some(press_y) = studio.logs_ui.resize_press_y {
        let grown = studio.logs_ui.height_px + (y - press_y);
        studio.logs_ui.height_px = crate::ui::clamp_log_height(grown);
    }
}

/// Persists the current log pane height through the shared prefs builder.
fn persist_log_height(studio: &mut Studio) {
    let prefs = current_ui_prefs(studio);
    if let Err(error) = crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        studio.status = Notice::error(
            studio
                .locale
                .tr_error("appearance-not-saved", error.to_string()),
        );
    }
}

/// Stars the project: records the starred state and persists it (the
/// click itself is the action, so the state stands even if the browser
/// fails to open), starts the popup's exit when it is showing, then
/// opens the repository through the one sanctioned opener.
fn on_star_on_github(studio: &mut Studio) -> Task<Message> {
    studio.github_star.starred = true;
    studio.github_star.begin_exit(std::time::Instant::now());
    persist_github_star_prefs(studio);
    let url = crate::ui::github_star::GITHUB_REPOSITORY_URL;
    match open_url(url) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr_args(
                "act-opened-doc",
                &crate::i18n::make_args([("url", crate::i18n::str_arg(url))]),
            ));
        }
        Err(error) => {
            studio.status = Notice::error(studio.locale.tr_error("act-browser-failed", error));
        }
    }
    Task::none()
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
/// with hide-to-tray on, the window true-hides to the tray icon when a
/// tray is available and the platform supports hiding, and minimizes
/// to the taskbar otherwise — either way the launcher keeps running
/// and the tray icon (or the taskbar button) brings it back. With the
/// preference off, or from the tray Quit item and the Exit button, the
/// launcher exits for real through the normal Exit message. The
/// decision itself is the pure [`crate::tray::close_action`] table.
fn on_window_close_requested(studio: &mut Studio, id: iced::window::Id) -> Task<Message> {
    match crate::tray::close_action(
        studio.tray.hide,
        studio.tray.available,
        reims_platform::main_window_hide_supported(),
        studio.tray.hidden,
    ) {
        crate::tray::CloseAction::Hide => crate::tray::hide_main_window_task(id),
        crate::tray::CloseAction::Minimize => {
            studio.push_log(studio.locale.tr("act-window-minimized-log"));
            iced::window::minimize(id, true)
        }
        crate::tray::CloseAction::Exit => Task::done(Message::Exit),
    }
}

/// The platform hide attempt finished: on success the in-memory
/// `hidden` flag sets (it is the only record of true-hide — iced
/// exposes no visibility query), on failure the close falls back to
/// minimizing so the window never ends up in limbo.
fn on_window_hidden_applied(
    studio: &mut Studio,
    id: iced::window::Id,
    applied: bool,
) -> Task<Message> {
    if applied {
        studio.tray.hidden = true;
        studio.push_log(studio.locale.tr("act-tray-hidden-log"));
        Task::none()
    } else {
        studio.tray.hidden = false;
        studio.push_log(studio.locale.tr("act-tray-hide-failed-log"));
        iced::window::minimize(id, true)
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

/// Flips the hide-to-tray preference and persists it.
fn on_set_hide_to_tray(studio: &mut Studio, enabled: bool) -> Task<Message> {
    studio.tray.hide = enabled;
    let prefs = current_ui_prefs(studio);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr(if enabled {
                "act-tray-hide-on"
            } else {
                "act-tray-hide-off"
            }));
        }
        Err(error) => {
            studio.status = Notice::error(studio.locale.tr_error("act-tray-not-saved", error));
        }
    }
    Task::none()
}

/// Flips the autostart-VM preference and persists it. The start itself
/// happens once at the next app launch (see `boot`); this toggle only
/// records the preference.
fn on_set_autostart_vm(studio: &mut Studio, enabled: bool) -> Task<Message> {
    studio.tray.autostart_vm = enabled;
    let prefs = current_ui_prefs(studio);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) => {
            studio.status = Notice::success(studio.locale.tr(if enabled {
                "act-tray-autostart-vm-on"
            } else {
                "act-tray-autostart-vm-off"
            }));
        }
        Err(error) => {
            studio.status = Notice::error(studio.locale.tr_error("act-tray-not-saved", error));
        }
    }
    Task::none()
}

/// Flips launch-at-login: persists the preference, then applies the
/// entry (Startup shortcut / autostart desktop file) on a worker. A
/// persistence failure reverts the in-memory toggle; an apply failure
/// is reported (and rolled back) by [`on_autostart_finished`].
fn on_set_autostart_app(studio: &mut Studio, enabled: bool) -> Task<Message> {
    studio.tray.autostart_app = enabled;
    let prefs = current_ui_prefs(studio);
    if let Err(error) = crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        studio.tray.autostart_app = !enabled;
        studio.status = Notice::error(studio.locale.tr_error("act-tray-not-saved", error));
        return Task::none();
    }
    match std::env::current_exe() {
        Ok(exe) => crate::tray::autostart_apply_task(enabled, exe, studio.portable_root.clone()),
        Err(error) => {
            studio.tray.autostart_app = !enabled;
            studio.status = Notice::error(
                studio
                    .locale
                    .tr_error("act-tray-autostart-failed", error.to_string()),
            );
            Task::none()
        }
    }
}

/// The launch-at-login entry write finished. Success confirms the
/// toggle in the status line; failure rolls the preference back (in
/// memory and on disk, best effort) and reports the entry error —
/// never a panic, never a silent lie about the toggle's state.
fn on_autostart_finished(
    studio: &mut Studio,
    enabled: bool,
    result: Result<(), String>,
) -> Task<Message> {
    match result {
        Ok(()) => {
            studio.tray.autostart_app = enabled;
            studio.status = Notice::success(studio.locale.tr(if enabled {
                "act-tray-autostart-on"
            } else {
                "act-tray-autostart-off"
            }));
        }
        Err(error) => {
            studio.tray.autostart_app = !enabled;
            let prefs = current_ui_prefs(studio);
            let _ = crate::ui::save_ui_prefs(&studio.portable_root, &prefs);
            let text = studio.locale.tr_error("act-tray-autostart-failed", error);
            studio.status = Notice::error(text.clone());
            studio.push_log(text);
        }
    }
    Task::none()
}

/// Tray Screenshot: capture the guest screen over QMP on a worker and
/// publish it as a host clipboard image. The shared `preview.busy`
/// capture guard keeps a second screendump (preview or tray) from
/// racing the first; staleness is rechecked here so a queued click
/// after the VM stopped does nothing.
fn on_tray_screenshot(studio: &mut Studio) -> Task<Message> {
    if !crate::tray::screenshot_enabled(studio) {
        return Task::none();
    }
    let Ok(port) = studio.form.qmp_port.trim().parse::<u16>() else {
        studio.status = Notice::error(studio.locale.tr_error(
            "act-tray-screenshot-failed",
            format!("invalid QMP port {}", studio.form.qmp_port),
        ));
        return Task::none();
    };
    studio.preview.busy = true;
    let socket = crate::vm_qmp_socket(studio);
    let target = studio.portable_root.join("tray-shot.ppm");
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                let (width, height, pixels) =
                    crate::screen::capture_pixels(Some(&socket), port, &target)?;
                let image = image::RgbaImage::from_raw(width, height, pixels)
                    .ok_or_else(|| String::from("captured frame has unexpected size"))?;
                let mut png = Vec::new();
                image::DynamicImage::ImageRgba8(image)
                    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                    .map_err(|error| format!("cannot encode the screenshot PNG: {error}"))?;
                if reims_platform::write_clipboard_png(&png) {
                    Ok(())
                } else {
                    Err(String::from("host clipboard write failed"))
                }
            })
            .await
            .unwrap_or_else(|error| Err(format!("screenshot task failed: {error}")))
        },
        Message::TrayScreenshotFinished,
    )
}

/// A tray screenshot run finished: release the capture guard and
/// report through the usual status/log channel.
fn on_tray_screenshot_finished(studio: &mut Studio, result: Result<(), String>) -> Task<Message> {
    studio.preview.busy = false;
    match result {
        Ok(()) => {
            let text = studio.locale.tr("act-tray-screenshot-copied");
            studio.status = Notice::success(text.clone());
            studio.push_log(text);
        }
        Err(error) => {
            let text = studio.locale.tr_error("act-tray-screenshot-failed", error);
            studio.status = Notice::error(text.clone());
            studio.push_log(text);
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
