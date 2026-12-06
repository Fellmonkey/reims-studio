//! Message dispatch for the launcher.
//!
//! [`update`] only routes a message to the handler for its domain; the
//! handlers below own the behaviour, one scenario per function.

use std::sync::atomic::Ordering;

use iced::{Task, clipboard};
use reims_core::prelude::VmConfig;
use reims_engine_mgr::{Tool, engine_dir};

use crate::actions::ctl::{CtlClient, CtlReplyKind};
use crate::error::AppError;
use crate::snapshot::{SnapshotOp, list_snapshots, run_snapshot_op, validate_snapshot_name};
use crate::ui::help::help_for;
use crate::ui::load::{Job, Load};
use crate::ui::screens::dashboard;
use crate::ui::theme::{Notice, Tone};
use crate::ui::toast::Kind as ToastKind;
use crate::update_check::{self, UpdateState};
use crate::{
    ActionKind, ActionResult, HostOs, InstallerState, LOG_LINES, Message, Modal, SetupStep, Stage,
    Studio, TICKS_TO_CLEAR_SENTINEL, apply_catalog, apply_doctor_fix, apply_edit, apply_fix_task,
    apply_host_settings_sync, apply_post_install, can_continue, catalog, create_vm,
    engine_is_installed, finish_action, finish_doctor, guest_clipboard_task, host_setup,
    load_vm_config, open_url, post_clipboard, prepare_installer_task, progress_detail,
    provision_vm, read_vm_config, render_command, run_doctor, save_settings, selected,
    setup_succeeded, start_bridge, start_install, start_vm_task, stop_bridge, tool, vm_create_job,
    vm_is_running, vm_qmp_socket,
};

/// Which handler owns a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Domain {
    /// Window, navigation, logs and the setup wizard.
    Shell,
    /// Host checks, fixes and their help.
    Doctor,
    /// Engine catalog and release links.
    Catalog,
    /// Engine download and macOS installer preparation.
    Install,
    /// VM lifecycle, snapshots and `reims-ctl` replies.
    Vm,
    /// Guest bridge lifecycle and bidirectional clipboard sync.
    Bridge,
    /// Cached host samples and screen captures.
    Telemetry,
    /// Settings form and its persistence.
    Form,
}

/// Routes one message to its domain handler.
pub(crate) fn update(studio: &mut Studio, message: Message) -> Task<Message> {
    match domain(&message) {
        Domain::Shell => on_shell(studio, message),
        Domain::Doctor => on_doctor(studio, message),
        Domain::Catalog => on_catalog(studio, message),
        Domain::Install => on_install(studio, message),
        Domain::Vm => on_vm(studio, message),
        Domain::Bridge => on_bridge(studio, message),
        Domain::Telemetry => on_telemetry(studio, message),
        Domain::Form => on_form(studio, message),
    }
}

/// The persisted appearance preferences exactly as the studio holds them:
/// the single builder every toggle handler saves through, so one toggle
/// can never silently reset another preference to its default.
fn current_ui_prefs(studio: &Studio) -> crate::ui::UiPrefs {
    crate::ui::UiPrefs {
        mode: studio.mode,
        follow_system: studio.ui_follow_system,
        base: studio.ui_base,
        accent: studio.ui_accent,
        radius: studio.ui_radius,
        autoupdate: studio.update_autoupdate,
        tray_minimize: studio.tray_minimize,
    }
}

/// Rebuilds the theme from the studio's appearance fields and persists it.
fn apply_ui_prefs(studio: &mut Studio) {
    let prefs = current_ui_prefs(studio);
    studio.ui_theme = crate::ui::theme_for(&prefs);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) => studio.status = Notice::success("Appearance saved."),
        Err(error) => {
            studio.status = Notice::error(format!("Appearance not saved: {error}"));
        }
    }
}

/// The accent after `current` in cycle order (none, then every preset).
fn next_accent(current: Option<shadcn_iced::theme::Accent>) -> Option<shadcn_iced::theme::Accent> {
    let all = shadcn_iced::theme::Accent::ALL;
    let position = |accent: Option<shadcn_iced::theme::Accent>| -> usize {
        match accent {
            None => 0,
            Some(accent) => all
                .iter()
                .position(|candidate| *candidate == accent)
                .map_or(0, |index| index + 1),
        }
    };
    let next = (position(current) + 1) % (all.len() + 1);
    if next == 0 { None } else { Some(all[next - 1]) }
}

/// Exhaustive routing table: a new message cannot be forgotten here.
fn domain(message: &Message) -> Domain {
    match message {
        Message::Tick
        | Message::AnimationTick
        | Message::DismissToast(_)
        | Message::Stage(_)
        | Message::SetTheme(_)
        | Message::SetThemeSystem
        | Message::SetUiBase(_)
        | Message::CycleUiAccent
        | Message::SetUiRadius(_)
        | Message::SetupNext
        | Message::SetupBack
        | Message::FinishSetup
        | Message::RerunSetup
        | Message::OpenDoc(_)
        | Message::CopyLogs
        | Message::CopyText(_)
        | Message::OpenPath(_)
        | Message::ToggleLogs
        | Message::LogPage(_)
        | Message::Pause
        | Message::Exit
        | Message::UpdateCheckFinished(_)
        | Message::UpdateDownloadFinished(_)
        | Message::DownloadUpdate
        | Message::InstallUpdate
        | Message::CancelUpdateDownload
        | Message::DismissUpdate
        | Message::ToggleUpdateCard
        | Message::SetAutoUpdate(_)
        | Message::TrayOpen
        | Message::WindowCloseRequested(_)
        | Message::SetTrayMinimize(_) => Domain::Shell,
        Message::RunDoctor
        | Message::DoctorFinished(_)
        | Message::AckWarnings(_)
        | Message::ApplyHostFix(_)
        | Message::FixApplied { .. }
        | Message::ApplyDoctorFix(_)
        | Message::ApplyAllFixes
        | Message::ShowFixHelp(_)
        | Message::CloseFixHelp
        | Message::RestartHost => Domain::Doctor,
        Message::RefreshCatalog
        | Message::CatalogFetched(_)
        | Message::SelectEngine(_)
        | Message::ApplyEngine
        | Message::Channel(_)
        | Message::CopyEngineUrl
        | Message::OpenRelease => Domain::Catalog,
        Message::PrepareInstaller
        | Message::RetryInstaller
        | Message::InstallerKind(_)
        | Message::InstallerPrepared(_)
        | Message::InstallEngine
        | Message::RetryInstall
        | Message::CancelInstall
        | Message::EngineInstalled { .. } => Domain::Install,
        Message::VmCreated(_)
        | Message::VmStarted(_)
        | Message::EjectInstaller
        | Message::BuildCommand
        | Message::StartVm
        | Message::ConfirmInstallerBoot
        | Message::CancelStartConfirm
        | Message::StopVm
        | Message::VmStatus
        | Message::SnapshotVm
        | Message::ListSnapshots
        | Message::SnapshotsListed(_)
        | Message::RestoreSnapshot(_)
        | Message::DeleteSnapshot(_)
        | Message::AskRestoreSnapshot(_)
        | Message::AskDeleteSnapshot(_)
        | Message::CancelSnapshotConfirm
        | Message::SnapshotFinished { .. }
        | Message::SuspendVm
        | Message::SuspendFinished(_)
        | Message::ResumeVm
        | Message::ResumeFinished(_)
        | Message::DiscardSuspend
        | Message::CompactDisk
        | Message::CompactFinished(_)
        | Message::VmCommandDone { .. }
        | Message::CreateArmVm => Domain::Vm,
        Message::BridgeExited(_)
        | Message::BridgeHealth(_)
        | Message::HostClipboardRead(_)
        | Message::ClipboardPosted(_)
        | Message::GuestClipboardRead(_)
        | Message::ClipboardWritten
        | Message::FileDropped(_)
        | Message::FilesDropped(_) => Domain::Bridge,
        Message::MetricsFetched(_)
        | Message::VmMetricsFetched(_)
        | Message::ScreenCaptured(_)
        | Message::VmTuningDone(_) => Domain::Telemetry,
        Message::Edit(_, _) | Message::SaveSettings => Domain::Form,
    }
}

/// Window, navigation, logs and the setup wizard.
fn on_shell(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::Tick => on_tick(studio),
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
            studio.mode = mode;
            studio.ui_follow_system = false;
            apply_ui_prefs(studio);
            Task::none()
        }
        Message::SetThemeSystem => {
            studio.ui_follow_system = true;
            studio.mode = crate::ui::detect_system_mode();
            apply_ui_prefs(studio);
            Task::none()
        }
        Message::SetUiBase(base) => {
            studio.ui_base = base;
            apply_ui_prefs(studio);
            Task::none()
        }
        Message::CycleUiAccent => {
            studio.ui_accent = next_accent(studio.ui_accent);
            apply_ui_prefs(studio);
            Task::none()
        }
        Message::SetUiRadius(radius) => {
            studio.ui_radius = radius;
            apply_ui_prefs(studio);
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
                studio.status =
                    Notice::error("Setup is not complete yet: the VM must start successfully.");
                return Task::none();
            }
            let flag = studio.portable_root.join("setup_done.flag");
            if let Some(parent) = flag.parent()
                && std::fs::create_dir_all(parent).is_ok()
                && let Err(error) = std::fs::write(&flag, b"done")
            {
                studio.push_log(format!("setup_done.flag not written: {error}"));
            }
            studio.stage = Stage::Dashboard;
            studio.vm_config = load_vm_config(&studio.portable_root, &studio.vm_name);
            studio.status = Notice::success("Setup complete. You can now use the dashboard.");
            studio.push_log("setup complete");
            Task::none()
        }
        Message::RerunSetup => {
            let flag = studio.portable_root.join("setup_done.flag");
            if let Err(error) = std::fs::remove_file(&flag)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                studio.push_log(format!("setup_done.flag not removed: {error}"));
            }
            studio.stage = Stage::Setup(SetupStep::Welcome);
            Task::none()
        }
        Message::OpenDoc(url) => {
            match open_url(&url) {
                Ok(()) => {
                    studio.status = Notice::success(format!("Opened documentation: {url}"));
                }
                Err(error) => {
                    studio.status = Notice::error(format!("Browser could not start: {error}"));
                }
            }
            Task::none()
        }
        Message::CopyLogs => clipboard::write(studio.logs.page(studio.log_page, LOG_LINES)),
        Message::CopyText(value) => {
            studio.status = Notice::success("Copied to the clipboard.");
            clipboard::write(value)
        }
        Message::OpenPath(path) => {
            match crate::open_url(&path) {
                Ok(()) => studio.status = Notice::success(format!("Opened {path}")),
                Err(error) => {
                    studio.status = Notice::error(format!("Could not open {path}: {error}"));
                }
            }
            Task::none()
        }
        Message::ToggleLogs => {
            studio.show_logs = !studio.show_logs;
            Task::none()
        }
        Message::LogPage(value) => {
            studio.log_page = value as usize;
            Task::none()
        }
        Message::Pause => {
            studio.paused = !studio.paused;
            studio.push_log(if studio.paused {
                "log paused"
            } else {
                "log resumed"
            });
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
            if studio.update_state.is_downloading() {
                studio.update_cancel.store(true, Ordering::Relaxed);
                studio.status = Notice::warning("Cancelling the update download...");
            }
            Task::none()
        }
        Message::DismissUpdate => on_dismiss_update(studio),
        Message::ToggleUpdateCard => {
            studio.update_card_open = !studio.update_card_open;
            Task::none()
        }
        Message::SetAutoUpdate(enabled) => on_set_autoupdate(studio, enabled),
        Message::TrayOpen => tray_open_task(),
        Message::WindowCloseRequested(id) => on_window_close_requested(studio, id),
        Message::SetTrayMinimize(enabled) => on_set_tray_minimize(studio, enabled),
        _ => Task::none(),
    }
}

/// Restores and focuses the main window from the tray: un-minimize first
/// (focus does not take while minimized), then gain focus. Tasks are
/// chained, not batched, so the order is guaranteed.
fn tray_open_task() -> Task<Message> {
    iced::window::latest().then(|id| match id {
        Some(id) => {
            iced::window::minimize::<()>(id, false).then(move |()| iced::window::gain_focus(id))
        }
        None => Task::none(),
    })
}

/// A close request intercepted from the window (see `window_settings`):
/// with tray-minimize on the window minimizes instead of quitting — the
/// tray icon (or the taskbar button) brings it back. With it off, or
/// from the tray Quit item and the Exit button, the launcher exits for
/// real through the normal Exit message.
fn on_window_close_requested(studio: &mut Studio, id: iced::window::Id) -> Task<Message> {
    if studio.tray_minimize {
        studio.push_log("window close requested; minimized to the system tray instead of exiting");
        iced::window::minimize(id, true)
    } else {
        Task::done(Message::Exit)
    }
}

/// Flips the close-to-tray preference and persists it.
fn on_set_tray_minimize(studio: &mut Studio, enabled: bool) -> Task<Message> {
    studio.tray_minimize = enabled;
    let prefs = current_ui_prefs(studio);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) => {
            studio.status = Notice::success(if enabled {
                "Closing the window will minimize to the tray."
            } else {
                "Closing the window will quit the launcher."
            });
        }
        Err(error) => {
            studio.status = Notice::error(format!("Tray setting not saved: {error}"));
        }
    }
    Task::none()
}

/// One GitHub release check on a blocking thread; the result lands as
/// [`Message::UpdateCheckFinished`].
fn update_check_task() -> Task<Message> {
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(|| {
                update_check::fetch_latest_candidate(
                    std::env::consts::OS,
                    env!("CARGO_PKG_VERSION"),
                )
            })
            .await
            {
                Ok(result) => result,
                Err(error) => Err(format!("update check task failed: {error}")),
            }
        },
        Message::UpdateCheckFinished,
    )
}

/// Applies a finished release check: offers a genuinely newer candidate
/// (collapsed, unless this exact version was dismissed), and stays quiet
/// for every other outcome so a background failure never nags.
fn on_update_check_finished(
    studio: &mut Studio,
    result: Result<Option<update_check::UpdateCandidate>, String>,
) -> Task<Message> {
    studio.update_check_pending = false;
    match result {
        Ok(Some(candidate)) => {
            if update_check::is_dismissed(&candidate, studio.update_dismissed_version.as_deref()) {
                studio.push_log(format!(
                    "update v{} was dismissed; staying quiet",
                    candidate.version
                ));
            } else if studio.update_state.is_checkable() {
                studio.push_log(format!("update available: v{}", candidate.version));
                studio.update_candidate = Some(candidate.clone());
                studio.update_state = UpdateState::Available { candidate };
                studio.update_card_open = false;
            }
        }
        Ok(None) => studio.push_log("update check: no newer release for this system"),
        Err(error) => studio.push_log(format!("update check failed: {error}")),
    }
    Task::none()
}

/// Starts the update download on a blocking thread, streaming into the
/// cache with progress shared through the studio atomics.
fn on_download_update(studio: &mut Studio) -> Task<Message> {
    if studio.update_state.is_downloading() {
        return Task::none();
    }
    let candidate = match &studio.update_state {
        UpdateState::Available { candidate } => candidate.clone(),
        _ => match studio.update_candidate.clone() {
            Some(candidate) => candidate,
            None => return Task::none(),
        },
    };
    studio.update_downloaded.store(0, Ordering::Relaxed);
    studio
        .update_total
        .store(candidate.asset_size, Ordering::Relaxed);
    studio.update_speed.store(0, Ordering::Relaxed);
    studio.update_cancel.store(false, Ordering::Relaxed);
    studio.update_candidate = Some(candidate.clone());
    studio.update_state = UpdateState::Downloading {
        candidate: candidate.clone(),
    };
    studio.update_card_open = true;
    studio.push_log(format!("downloading update v{}", candidate.version));
    let cache_dir = update_check::cache_update_dir(&studio.portable_root);
    let downloaded = studio.update_downloaded.clone();
    let total = studio.update_total.clone();
    let speed = studio.update_speed.clone();
    let cancel = studio.update_cancel.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                update_check::download_update(
                    &candidate, &cache_dir, downloaded, total, speed, cancel,
                )
            })
            .await
            {
                Ok(result) => result,
                Err(error) => Err(format!("update download task failed: {error}")),
            }
        },
        Message::UpdateDownloadFinished,
    )
}

/// Applies a finished update download: ready to install, back to offered
/// after a user cancel, or failed with the card (and retry) kept visible.
fn on_update_download_finished(
    studio: &mut Studio,
    result: Result<std::path::PathBuf, String>,
) -> Task<Message> {
    studio.update_speed.store(0, Ordering::Relaxed);
    let candidate = match &studio.update_state {
        UpdateState::Downloading { candidate } => Some(candidate.clone()),
        _ => studio.update_candidate.clone(),
    };
    match result {
        Ok(path) => {
            let Some(candidate) = candidate else {
                studio.update_state = UpdateState::Failed(String::from(
                    "update download finished without a candidate",
                ));
                studio.update_card_open = true;
                return Task::none();
            };
            studio.push_log(format!(
                "update v{} downloaded and verified: {}",
                candidate.version,
                path.display()
            ));
            studio.update_state = UpdateState::Ready { candidate, path };
            studio.update_card_open = true;
            studio.status = Notice::success("Update downloaded and verified.");
        }
        Err(error) if error == update_check::CANCELLED_MESSAGE => {
            studio.push_log("update download cancelled");
            studio.update_downloaded.store(0, Ordering::Relaxed);
            studio.update_state = candidate.map_or(UpdateState::Idle, |candidate| {
                UpdateState::Available { candidate }
            });
            studio.update_card_open = true;
        }
        Err(error) => {
            studio.push_log(format!("update download failed: {error}"));
            studio.status = Notice::error(format!("Update download failed: {error}"));
            studio.update_state = UpdateState::Failed(error);
            studio.update_card_open = true;
        }
    }
    Task::none()
}

/// Stages the verified download, spawns the detached install helper and
/// quits through the normal exit message so the helper can swap the binary.
fn on_install_update(studio: &mut Studio) -> Task<Message> {
    let UpdateState::Ready { path, .. } = &studio.update_state else {
        return Task::none();
    };
    let path = path.clone();
    let cache_dir = update_check::cache_update_dir(&studio.portable_root);
    match update_check::prepare_install(&path, &cache_dir) {
        Ok(script) => {
            studio.push_log(format!(
                "update staged ({}); restarting to install",
                script.display()
            ));
            studio.update_state = UpdateState::Idle;
            studio.update_candidate = None;
            Task::done(Message::Exit)
        }
        Err(error) => {
            studio.push_log(format!("update install failed: {error}"));
            studio.status = Notice::error(format!("Update install failed: {error}"));
            studio.update_state = UpdateState::Failed(error);
            studio.update_card_open = true;
            Task::none()
        }
    }
}

/// Hides the card until a newer version is checked. A download in flight
/// is never dismissed out from under the user.
fn on_dismiss_update(studio: &mut Studio) -> Task<Message> {
    if studio.update_state.is_downloading() {
        return Task::none();
    }
    let version = studio
        .update_state
        .version()
        .map(str::to_owned)
        .or_else(|| studio.update_candidate.as_ref().map(|c| c.version.clone()));
    if let Some(version) = version {
        studio.update_dismissed_version = Some(version);
    }
    studio.update_state = UpdateState::Idle;
    studio.update_candidate = None;
    studio.update_card_open = false;
    Task::none()
}

/// Flips the autoupdate kill-switch, persists it and settles the card:
/// enabling re-arms the boot-delayed check, disabling hides an offered
/// update without forgetting the newer versions still to come.
fn on_set_autoupdate(studio: &mut Studio, enabled: bool) -> Task<Message> {
    studio.update_autoupdate = enabled;
    if enabled {
        studio.update_last_check = None;
    } else if matches!(
        studio.update_state,
        UpdateState::Available { .. } | UpdateState::Failed(_)
    ) {
        let version = studio
            .update_state
            .version()
            .or_else(|| studio.update_candidate.as_ref().map(|c| c.version.as_str()));
        if let Some(version) = version {
            studio.update_dismissed_version = Some(version.to_owned());
        }
        studio.update_state = UpdateState::Idle;
        studio.update_candidate = None;
        studio.update_card_open = false;
    }
    let prefs = current_ui_prefs(studio);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) => {
            studio.status = Notice::success(format!(
                "Automatic update checks {}.",
                if enabled { "on" } else { "off" }
            ));
        }
        Err(error) => {
            studio.status = Notice::error(format!("Update-check setting not saved: {error}"));
        }
    }
    Task::none()
}

/// Periodic tick: sentinel lifetime and live progress in the busy toast.
fn on_tick(studio: &mut Studio) -> Task<Message> {
    studio.ticks += 1;
    // Periodic gates below are expressed in ticks; the tick cadence itself
    // relaxes to 1 s while idle (see `needs_fast_tick`), so the divisor
    // shrinks to keep their wall-clock cadence unchanged.
    let periodic = if crate::needs_fast_tick(studio) { 8 } else { 2 };
    if studio.ticks == TICKS_TO_CLEAR_SENTINEL {
        match std::fs::remove_file(&studio.sentinel) {
            Ok(()) => studio.push_log("ui_booting.flag cleared after 3s"),
            Err(error) => studio.push_log(format!("ui_booting.flag not cleared: {error}")),
        }
    }
    if studio.installing {
        studio.install_progress = studio.install_counter.load(Ordering::Relaxed);
        if let Some(job) = studio.pending_action.as_mut()
            && job.kind == ActionKind::Install
        {
            job.set_progress(studio.install_progress, studio.install_total);
        }
        let (done, total) = studio
            .pending_action
            .as_ref()
            .and_then(Job::progress)
            .unwrap_or((studio.install_progress, studio.install_total));
        if let Some(id) = studio.toasts.busy_id() {
            studio.toasts.describe(id, progress_detail(done, total));
        }
    }
    if matches!(studio.installer, InstallerState::Downloading(_)) {
        studio.installer_progress = studio.installer_done.load(Ordering::Relaxed);
        studio.installer_total_value = studio.installer_total.load(Ordering::Relaxed);
        if let Some(id) = studio.toasts.busy_id() {
            studio.toasts.describe(
                id,
                progress_detail(studio.installer_progress, studio.installer_total_value),
            );
        }
    }
    if studio.suspend_busy
        && let Some(id) = studio.toasts.busy_id()
    {
        let percent = studio.suspend_progress.load(Ordering::Relaxed) / 10;
        studio.toasts.describe(id, format!("{percent}%"));
    }
    if studio.compacting
        && let Some(id) = studio.toasts.busy_id()
    {
        let percent = studio.compact_progress.load(Ordering::Relaxed) / 10;
        studio.toasts.describe(id, format!("{percent}%"));
    }
    let mut tasks: Vec<Task<Message>> = Vec::new();
    // GitHub release check: shortly after boot, then every 15 minutes while
    // the kill-switch is on. The attempt time is stamped up front so a
    // failed check does not retry on the next tick.
    if update_check::should_check(
        studio.update_autoupdate,
        studio.update_last_check.map(|checked| checked.elapsed()),
        studio.booted_at.elapsed(),
        studio.update_check_pending,
        &studio.update_state,
    ) {
        studio.update_last_check = Some(std::time::Instant::now());
        studio.update_check_pending = true;
        tasks.push(update_check_task());
    }
    // Two seconds between host samples: sysinfo enumerates disks and CPUs, so
    // running it on every 250 ms tick would make the launcher do real work on
    // the UI cadence.
    if studio.ticks.is_multiple_of(periodic) && !studio.metrics_busy {
        studio.metrics_busy = true;
        let root = studio.portable_root.clone();
        let disk = root.join("vms").join(&studio.vm_name).join("disk.qcow2");
        tasks.push(Task::perform(
            async move {
                match tokio::task::spawn_blocking(move || {
                    reims_platform::sample(&root, Some(&disk))
                })
                .await
                {
                    Ok(metrics) => metrics,
                    Err(error) => {
                        // A worker panic is reported, not silently turned into
                        // a zero-valued host meter.
                        let mut metrics = reims_platform::HostMetrics {
                            total_memory_mib: 0,
                            available_memory_mib: 0,
                            logical_cpus: 0,
                            physical_cpus: None,
                            cpu_usage_percent: 0,
                            volume_total_bytes: 0,
                            volume_free_bytes: 0,
                            volume_mount: String::new(),
                            tracked_file_bytes: 0,
                        };
                        metrics.volume_mount = format!("sample failed: {error}");
                        metrics
                    }
                }
            },
            Message::MetricsFetched,
        ));
    }
    // The bridge is in-process, but its badge reports a real probe and the
    // clipboard loop only runs while it answers on loopback.
    if studio.bridge_stop.is_some()
        && !studio.bridge_health_pending
        && studio.ticks.is_multiple_of(periodic)
    {
        studio.bridge_health_pending = true;
        if let Ok(port) = studio.bridge_port.trim().parse::<u16>() {
            tasks.push(bridge_health_task(port));
        } else {
            studio.bridge_health_pending = false;
        }
    }
    if studio.vm_launched
        && studio.bridge_healthy
        && !studio.clipboard_pending
        && studio.ticks.is_multiple_of(4)
    {
        studio.clipboard_pending = true;
        tasks.push(clipboard::read().map(Message::HostClipboardRead));
    }
    if studio.stage == Stage::Dashboard && studio.vm_launched {
        // `reims-ctl` owns QEMU and does not publish a TCP QMP port: its
        // `qemu.pid` and Unix socket are the authoritative liveness signals.
        // Count consecutive misses so one short-lived probe failure cannot
        // turn a running VM into a "stopped" badge while QEMU is still alive.
        if studio.ticks.is_multiple_of(periodic) {
            if vm_is_running(studio) {
                studio.vm_liveness_misses = 0;
            } else {
                let past_grace = studio
                    .vm_started_at
                    .is_none_or(|started| started.elapsed() >= crate::constants::VM_LIVENESS_GRACE);
                if past_grace {
                    studio.vm_liveness_misses = studio.vm_liveness_misses.saturating_add(1);
                }
                if studio.vm_liveness_misses >= crate::constants::VM_LIVENESS_MISSES_TO_STOP {
                    stop_bridge(studio);
                    studio.vm_launched = false;
                    studio.vm_started_at = None;
                    studio.vm_liveness_misses = 0;
                    studio.vm_status = None;
                    studio.vm_metrics = None;
                    studio.screen_error = None;
                    studio.notify(
                        Tone::Error,
                        String::from(
                            "QEMU stopped unexpectedly; the preview keeps the last frame.",
                        ),
                    );
                    studio.push_log("QEMU process is gone; the VM is no longer running");
                }
            }
        }
        if studio.vm_launched
            && studio.ticks.is_multiple_of(12)
            && !studio.screen_busy
            && let Ok(port) = studio.qmp_port.trim().parse::<u16>()
        {
            studio.screen_busy = true;
            let socket = vm_qmp_socket(studio);
            let target = studio.portable_root.join("preview.ppm");
            tasks.push(Task::perform(
                async move {
                    match tokio::task::spawn_blocking(move || {
                        crate::screen::capture(Some(&socket), port, &target)
                    })
                    .await
                    {
                        Ok(result) => result,
                        Err(error) => Err(format!("screen task failed: {error}")),
                    }
                },
                Message::ScreenCaptured,
            ));
        }
    }
    // Live QEMU-process sample: the dashboard's guest segments switch from
    // reserved values to what the guest actually uses once it runs.
    if studio.stage == Stage::Dashboard
        && studio.vm_launched
        && studio.ticks.is_multiple_of(periodic)
        && !studio.vm_procs_busy
    {
        studio.vm_procs_busy = true;
        tasks.push(Task::perform(
            async move {
                tokio::task::spawn_blocking(reims_platform::sample_vm)
                    .await
                    .unwrap_or(None)
            },
            Message::VmMetricsFetched,
        ));
    }
    // System tray: rebuild the platform menu only when the model changed
    // (VM state flips are rare), then route any queued tray interaction
    // through the existing messages. Both are no-ops without a tray
    // (other platforms, tray creation failed, or tests), and the model
    // is computed after the liveness updates above so it is fresh.
    if studio.tray_available {
        let tray_model = crate::tray::tray_menu_model(studio);
        let signature = crate::tray::tray_menu_signature(&tray_model);
        if signature != studio.tray_menu_signature {
            crate::tray::rebuild_tray(&tray_model);
            studio.tray_menu_signature = signature;
        }
        for event in crate::tray::poll_tray_events() {
            if let Some(message) = crate::tray::message_for_tray_event(studio, event) {
                tasks.push(Task::done(message));
            }
        }
    }
    // A `--cli focus` (or a second GUI launch) asked this instance forward.
    if studio.pipe_focus.swap(false, Ordering::Relaxed) {
        tasks.push(tray_open_task());
    }
    // Adopt a VM that started while this launcher was closed or through a
    // `--cli vm start`: the pidfile is authoritative over the cached state.
    if studio.stage == Stage::Dashboard
        && !studio.vm_launched
        && studio.ticks.is_multiple_of(periodic)
    {
        let ctl_dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &studio.vm_name);
        if let Some(started) = crate::adopted_vm_started_at(&ctl_dir) {
            studio.vm_launched = true;
            studio.vm_started_at = Some(started);
            studio.vm_launch_error = None;
            studio.suspended = None;
            studio.push_log("Adopted the already-running VM");
            tasks.push(crate::start_bridge(studio));
        }
    }
    Task::batch(tasks)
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
        SetupStep::Configure if studio.vm_created => {
            task = prepare_installer_task(studio);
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
                    studio
                        .toasts
                        .push("VM not created", Some(error), ToastKind::Error);
                    return Task::none();
                }
            };
            studio.pending_action = Some(Job::start(ActionKind::Vm));
            studio.toasts.busy(
                "Creating VM",
                Some(format!("Writing {} and its OpenCore image", job.name)),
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

/// Host checks, fixes and their help.
fn on_doctor(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::RunDoctor => {
            if studio.doctor_busy {
                return Task::none();
            }
            // Fresh checks are not re-run: the Doctor runs on launch and after
            // each applied fix, so opening the page again must not probe the
            // host a second time while nothing changed.
            if let Some(ran_at) = studio.doctor_ran_at
                && ran_at.elapsed().as_secs() < DOCTOR_FRESH_SECS
                && studio.preflight.is_some()
            {
                studio.status = Notice::info("Host checks are fresh; no need to re-run.");
                return Task::none();
            }
            run_doctor(studio)
        }
        Message::DoctorFinished(result) => {
            finish_doctor(studio, result);
            // "Fix all" queue: keep applying quick fixes while any remain.
            if studio.fix_all_pending {
                return apply_next_quick_fix(studio);
            }
            Task::none()
        }
        Message::AckWarnings(value) => {
            studio.warning_signature = value
                .then(|| studio.preflight.as_ref().and_then(crate::warning_signature))
                .flatten();
            Task::none()
        }
        Message::ApplyHostFix(index) => {
            let Some(fix) = studio.host_fixes.get(index).cloned() else {
                return Task::none();
            };
            studio.fix_busy = true;
            studio.status = Notice::info(format!("Applying {}...", fix.title));
            apply_fix_task(fix)
        }
        Message::ApplyAllFixes => {
            if studio.fix_busy {
                return Task::none();
            }
            let quick_count = studio
                .host_fixes
                .iter()
                .filter(|fix| !fix.done && !fix.restart)
                .count();
            if quick_count == 0 {
                let has_restart = studio.host_fixes.iter().any(|fix| !fix.done && fix.restart);
                studio.status = Notice::info(if has_restart {
                    "All quick fixes are applied; restart-required changes stay manual."
                } else {
                    "No quick fixes are pending."
                });
                return Task::none();
            }
            studio.fix_all_pending = true;
            apply_next_quick_fix(studio)
        }
        Message::FixApplied {
            label,
            result,
            restart,
        } => {
            studio.fix_busy = false;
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
                        studio.fix_all_pending = false;
                        studio.restart_pending = true;
                        studio.restart_confirm = false;
                        studio
                            .logs
                            .push("a restart is required for the new setting");
                    }
                    if let Some(fix) = studio.host_fixes.iter_mut().find(|fix| fix.title == label) {
                        fix.done = true;
                    }
                }
                Err(error) => {
                    // A cancelled/dismissed prompt stops the queue: retrying
                    // every remaining fix automatically would spam UAC.
                    studio.fix_all_pending = false;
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
            studio.modal = Some(Modal::FixHelp {
                help: help_for(code),
            });
            Task::none()
        }
        Message::CloseFixHelp => {
            studio.modal = None;
            Task::none()
        }
        Message::RestartHost => {
            if !studio.restart_pending && !studio.whpx_pending_reboot {
                studio.status = Notice::info("No restart is pending.");
            } else if !studio.restart_confirm {
                studio.restart_confirm = true;
                studio.status = Notice::warning("Click Restart PC again to confirm the restart.");
            } else {
                match host_setup::restart_host(HostOs::current()) {
                    Ok(()) => {
                        studio.status = Notice::info("Restart requested. The PC will reboot.");
                    }
                    Err(error) => studio.status = Notice::error(error),
                }
                studio.restart_pending = false;
                studio.restart_confirm = false;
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
        .host_fixes
        .iter()
        .find(|fix| !fix.done && !fix.restart)
        .cloned()
    else {
        studio.fix_all_pending = false;
        studio.status = Notice::success("All quick fixes applied.");
        return Task::none();
    };
    studio.fix_busy = true;
    studio.status = Notice::info(format!(
        "Applying {} — your OS will ask for administrator rights.",
        fix.title
    ));
    apply_fix_task(fix)
}

/// Engine catalog, channel and release links.
fn on_catalog(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::RefreshCatalog => {
            studio.pending_action = Some(Job::start(ActionKind::Catalog));
            studio.status = Notice::info("Downloading the engine catalog from GitHub...");
            studio.toasts.busy(
                "Refreshing engines",
                Some(String::from("Downloading the release index")),
            );
            let root = studio.portable_root.clone();
            let channel = studio.channel;
            Task::perform(
                async move {
                    match tokio::task::spawn_blocking(move || catalog::fetch(&root, channel)).await
                    {
                        Ok(result) => result,
                        Err(error) => Err(format!("catalog task failed: {error}")),
                    }
                },
                Message::CatalogFetched,
            )
        }
        Message::CatalogFetched(result) => {
            let outcome = ActionResult::of(&result);
            apply_catalog(studio, result);
            finish_action(studio, ActionKind::Catalog, outcome);
            Task::none()
        }
        Message::SelectEngine(index) => {
            if let Some(engine) = studio.engines.get(index) {
                studio.selected_engine = Some(index);
                studio.install_failed = false;
                // Re-running setup keeps the previous session's active build;
                // selecting an already unpacked one must not ask to download it.
                if engine_is_installed(&studio.portable_root, engine) {
                    studio.installed_engine_id = Some(engine.engine_id.clone());
                }
                studio.status = Notice::success(format!("Selected engine {}", engine.engine_id));
                studio
                    .logs
                    .push(format!("selected engine {}", engine.engine_id));
            }
            Task::none()
        }
        Message::ApplyEngine => {
            if vm_is_running(studio) {
                studio.status = Notice::error("Stop the VM before changing its engine build.");
                return Task::none();
            }
            let Some(engine) = selected(studio).cloned() else {
                studio.status = Notice::error("Select an engine first.");
                return Task::none();
            };
            let config = match read_vm_config(&studio.portable_root, &studio.vm_name) {
                Ok(config) => config,
                Err(error) => {
                    studio.status = Notice::error(format!("No VM to update: {error}"));
                    return Task::none();
                }
            };
            studio.installed_engine_id = Some(engine.engine_id.clone());
            match provision_vm(&studio.portable_root, &engine.engine_id, &config) {
                Ok(()) => {
                    studio.status = Notice::success(format!("VM now uses {}", engine.engine_id));
                    studio
                        .logs
                        .push(format!("VM reprovisioned with {}", engine.engine_id));
                }
                Err(error) => studio.status = Notice::error(error.to_string()),
            }
            Task::none()
        }
        Message::Channel(channel) => {
            studio.channel = channel;
            studio.selected_engine = studio
                .engines
                .iter()
                .position(|engine| engine.channel == channel);
            studio.status = Notice::info(format!("Engine channel: {channel}"));
            Task::none()
        }
        Message::CopyEngineUrl => match selected(studio) {
            Some(engine) => clipboard::write(engine.url.clone()),
            None => {
                studio.status = Notice::error("Select an engine before copying its URL.");
                Task::none()
            }
        },
        Message::OpenRelease => {
            match selected(studio).and_then(catalog::release_url) {
                Some(url) => match open_url(&url) {
                    Ok(()) => {
                        studio.status = Notice::success(format!("Opened release page: {url}"));
                    }
                    Err(error) => {
                        studio.status = Notice::error(format!("Browser could not start: {error}"));
                    }
                },
                None => {
                    studio.status = Notice::error("This engine has no release page URL.");
                }
            }
            Task::none()
        }
        _ => Task::none(),
    }
}

/// Engine download and macOS installer preparation.
fn on_install(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::PrepareInstaller => prepare_installer_task(studio),
        Message::RetryInstaller => {
            let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
            for name in ["installer.img", "installer.img.part"] {
                let path = vm_dir.join(name);
                // A stale image would make the retry look like a no-op, so a
                // failed removal is reported instead of ignored.
                if let Err(error) = std::fs::remove_file(&path)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    studio.status =
                        Notice::error(format!("Could not remove the old installer: {error}"));
                    return Task::none();
                }
            }
            studio.vm_launched = false;
            studio.vm_started_at = None;
            studio.vm_liveness_misses = 0;
            studio.vm_launch_error = None;
            prepare_installer_task(studio)
        }
        Message::InstallerKind(kind) => {
            studio.installer_kind = kind;
            Task::none()
        }
        Message::InstallerPrepared(result) => {
            studio.toasts.clear_busy();
            match result {
                Ok(()) => {
                    studio.installer = InstallerState::Ready;
                    studio.pending_action = Some(Job::start(ActionKind::Launch));
                    studio.status = Notice::info("VM registered in reims-ctl; starting it...");
                    studio.toasts.busy(
                        "Starting VM",
                        Some(String::from("Registering and launching QEMU")),
                    );
                    start_vm_task(studio, true)
                }
                Err(error) => {
                    studio.installer = InstallerState::Failed(error.clone());
                    studio.status = Notice::error(format!("Installer failed: {error}"));
                    studio
                        .toasts
                        .push("Installer failed", Some(error.clone()), ToastKind::Error);
                    studio
                        .logs
                        .push(format!("installer preparation failed: {error}"));
                    Task::none()
                }
            }
        }
        Message::InstallEngine | Message::RetryInstall => start_install(studio),
        Message::CancelInstall => {
            if studio.installing {
                studio.install_cancel.store(true, Ordering::Relaxed);
                studio.status = Notice::warning("Cancelling the download...");
            }
            Task::none()
        }
        Message::EngineInstalled { engine_id, result } => {
            studio.installing = false;
            studio.install_cancel.store(false, Ordering::Relaxed);
            let outcome = ActionResult::of(&result);
            let ok = outcome == ActionResult::Succeeded;
            studio.install_failed = !ok;
            match result {
                Ok(()) => {
                    studio.installed_engine_id = Some(engine_id.clone());
                    studio.status = Notice::success("Engine downloaded, verified and installed.");
                    studio.push_log("engine installed");
                }
                Err(error) => {
                    studio.status = Notice::error(format!("Engine install failed: {error}"));
                    studio.push_log(format!("engine install failed: {error}"));
                }
            }
            let toast = finish_action(studio, ActionKind::Install, outcome);
            if ok {
                studio
                    .toasts
                    .retitle(toast, "Engine installed", Some(engine_id));
            } else {
                studio.toasts.retitle(toast, "Engine install failed", None);
            }
            Task::none()
        }
        _ => Task::none(),
    }
}

/// Begins a VM start: resumes a suspended VM instead, ignores a launch that
/// is already pending, and otherwise registers the launch job and busy toast
/// shared by a plain start and a confirmed installer boot.
fn begin_start_vm(studio: &mut Studio) -> Task<Message> {
    if studio.suspended.is_some() {
        return on_resume_vm(studio);
    }
    if studio
        .pending_action
        .as_ref()
        .is_some_and(|job| job.kind == ActionKind::Launch)
    {
        return Task::none();
    }
    studio.pending_action = Some(Job::start(ActionKind::Launch));
    studio.toasts.busy(
        "Starting VM",
        Some(String::from("Registering and launching QEMU")),
    );
    start_vm_task(studio, false)
}

/// VM lifecycle, snapshots and `reims-ctl` replies.
fn on_vm(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::VmCreated(result) => {
            studio.toasts.clear_busy();
            let toast = finish_action(studio, ActionKind::Vm, ActionResult::of(&result));
            match result {
                Ok((config, host_settings_error)) => {
                    studio.vm_config = Some(config.clone());
                    studio.push_log(format!(
                        "VM {} saved: {} MiB, {} vCPUs",
                        config.name, config.ram_mib, config.vcpus
                    ));
                    match host_settings_error {
                        None => {
                            studio.post_install_applied = true;
                            studio.push_log("host OpenCore settings applied automatically");
                        }
                        Some(error) => {
                            studio.push_log(format!("host OpenCore settings failed: {error}"));
                        }
                    }
                    studio.toasts.retitle(
                        toast,
                        "VM created",
                        Some(format!(
                            "{} · {} MiB, {} vCPUs",
                            config.name, config.ram_mib, config.vcpus
                        )),
                    );
                    // Stay on step Configure so the Recovery checklist is visible
                    // before the installer starts downloading.
                    studio.vm_created = true;
                    Task::none()
                }
                Err(error) => {
                    studio.status = Notice::error(format!("VM not created: {error}"));
                    studio.toasts.retitle(toast, "VM not created", Some(error));
                    Task::none()
                }
            }
        }
        Message::EjectInstaller => {
            if studio.suspended.is_some() {
                studio.status = Notice::error(
                    "Resume or discard the suspend state before ejecting the installer.",
                );
                return Task::none();
            }
            match apply_post_install(studio) {
                Ok(()) => {
                    studio.installer = crate::InstallerState::Idle;
                    studio.start_confirm_installer = false;
                    studio.status = Notice::success("Installer ejected for the next VM start.");
                    studio.push_log("installer ejected from the VM");
                }
                Err(error) => {
                    studio.status = Notice::error(format!("Could not eject installer: {error}"));
                }
            }
            Task::none()
        }
        Message::BuildCommand => {
            match render_command(studio) {
                Ok(command) => {
                    studio.status = Notice::success("QEMU command rendered; see logs.");
                    studio.push_log(command);
                }
                Err(error) => studio.status = Notice::error(format!("Command failed: {error}")),
            }
            Task::none()
        }
        Message::StartVm => {
            if dashboard::installer_boot_warning(studio) {
                studio.start_confirm_installer = true;
                return Task::none();
            }
            begin_start_vm(studio)
        }
        Message::ConfirmInstallerBoot => {
            studio.start_confirm_installer = false;
            begin_start_vm(studio)
        }
        Message::CancelStartConfirm => {
            studio.start_confirm_installer = false;
            Task::none()
        }
        Message::VmStarted(result) => {
            studio.toasts.clear_busy();
            let toast = finish_action(studio, ActionKind::Launch, ActionResult::of(&result));
            match result {
                Ok(config) => {
                    studio.toasts.retitle(toast, "VM started", None);
                    vm_started_effects(
                        studio,
                        &config,
                        "QEMU is running with the macOS installer attached.",
                    )
                }
                Err(error) => {
                    studio.vm_launched = false;
                    studio.vm_liveness_misses = 0;
                    studio.vm_launch_error = Some(error.clone());
                    studio.status = Notice::error(format!("VM did not start: {error}"));
                    studio
                        .toasts
                        .retitle(toast, "VM did not start", Some(error));
                    Task::none()
                }
            }
        }
        Message::StopVm => on_stop_vm(studio),
        Message::VmStatus => on_vm_status(studio),
        Message::SnapshotVm => on_snapshot_vm(studio),
        Message::ListSnapshots => list_snapshots_task(studio),
        Message::SnapshotsListed(result) => {
            match result {
                Ok(mut list) => {
                    list.snapshots.reverse();
                    studio.snapshots = Load::Ready(list);
                }
                Err(error) => {
                    studio.push_log(format!("snapshot list failed: {error}"));
                    studio.snapshots = Load::Failed(error);
                }
            }
            Task::none()
        }
        Message::AskRestoreSnapshot(name) => {
            studio.snapshot_confirm = Some(crate::SnapshotConfirm::Restore(name));
            Task::none()
        }
        Message::AskDeleteSnapshot(name) => {
            studio.snapshot_confirm = Some(crate::SnapshotConfirm::Delete(name));
            Task::none()
        }
        Message::CancelSnapshotConfirm => {
            studio.snapshot_confirm = None;
            Task::none()
        }
        Message::RestoreSnapshot(name) => on_snapshot_op(studio, SnapshotOp::Restore, name),
        Message::DeleteSnapshot(name) => on_snapshot_op(studio, SnapshotOp::Delete, name),
        Message::SuspendVm => on_suspend_vm(studio),
        Message::SuspendFinished(result) => {
            studio.suspend_busy = false;
            studio.toasts.clear_busy();
            match result {
                Ok(info) => {
                    stop_bridge(studio);
                    studio.vm_launched = false;
                    studio.vm_started_at = None;
                    studio.vm_liveness_misses = 0;
                    studio.vm_status = None;
                    studio.vm_metrics = None;
                    studio.screen_error = None;
                    let text = format!(
                        "VM suspended · {} saved",
                        crate::ui::format::bytes(info.vmstate_size)
                    );
                    studio.suspended = Some(info);
                    studio.status = Notice::success(text.clone());
                    studio.push_log(text);
                }
                Err(error) => {
                    let text = format!("Suspend failed: {error}");
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                }
            }
            Task::none()
        }
        Message::ResumeVm => on_resume_vm(studio),
        Message::ResumeFinished(result) => {
            studio.suspend_busy = false;
            studio.toasts.clear_busy();
            match result {
                Ok(()) => {
                    studio.suspended = None;
                    let config = load_vm_config(&studio.portable_root, &studio.vm_name)
                        .unwrap_or_else(|| VmConfig::new(studio.vm_name.clone()));
                    vm_started_effects(studio, &config, "VM resumed from its saved state")
                }
                Err(error) => {
                    studio.vm_launch_error = Some(error.clone());
                    let text = format!("Resume failed: {error}");
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                    Task::none()
                }
            }
        }
        Message::DiscardSuspend => on_discard_suspend(studio),
        Message::CompactDisk => on_compact_disk(studio),
        Message::CompactFinished(result) => {
            studio.snapshot_busy = false;
            studio.compacting = false;
            studio.toasts.clear_busy();
            match result {
                Ok(compacted) => {
                    let text = format!(
                        "Disk compacted: {} reclaimed ({} -> {})",
                        crate::ui::format::bytes(compacted.reclaimed_bytes),
                        crate::ui::format::bytes(compacted.before_bytes),
                        crate::ui::format::bytes(compacted.after_bytes),
                    );
                    studio.status = Notice::success(text.clone());
                    studio.push_log(text);
                    list_snapshots_task(studio)
                }
                Err(error) => {
                    let text = format!("Disk compaction failed: {error}");
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                    Task::none()
                }
            }
        }
        Message::SnapshotFinished { op, name, result } => {
            studio.snapshot_busy = false;
            studio.snapshot_confirm = None;
            studio.toasts.clear_busy();
            match result {
                Ok(summary) => {
                    if op == SnapshotOp::Create {
                        studio.snapshot_name.clear();
                    }
                    studio.status = Notice::success(summary.clone());
                    studio.push_log(summary);
                    list_snapshots_task(studio)
                }
                Err(error) => {
                    let text = format!("Snapshot {} failed: {error}", op.verb());
                    studio.status = Notice::error(text.clone());
                    studio.push_log(text);
                    let _ = name;
                    Task::none()
                }
            }
        }
        Message::VmCommandDone { kind, result } => on_vm_command_done(studio, kind, result),
        Message::CreateArmVm => on_create_arm_vm(studio),
        _ => Task::none(),
    }
}

/// Credentials of the in-process bridge for the current VM.
fn bridge_credentials(studio: &Studio) -> Option<(u16, String)> {
    let port = studio.bridge_port.trim().parse::<u16>().ok()?;
    // Must be the same file `start_bridge` reads. reims-ctl keeps its own copy
    // of the VM config under `reims-ctl/vms`, but the bridge token lives in the
    // portable VM folder; reading the wrong copy produced a 401 on every sync.
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
    let token = std::fs::read_to_string(vm_dir.join("bridge.token"))
        .unwrap_or_else(|_| studio.bridge_token.clone());
    Some((port, token.trim().to_owned()))
}

/// One loopback health probe; a closed port means the bridge is not serving.
fn bridge_health_task(port: u16) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                std::net::TcpStream::connect_timeout(
                    &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                    std::time::Duration::from_millis(400),
                )
                .is_ok()
            })
            .await
            .unwrap_or(false)
        },
        Message::BridgeHealth,
    )
}

/// Guest bridge lifecycle and clipboard sync in both directions.
///
/// A tick drives one read at a time, so a value that was just pushed cannot be
/// pulled back and written to the clipboard again. This is the same loop-guard
/// the guest agent uses with its `last` value.
fn on_bridge(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::BridgeExited(Ok(())) => {
            studio.bridge_stop = None;
            studio.bridge_healthy = false;
            studio.clipboard_pending = false;
            studio.push_log("guest bridge service stopped");
            Task::none()
        }
        Message::BridgeExited(Err(error)) => {
            studio.bridge_stop = None;
            studio.bridge_healthy = false;
            studio.clipboard_pending = false;
            studio.status = Notice::warning(format!("Guest bridge failed: {error}"));
            studio.push_log(format!("guest bridge failed: {error}"));
            Task::none()
        }
        Message::BridgeHealth(healthy) => {
            studio.bridge_health_pending = false;
            studio.bridge_healthy = healthy;
            Task::none()
        }
        Message::HostClipboardRead(text) => {
            let Some((port, token)) = bridge_credentials(studio) else {
                studio.clipboard_pending = false;
                return Task::none();
            };
            let changed = text.as_deref().is_some_and(|value| {
                !value.is_empty()
                    && value != studio.clipboard_local
                    && value != studio.clipboard_remote
            });
            if let Some(value) = text.filter(|_| changed) {
                studio.clipboard_local = value.clone();
                studio.clipboard_remote = value.clone();
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || post_clipboard(port, &token, &value))
                            .await
                            .unwrap_or_else(|error| Err(format!("clipboard task failed: {error}")))
                    },
                    Message::ClipboardPosted,
                )
            } else {
                guest_clipboard_task(port, token)
            }
        }
        Message::ClipboardPosted(result) => {
            match result {
                Ok(()) => studio.push_log("host clipboard pushed to the guest"),
                Err(error) => studio.push_log(format!("clipboard push failed: {error}")),
            }
            let Some((port, token)) = bridge_credentials(studio) else {
                studio.clipboard_pending = false;
                return Task::none();
            };
            guest_clipboard_task(port, token)
        }
        Message::GuestClipboardRead(result) => {
            studio.clipboard_pending = false;
            let Ok(text) = result else {
                return Task::none();
            };
            if text.is_empty() || text == studio.clipboard_remote || text == studio.clipboard_local
            {
                return Task::none();
            }
            studio.push_log(format!(
                "applied {} clipboard bytes from the guest",
                text.len()
            ));
            studio.clipboard_remote = text.clone();
            studio.clipboard_local = text.clone();
            clipboard::write::<()>(text).map(|_| Message::ClipboardWritten)
        }
        Message::ClipboardWritten => Task::none(),
        Message::FileDropped(path) => {
            let share = studio.portable_root.join("share");
            Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || crate::copy_dropped_file(&path, &share))
                        .await
                        .unwrap_or_else(|error| Err(format!("drop task failed: {error}")))
                },
                Message::FilesDropped,
            )
        }
        Message::FilesDropped(result) => {
            match result {
                Ok(summary) => {
                    studio.status = Notice::success(summary.clone());
                    studio.push_log(summary);
                }
                Err(error) => {
                    studio.status =
                        Notice::error(format!("Could not copy the dropped file: {error}"));
                    studio.push_log(format!("drop copy failed: {error}"));
                }
            }
            Task::none()
        }
        _ => Task::none(),
    }
}

/// Applies host-side CPU tuning to the freshly started QEMU process: safe
/// affinity (P-cores when there is headroom, P+E otherwise), EcoQoS opt-out
/// and memory priority 5. Runs off the UI thread; failures land in the log.
fn vm_tuning_task(studio: &Studio) -> Task<Message> {
    let vcpus = studio.vcpus.trim().parse::<usize>().unwrap_or(1);
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let Some(pid) = reims_platform::find_qemu_pid() else {
                    return Err(String::from(
                        "QEMU process not found yet; host tuning skipped",
                    ));
                };
                reims_platform::tune_qemu_process(pid, vcpus)
            })
            .await
            .unwrap_or_else(|error| Err(format!("tuning task failed: {error}")))
        },
        Message::VmTuningDone,
    )
}

/// `reims-ctl stop` on a worker thread.
fn on_stop_vm(studio: &mut Studio) -> Task<Message> {
    let client = CtlClient::at(
        studio.portable_root.clone(),
        studio.installed_engine_id.clone().unwrap_or_default(),
    );
    let name = studio.vm_name.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || client.stop(&name)).await {
                Ok(result) => result,
                Err(error) => Err(AppError::Task(error.to_string())),
            }
        },
        |result| Message::VmCommandDone {
            kind: CtlReplyKind::Stop,
            result: result.map_err(|error| error.to_string()),
        },
    )
}

/// `reims-ctl show` on a worker thread.
fn on_vm_status(studio: &mut Studio) -> Task<Message> {
    let client = CtlClient::at(
        studio.portable_root.clone(),
        studio.installed_engine_id.clone().unwrap_or_default(),
    );
    let name = studio.vm_name.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || client.show(&name)).await {
                Ok(result) => result,
                Err(error) => Err(AppError::Task(error.to_string())),
            }
        },
        |result| Message::VmCommandDone {
            kind: CtlReplyKind::Status,
            result: result.map_err(|error| error.to_string()),
        },
    )
}

/// Resolves the bundled `qemu-img` and the VM disk for snapshot work.
fn snapshot_paths(studio: &Studio) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let engine_id = studio
        .installed_engine_id
        .clone()
        .or_else(|| selected(studio).map(|engine| engine.engine_id.clone()))?;
    let img = tool(&studio.portable_root, &engine_id, Tool::QemuImg);
    let disk = studio
        .portable_root
        .join("vms")
        .join(&studio.vm_name)
        .join("disk.qcow2");
    Some((img, disk))
}

/// Lists disk snapshots on a worker thread; also used for the boot-time load.
pub(crate) fn list_snapshots_task(studio: &mut Studio) -> Task<Message> {
    if studio.snapshot_busy || studio.snapshots.is_busy() {
        return Task::none();
    }
    studio.snapshots = Load::loading();
    let Some((img, disk)) = snapshot_paths(studio) else {
        let error = String::from("No engine selected for snapshots.");
        studio.snapshots = Load::Failed(error.clone());
        return Task::perform(async move { Err(error) }, Message::SnapshotsListed);
    };
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || list_snapshots(&img, &disk)).await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(format!("snapshot list task failed: {error}")),
            }
        },
        Message::SnapshotsListed,
    )
}

/// Creates a timestamped snapshot of the stopped VM.
fn on_snapshot_vm(studio: &mut Studio) -> Task<Message> {
    let draft = studio.snapshot_name.trim();
    let tag = if draft.is_empty() {
        format!(
            "studio-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
        )
    } else {
        draft.to_owned()
    };
    on_snapshot_op(studio, SnapshotOp::Create, tag)
}

/// Runs one snapshot operation for the stopped VM, on a worker thread.
fn on_snapshot_op(studio: &mut Studio, op: SnapshotOp, name: String) -> Task<Message> {
    if studio.suspended.is_some() {
        studio.status =
            Notice::error("Resume or discard the suspend state before changing snapshots.");
        return Task::none();
    }
    if vm_is_running(studio) {
        studio.status = Notice::error("Stop the VM before changing snapshots.");
        return Task::none();
    }
    if studio.snapshot_busy {
        return Task::none();
    }
    let name = match validate_snapshot_name(&name) {
        Ok(name) => name,
        Err(error) => {
            studio.status = Notice::error(error);
            return Task::none();
        }
    };
    let Some((img, disk)) = snapshot_paths(studio) else {
        studio.status = Notice::error("No engine selected for snapshots.");
        return Task::none();
    };
    studio.snapshot_busy = true;
    studio.snapshot_confirm = None;
    studio.toasts.busy(op.working(), Some(name.clone()));
    let reply_name = name.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || run_snapshot_op(&img, &disk, op, &name)).await
            {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(format!("snapshot task failed: {error}")),
            }
        },
        move |result| Message::SnapshotFinished {
            op,
            name: reply_name.clone(),
            result,
        },
    )
}

/// Marks a started or resumed VM running and starts its bridge and tuning.
fn vm_started_effects(studio: &mut Studio, config: &VmConfig, message: &str) -> Task<Message> {
    studio.vm_config = Some(config.clone());
    studio.vm_launched = true;
    studio.vm_started_at = Some(std::time::Instant::now());
    studio.vm_liveness_misses = 0;
    studio.vm_launch_error = None;
    studio.status = Notice::success(String::from(message));
    studio.push_log(String::from(message));
    let bridge = start_bridge(studio);
    Task::batch([bridge, vm_tuning_task(studio)])
}

/// Suspends the running VM to disk over QMP, on a worker thread.
fn on_suspend_vm(studio: &mut Studio) -> Task<Message> {
    if !studio.vm_launched || studio.suspend_busy || studio.suspended.is_some() {
        return Task::none();
    }
    if !studio.suspend_supported {
        studio.status = Notice::error(
            "This engine build cannot suspend the guest: it does not advertise the vm-suspend capability.",
        );
        return Task::none();
    }
    let dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &studio.vm_name);
    let ram_bytes = studio
        .ram
        .trim()
        .parse::<u64>()
        .unwrap_or(0)
        .saturating_mul(1024 * 1024);
    if let Some(free) = reims_platform::free_bytes_at(&dir) {
        let need = ram_bytes.saturating_add(1024 * 1024 * 1024);
        if free < need {
            studio.status = Notice::error(format!(
                "Not enough free space to suspend: need about {} free, only {} available.",
                crate::ui::format::bytes(need),
                crate::ui::format::bytes(free)
            ));
            return Task::none();
        }
    }
    let expected = crate::suspend_expectation(studio);
    let socket = vm_qmp_socket(studio);
    studio.suspend_busy = true;
    studio.suspend_progress.store(0, Ordering::Relaxed);
    let progress = studio.suspend_progress.clone();
    studio.toasts.busy(
        "Suspending VM",
        Some(String::from("Saving guest state to disk")),
    );
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                crate::suspend::suspend_to_file(&socket, &dir, &expected, &progress)
            })
            .await
            {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(format!("suspend task failed: {error}")),
            }
        },
        Message::SuspendFinished,
    )
}

/// Resumes a suspended VM on a worker thread.
fn on_resume_vm(studio: &mut Studio) -> Task<Message> {
    if studio.vm_launched || studio.suspend_busy || studio.suspended.is_none() {
        return Task::none();
    }
    let Some(engine_id) = studio
        .installed_engine_id
        .clone()
        .or_else(|| selected(studio).map(|engine| engine.engine_id.clone()))
    else {
        studio.status = Notice::error("No engine selected to resume the VM.");
        return Task::none();
    };
    let job = crate::VmResumeJob {
        root: studio.portable_root.clone(),
        name: studio.vm_name.clone(),
        engine_id,
        expected: crate::suspend_expectation(studio),
        progress: studio.suspend_progress.clone(),
    };
    studio.suspend_busy = true;
    studio.suspend_progress.store(0, Ordering::Relaxed);
    studio.toasts.busy(
        "Resuming VM",
        Some(String::from("Restoring saved guest state")),
    );
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || crate::resume_vm_sync(&job)).await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(format!("resume task failed: {error}")),
            }
        },
        Message::ResumeFinished,
    )
}

/// Deletes a suspended VM's saved state without resuming it.
fn on_discard_suspend(studio: &mut Studio) -> Task<Message> {
    if studio.vm_launched || studio.suspend_busy {
        return Task::none();
    }
    let dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &studio.vm_name);
    match crate::suspend::remove_suspend_state(&dir) {
        Ok(()) => {
            studio.suspended = None;
            studio.vm_launch_error = None;
            studio.status = Notice::success("Suspend state discarded.");
            studio.push_log("suspend state discarded");
        }
        Err(error) => {
            studio.status = Notice::error(format!("Could not discard suspend state: {error}"));
            studio.push_log(format!("discard suspend failed: {error}"));
        }
    }
    Task::none()
}

/// Compacts the stopped VM's disk on a worker thread.
fn on_compact_disk(studio: &mut Studio) -> Task<Message> {
    if studio.suspended.is_some() {
        studio.status =
            Notice::error("Resume or discard the suspend state before compacting the disk.");
        return Task::none();
    }
    if vm_is_running(studio) {
        studio.status = Notice::error("Stop the VM before compacting its disk.");
        return Task::none();
    }
    if studio.snapshot_busy {
        return Task::none();
    }
    let Some((img, disk)) = snapshot_paths(studio) else {
        studio.status = Notice::error("No engine selected for disk compaction.");
        return Task::none();
    };
    studio.snapshot_busy = true;
    studio.compacting = true;
    studio.compact_progress.store(0, Ordering::Relaxed);
    let progress = studio.compact_progress.clone();
    studio.toasts.busy(
        "Compacting disk",
        Some(String::from("Rebuilding disk.qcow2 without deleted blocks")),
    );
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                crate::disk::compact_disk(&img, &disk, &progress)
            })
            .await
            {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(format!("compaction task failed: {error}")),
            }
        },
        Message::CompactFinished,
    )
}

/// Reports a finished `reims-ctl` or snapshot command.
fn on_vm_command_done(
    studio: &mut Studio,
    kind: CtlReplyKind,
    result: Result<String, String>,
) -> Task<Message> {
    if kind == CtlReplyKind::ArmCreate {
        return match result {
            Ok(output) => {
                studio.status = Notice::success("arm64 VM created; see logs for its status.");
                studio.push_log(format!("reims-ctl: {output}"));
                Task::none()
            }
            Err(error) => {
                studio.status = Notice::error(error);
                Task::none()
            }
        };
    }
    match result {
        Ok(reply) => {
            if kind == CtlReplyKind::Status {
                studio.vm_status = Some(reply.clone());
            }
            if kind == CtlReplyKind::Stop {
                stop_bridge(studio);
                studio.vm_launched = false;
                studio.vm_started_at = None;
                studio.vm_liveness_misses = 0;
                studio.vm_status = None;
                studio.vm_metrics = None;
                // The last frame stays visible; a QMP error from the shutdown
                // is not a preview failure and must not be shown as one.
                studio.screen_error = None;
            }
            studio.notify(Tone::Success, format!("{}: {reply}", kind.success_label()));
        }
        Err(error) => {
            studio.notify(Tone::Error, format!("{} failed: {error}", kind.label()));
        }
    }
    Task::none()
}

/// Creates the arm64 VM with the bundled `reims-ctl` (Linux only).
fn on_create_arm_vm(studio: &mut Studio) -> Task<Message> {
    if !cfg!(target_os = "linux") {
        studio.status = Notice::error("arm64 VMs need an arm64 Mac or a Linux host.");
        return Task::none();
    }
    let Some(engine_id) = studio
        .installed_engine_id
        .clone()
        .or_else(|| selected(studio).map(|engine| engine.engine_id.clone()))
    else {
        studio.status = Notice::error("Install an engine first.");
        return Task::none();
    };
    let dir = engine_dir(&studio.portable_root, &engine_id).join("bin");
    let ctl = dir.join("reims-ctl");
    let util = dir.join("reims-util");
    if !ctl.is_file() {
        studio.status = Notice::error("This engine bundle has no reims-ctl for arm64 VMs.");
        return Task::none();
    }
    let root = studio.portable_root.clone();
    let name = format!("{}-arm64", studio.vm_name);
    studio.status = Notice::info("Creating the arm64 VM with reims-ctl...");
    let client = CtlClient::at(root.clone(), engine_id);
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || client.create_arm(&name, &util, &root)).await
            {
                Ok(result) => result,
                Err(error) => Err(AppError::Task(format!("arm64 task failed: {error}"))),
            }
        },
        |result| Message::VmCommandDone {
            kind: CtlReplyKind::ArmCreate,
            result: result.map_err(|error| error.to_string()),
        },
    )
}

/// Settings form edits and persistence.
/// Cached telemetry: host samples and read-only screen captures.
fn on_telemetry(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::MetricsFetched(metrics) => {
            studio.metrics_busy = false;
            studio.host_metrics = Some(metrics);
            Task::none()
        }
        Message::VmMetricsFetched(metrics) => {
            studio.vm_procs_busy = false;
            studio.vm_metrics = metrics;
            Task::none()
        }
        Message::VmTuningDone(result) => {
            match result {
                Ok(text) => studio.push_log(&text),
                Err(error) => studio.push_log(format!("host tuning failed: {error}")),
            }
            Task::none()
        }
        Message::ScreenCaptured(Ok(frame)) => {
            studio.screen_busy = false;
            studio.screen_error = None;
            if frame.blank {
                studio.push_log("screen dump was blank; the last preview frame is kept");
            } else {
                studio.preview = Some(frame);
            }
            Task::none()
        }
        Message::ScreenCaptured(Err(error)) => {
            studio.screen_busy = false;
            studio.screen_error = Some(error);
            Task::none()
        }
        _ => Task::none(),
    }
}

fn on_form(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::Edit(field, value) => {
            apply_edit(studio, field, value);
            Task::none()
        }
        Message::SaveSettings => {
            match save_settings(studio) {
                Ok(()) => {
                    studio.status = Notice::success("Settings saved to settings.toml.");
                    studio.push_log("settings saved");
                    studio
                        .toasts
                        .push("Settings saved", None, ToastKind::Success);
                }
                Err(error) => {
                    studio.status = Notice::error(format!("Settings not saved: {error}"));
                    studio.toasts.push(
                        "Settings not saved",
                        Some(error.to_string()),
                        ToastKind::Error,
                    );
                }
            }
            Task::none()
        }
        _ => Task::none(),
    }
}

#[cfg(test)]
mod reducer {
    //! Reducer tests: one message in, observable state (and files) out.

    use super::*;
    use crate::app_flow::boot_with_root;
    use crate::host_setup::HostFix;
    use crate::{
        Channel, Diagnosis, Field, Finding, InstallerKind, Level, PreflightReport, VmConfig,
        fsutil, load_toml,
    };
    use shadcn_iced::prelude::Mode;

    #[test]
    fn bridge_credentials_use_the_portable_vm_token() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let vm_dir = directory.path().join("vms").join(&studio.vm_name);
        std::fs::create_dir_all(&vm_dir).expect("create vm dir");
        std::fs::write(vm_dir.join("bridge.token"), "portable-token").expect("token");
        // A stale reims-ctl copy must not win: the bridge is started with the
        // token from the portable VM folder.
        let ctl_dir = crate::actions::ctl::ctl_vm_dir(directory.path(), &studio.vm_name);
        std::fs::create_dir_all(&ctl_dir).expect("create ctl dir");
        std::fs::write(ctl_dir.join("bridge.token"), "ctl-token").expect("ctl token");
        studio.bridge_token = String::from("generated-token");
        let (_, token) = bridge_credentials(&studio).expect("credentials");
        assert_eq!(token, "portable-token");
    }

    #[test]
    fn cancel_install_sets_flag() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let _ = update(&mut studio, Message::CancelInstall);
        assert!(
            !studio.install_cancel.load(Ordering::Relaxed),
            "nothing is installing, so nothing is cancelled"
        );

        studio.installing = true;
        let _ = update(&mut studio, Message::CancelInstall);
        assert!(studio.install_cancel.load(Ordering::Relaxed));
        assert_eq!(studio.status.tone, Tone::Warning);
        assert!(
            studio.status.text.contains("Cancelling"),
            "{}",
            studio.status.text
        );
    }

    #[test]
    fn doctor_finished_records_signature() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        studio.stage = Stage::Setup(SetupStep::Doctor);
        studio.warning_signature = Some(String::from("stale signature"));
        let report = PreflightReport {
            findings: vec![Finding {
                code: "gpu",
                level: Level::Warning,
                message: String::from("no ICD answered"),
            }],
            disable_video_decode: false,
            allow_wgpu: false,
            gpu_selection: reims_platform::GpuSelection::Default,
        };
        let signature = crate::warning_signature(&report).expect("advisory signature");

        let diagnosis = Diagnosis {
            report: report.clone(),
            gpus: Vec::new(),
            auto_gpu: None,
            gpu_probe_ok: true,
            fixes: Vec::new(),
            whpx_pending_reboot: true,
            available_memory_mib: 6144,
            logical_cpus: 8,
            physical_cpus: 4,
            screen_resolution: Some((1920, 1080)),
        };
        let _ = update(&mut studio, Message::DoctorFinished(Ok(diagnosis)));

        assert_eq!(studio.preflight.as_ref(), Some(&report));
        assert_eq!(
            studio.warning_signature, None,
            "a fresh report must be acknowledged again"
        );
        assert_eq!(studio.host_available_mib, Some(6144));
        assert!(studio.whpx_pending_reboot);
        assert!(studio.gpu_probe_ok);
        assert_eq!(
            studio.last_action.as_ref().map(|action| action.kind),
            Some(ActionKind::Doctor)
        );
        assert!(studio.last_action.as_ref().is_some_and(|action| action.ok));
        assert!(
            !can_continue(&studio, SetupStep::Doctor).0,
            "the new advisory is not acknowledged yet"
        );

        let _ = update(&mut studio, Message::AckWarnings(true));
        assert_eq!(studio.warning_signature, Some(signature));
        assert!(can_continue(&studio, SetupStep::Doctor).0);

        let _ = update(
            &mut studio,
            Message::DoctorFinished(Err(String::from("probe failed"))),
        );
        assert!(studio.preflight.is_none());
        assert_eq!(studio.status.tone, Tone::Error);
        assert!(studio.last_action.as_ref().is_some_and(|action| !action.ok));
    }

    #[test]
    fn eject_installer_rewrites_vm_toml() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let mut studio = boot_with_root(root);
        let vm_dir = root.join("vms").join(&studio.vm_name);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let path = vm_dir.join("vm.toml");
        let config = VmConfig::new(studio.vm_name.clone());
        assert!(config.installer_attached);
        fsutil::write_toml(&path, &config).expect("vm.toml");
        studio.vm_config = None;
        studio.installer_kind = InstallerKind::Online;

        let _ = update(&mut studio, Message::EjectInstaller);

        assert_eq!(studio.status.tone, Tone::Success);
        let saved: VmConfig = load_toml(&path).expect("rewritten vm.toml");
        assert!(!saved.installer_attached);
        assert_eq!(saved.scan_policy, crate::constants::SCAN_POLICY);
        assert!(
            studio
                .vm_config
                .as_ref()
                .is_some_and(|config| !config.installer_attached),
            "the cached config follows the file"
        );
    }

    #[test]
    fn fix_applied_marks_fix_and_reruns() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        studio.host_fixes = vec![HostFix {
            code: "whpx",
            title: String::from("Enable WHPX"),
            detail: String::from("detail"),
            command: String::from("command"),
            done: false,
            restart: false,
        }];
        let _ = update(
            &mut studio,
            Message::FixApplied {
                label: String::from("Enable WHPX"),
                result: Ok(String::from("feature enabled")),
                restart: false,
            },
        );
        assert!(studio.host_fixes[0].done, "the fix is recorded");
        assert!(!studio.fix_busy);
        assert_eq!(
            studio.pending_action.as_ref().map(|job| job.kind),
            Some(ActionKind::Doctor),
            "a fix that needs no restart re-runs the host checks"
        );
        assert!(
            studio.status.text.contains("Checking this PC"),
            "{}",
            studio.status.text
        );

        let mut studio = boot_with_root(directory.path());
        studio.host_fixes = vec![HostFix {
            code: "whpx",
            title: String::from("Enable WHPX"),
            detail: String::from("detail"),
            command: String::from("command"),
            done: false,
            restart: true,
        }];
        let _ = update(
            &mut studio,
            Message::FixApplied {
                label: String::from("Enable WHPX"),
                result: Ok(String::new()),
                restart: true,
            },
        );
        assert!(studio.host_fixes[0].done);
        assert!(studio.restart_pending);
        assert!(!studio.restart_confirm);
        assert!(
            studio.pending_action.is_none(),
            "a fix that needs a restart is not re-checked yet"
        );
        assert!(studio.logs.page(0, 64).contains("restart"));
    }

    #[test]
    fn set_theme_saves_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let _ = update(&mut studio, Message::SetTheme(Mode::Light));
        assert_eq!(studio.mode, Mode::Light);
        assert_eq!(crate::ui::load_ui_prefs(directory.path()).mode, Mode::Light);
        let raw = std::fs::read_to_string(directory.path().join("ui_settings.toml"))
            .expect("ui_settings.toml");
        assert_eq!(
            raw,
            "theme = \"light\"\nbase = \"zinc\"\naccent = \"blue\"\nradius = \"default\"\nautoupdate = true\ntray_minimize = true\n"
        );
        assert_eq!(studio.status.tone, Tone::Success);

        let _ = update(
            &mut studio,
            Message::SetUiBase(shadcn_iced::theme::BaseColor::Mauve),
        );
        assert_eq!(studio.ui_base, shadcn_iced::theme::BaseColor::Mauve);
        let prefs = crate::ui::load_ui_prefs(directory.path());
        assert_eq!(prefs.base, shadcn_iced::theme::BaseColor::Mauve);
        assert_eq!(prefs.mode, Mode::Light);

        let _ = update(&mut studio, Message::CycleUiAccent);
        assert_ne!(studio.ui_accent, Some(shadcn_iced::theme::Accent::Blue));

        let _ = update(
            &mut studio,
            Message::SetUiRadius(shadcn_iced::theme::Radius::Large),
        );
        assert_eq!(studio.ui_radius, shadcn_iced::theme::Radius::Large);
        assert_eq!(
            crate::ui::load_ui_prefs(directory.path()).radius,
            shadcn_iced::theme::Radius::Large
        );

        let _ = update(&mut studio, Message::SetThemeSystem);
        assert!(studio.ui_follow_system);
        assert_eq!(studio.mode, crate::ui::detect_system_mode());
        let raw = std::fs::read_to_string(directory.path().join("ui_settings.toml"))
            .expect("ui_settings.toml");
        assert!(
            !raw.contains("theme ="),
            "following the system stores no theme choice: {raw}"
        );
        assert!(crate::ui::load_ui_prefs(directory.path()).follow_system);
    }

    fn update_candidate(version: &str) -> crate::update_check::UpdateCandidate {
        crate::update_check::UpdateCandidate {
            version: version.to_owned(),
            asset_name: String::from("reims-studio-windows-x64.exe"),
            asset_url: String::from("https://example.invalid/update.exe"),
            asset_size: 42,
            checksum_url: Some(String::from("https://example.invalid/SHA256SUMS")),
        }
    }

    #[test]
    fn update_check_offers_a_collapsed_pill_and_dismiss_suppresses_that_version() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());

        let _ = update(
            &mut studio,
            Message::UpdateCheckFinished(Ok(Some(update_candidate("9.9.9")))),
        );
        assert!(matches!(studio.update_state, UpdateState::Available { .. }));
        assert!(!studio.update_card_open, "a fresh update starts collapsed");
        assert_eq!(studio.update_state.version(), Some("9.9.9"));

        let _ = update(&mut studio, Message::ToggleUpdateCard);
        assert!(studio.update_card_open);

        let _ = update(&mut studio, Message::DismissUpdate);
        assert_eq!(studio.update_state, UpdateState::Idle);
        assert_eq!(studio.update_dismissed_version.as_deref(), Some("9.9.9"));
        assert!(studio.update_candidate.is_none());
        assert!(!studio.update_card_open);

        // The same version stays suppressed; only a newer one re-offers.
        let _ = update(
            &mut studio,
            Message::UpdateCheckFinished(Ok(Some(update_candidate("9.9.9")))),
        );
        assert_eq!(studio.update_state, UpdateState::Idle);
        let _ = update(
            &mut studio,
            Message::UpdateCheckFinished(Ok(Some(update_candidate("10.0.0")))),
        );
        assert!(matches!(studio.update_state, UpdateState::Available { .. }));
        assert_eq!(studio.update_state.version(), Some("10.0.0"));
    }

    #[test]
    fn failed_update_download_keeps_the_retry_candidate() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let candidate = update_candidate("1.0.0");
        studio.update_candidate = Some(candidate.clone());
        studio.update_state = UpdateState::Downloading {
            candidate: candidate.clone(),
        };
        studio.update_card_open = true;

        let _ = update(
            &mut studio,
            Message::UpdateDownloadFinished(Err(String::from("network down"))),
        );
        assert_eq!(
            studio.update_state,
            UpdateState::Failed(String::from("network down"))
        );
        assert!(studio.update_card_open, "the failure stays visible");
        assert_eq!(
            studio
                .update_candidate
                .as_ref()
                .map(|seen| seen.version.as_str()),
            Some("1.0.0")
        );

        // Retry starts a fresh download from the kept candidate.
        let _ = update(&mut studio, Message::DownloadUpdate);
        assert!(matches!(
            studio.update_state,
            UpdateState::Downloading { .. }
        ));
    }

    #[test]
    fn cancelled_update_download_returns_to_available() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let candidate = update_candidate("1.0.0");
        studio.update_candidate = Some(candidate.clone());
        studio.update_state = UpdateState::Downloading { candidate };
        studio.update_downloaded.store(10, Ordering::Relaxed);

        let _ = update(
            &mut studio,
            Message::UpdateDownloadFinished(Err(crate::update_check::CANCELLED_MESSAGE.to_owned())),
        );
        assert!(matches!(studio.update_state, UpdateState::Available { .. }));
        assert_eq!(studio.update_downloaded.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn cancel_update_download_only_while_downloading() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        let _ = update(&mut studio, Message::CancelUpdateDownload);
        assert!(!studio.update_cancel.load(Ordering::Relaxed));

        studio.update_state = UpdateState::Downloading {
            candidate: update_candidate("1.0.0"),
        };
        let _ = update(&mut studio, Message::CancelUpdateDownload);
        assert!(studio.update_cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn set_autoupdate_persists_the_kill_switch() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        assert!(studio.update_autoupdate);

        let _ = update(&mut studio, Message::SetAutoUpdate(false));
        assert!(!studio.update_autoupdate);
        assert!(!crate::ui::load_ui_prefs(directory.path()).autoupdate);
        let raw = std::fs::read_to_string(directory.path().join("ui_settings.toml"))
            .expect("ui_settings.toml");
        assert!(raw.contains("autoupdate = false"), "{raw}");
        assert_eq!(crate::ui::load_ui_prefs(directory.path()).mode, studio.mode);

        let _ = update(&mut studio, Message::SetAutoUpdate(true));
        assert!(studio.update_autoupdate);
        assert!(crate::ui::load_ui_prefs(directory.path()).autoupdate);
        assert!(
            studio.update_last_check.is_none(),
            "enabling re-arms the boot check"
        );
    }

    #[test]
    fn set_tray_minimize_persists_the_preference() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        assert!(studio.tray_minimize, "absent preference defaults to on");

        // Turning tray-minimize off must not clobber the autoupdate switch.
        let _ = update(&mut studio, Message::SetAutoUpdate(false));
        let _ = update(&mut studio, Message::SetTrayMinimize(false));
        assert!(!studio.tray_minimize);
        let prefs = crate::ui::load_ui_prefs(directory.path());
        assert!(!prefs.tray_minimize);
        assert!(!prefs.autoupdate, "autoupdate survives the tray toggle");
        let raw = std::fs::read_to_string(directory.path().join("ui_settings.toml"))
            .expect("ui_settings.toml");
        assert!(raw.contains("tray_minimize = false"), "{raw}");

        let _ = update(&mut studio, Message::SetTrayMinimize(true));
        assert!(studio.tray_minimize);
        assert!(crate::ui::load_ui_prefs(directory.path()).tray_minimize);
        assert!(
            !crate::ui::load_ui_prefs(directory.path()).autoupdate,
            "autoupdate still survives the second toggle"
        );
    }

    #[test]
    fn window_close_minimizes_to_tray_only_when_enabled() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        assert!(studio.tray_minimize);

        let _ = update(
            &mut studio,
            Message::WindowCloseRequested(iced::window::Id::unique()),
        );
        let log = studio.logs.page(0, 256);
        assert!(
            log.contains("minimized to the system tray"),
            "close with the preference on minimizes instead of exiting: {log}"
        );

        studio.tray_minimize = false;
        let before = studio.logs.page(0, 256);
        let _ = update(
            &mut studio,
            Message::WindowCloseRequested(iced::window::Id::unique()),
        );
        assert_eq!(
            studio.logs.page(0, 256),
            before,
            "close with the preference off exits without minimizing"
        );
    }

    #[test]
    fn boot_tick_triggers_one_update_check_after_the_delay() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = boot_with_root(directory.path());
        // Still inside the boot delay: no check yet.
        let _ = update(&mut studio, Message::Tick);
        assert!(!studio.update_check_pending);
        // Backdate boot past the delay: the next tick starts exactly one check.
        studio.booted_at = std::time::Instant::now()
            - (crate::update_check::BOOT_CHECK_DELAY + std::time::Duration::from_secs(1));
        let _ = update(&mut studio, Message::Tick);
        assert!(studio.update_check_pending);
        assert!(studio.update_last_check.is_some());
        // Further ticks do not stack a second check while one is pending.
        let first_stamp = studio.update_last_check;
        for _ in 0..8 {
            let _ = update(&mut studio, Message::Tick);
        }
        assert_eq!(studio.update_last_check, first_stamp);
    }

    /// Every `Message` variant, once, for the routing table below.
    fn every_message() -> Vec<Message> {
        vec![
            Message::Tick,
            Message::AnimationTick,
            Message::DismissToast(1),
            Message::Stage(Stage::Dashboard),
            Message::SetTheme(Mode::Dark),
            Message::SetThemeSystem,
            Message::SetUiBase(shadcn_iced::theme::BaseColor::Zinc),
            Message::CycleUiAccent,
            Message::SetUiRadius(shadcn_iced::theme::Radius::Default),
            Message::SetupNext,
            Message::SetupBack,
            Message::FinishSetup,
            Message::RerunSetup,
            Message::RunDoctor,
            Message::DoctorFinished(Err(String::from("x"))),
            Message::MetricsFetched(reims_platform::HostMetrics {
                total_memory_mib: 16_384,
                available_memory_mib: 8_192,
                logical_cpus: 8,
                physical_cpus: Some(4),
                cpu_usage_percent: 20,
                volume_total_bytes: 1_000,
                volume_free_bytes: 400,
                volume_mount: String::from("/"),
                tracked_file_bytes: 100,
            }),
            Message::VmMetricsFetched(None),
            Message::AckWarnings(false),
            Message::CatalogFetched(Err(String::from("x"))),
            Message::RefreshCatalog,
            Message::SelectEngine(0),
            Message::ApplyEngine,
            Message::Channel(Channel::Master),
            Message::CopyEngineUrl,
            Message::OpenRelease,
            Message::PrepareInstaller,
            Message::RetryInstaller,
            Message::InstallerKind(InstallerKind::Offline),
            Message::InstallerPrepared(Err(String::from("x"))),
            Message::VmCreated(Err(String::from("x"))),
            Message::VmStarted(Err(String::from("x"))),
            Message::EjectInstaller,
            Message::ApplyHostFix(0),
            Message::FixApplied {
                label: String::from("Enable WHPX"),
                result: Ok(String::new()),
                restart: false,
            },
            Message::ApplyDoctorFix(String::from("virtualization")),
            Message::ApplyAllFixes,
            Message::ShowFixHelp("virtualization"),
            Message::CloseFixHelp,
            Message::OpenDoc(String::from("https://example.invalid")),
            Message::RestartHost,
            Message::StopVm,
            Message::VmStatus,
            Message::ScreenCaptured(Err(String::from("no QMP"))),
            Message::BridgeExited(Ok(())),
            Message::BridgeHealth(true),
            Message::HostClipboardRead(Some(String::from("text"))),
            Message::ClipboardPosted(Ok(())),
            Message::GuestClipboardRead(Ok(String::from("text"))),
            Message::ClipboardWritten,
            Message::FileDropped(std::path::PathBuf::from("C:/dropped.txt")),
            Message::FilesDropped(Ok(String::from("copied"))),
            Message::VmTuningDone(Err(String::from("x"))),
            Message::SnapshotVm,
            Message::ListSnapshots,
            Message::SnapshotsListed(Ok(crate::snapshot::SnapshotList {
                snapshots: Vec::new(),
                disk_actual_bytes: 0,
                disk_virtual_bytes: 0,
                format: String::from("qcow2"),
            })),
            Message::RestoreSnapshot(String::from("studio-1")),
            Message::DeleteSnapshot(String::from("studio-1")),
            Message::AskRestoreSnapshot(String::from("studio-1")),
            Message::AskDeleteSnapshot(String::from("studio-1")),
            Message::CancelSnapshotConfirm,
            Message::SnapshotFinished {
                op: SnapshotOp::Create,
                name: String::from("studio-1"),
                result: Ok(String::new()),
            },
            Message::CompactDisk,
            Message::CompactFinished(Ok(crate::disk::CompactResult {
                before_bytes: 10,
                after_bytes: 8,
                reclaimed_bytes: 2,
            })),
            Message::SuspendVm,
            Message::SuspendFinished(Err(String::from("x"))),
            Message::ResumeVm,
            Message::ResumeFinished(Err(String::from("x"))),
            Message::DiscardSuspend,
            Message::VmCommandDone {
                kind: CtlReplyKind::Status,
                result: Ok(String::new()),
            },
            Message::CreateArmVm,
            Message::InstallEngine,
            Message::CancelInstall,
            Message::RetryInstall,
            Message::EngineInstalled {
                engine_id: String::from("engine"),
                result: Ok(()),
            },
            Message::Edit(Field::Ram, String::from("8192")),
            Message::BuildCommand,
            Message::StartVm,
            Message::ConfirmInstallerBoot,
            Message::CancelStartConfirm,
            Message::SaveSettings,
            Message::CopyLogs,
            Message::CopyText(String::from("copy")),
            Message::OpenPath(String::from("C:\\")),
            Message::ToggleLogs,
            Message::LogPage(0.0),
            Message::Pause,
            Message::Exit,
            Message::UpdateCheckFinished(Ok(None)),
            Message::UpdateDownloadFinished(Err(String::from("x"))),
            Message::DownloadUpdate,
            Message::InstallUpdate,
            Message::CancelUpdateDownload,
            Message::DismissUpdate,
            Message::ToggleUpdateCard,
            Message::SetAutoUpdate(true),
            Message::TrayOpen,
            Message::WindowCloseRequested(iced::window::Id::unique()),
            Message::SetTrayMinimize(true),
        ]
    }

    /// The expected owner of each message, written out independently of
    /// [`domain`]. Exhaustive, so a new variant fails this test at compile time.
    fn expected_domain(message: &Message) -> Domain {
        match message {
            Message::Tick
            | Message::AnimationTick
            | Message::DismissToast(_)
            | Message::Stage(_)
            | Message::SetTheme(_)
            | Message::SetThemeSystem
            | Message::SetUiBase(_)
            | Message::CycleUiAccent
            | Message::SetUiRadius(_)
            | Message::SetupNext
            | Message::SetupBack
            | Message::FinishSetup
            | Message::RerunSetup
            | Message::OpenDoc(_)
            | Message::CopyLogs
            | Message::CopyText(_)
            | Message::OpenPath(_)
            | Message::ToggleLogs
            | Message::LogPage(_)
            | Message::Pause
            | Message::Exit
            | Message::UpdateCheckFinished(_)
            | Message::UpdateDownloadFinished(_)
            | Message::DownloadUpdate
            | Message::InstallUpdate
            | Message::CancelUpdateDownload
            | Message::DismissUpdate
            | Message::ToggleUpdateCard
            | Message::SetAutoUpdate(_)
            | Message::TrayOpen
            | Message::WindowCloseRequested(_)
            | Message::SetTrayMinimize(_) => Domain::Shell,
            Message::RunDoctor
            | Message::DoctorFinished(_)
            | Message::AckWarnings(_)
            | Message::ApplyHostFix(_)
            | Message::FixApplied { .. }
            | Message::ApplyDoctorFix(_)
            | Message::ApplyAllFixes
            | Message::ShowFixHelp(_)
            | Message::CloseFixHelp
            | Message::RestartHost => Domain::Doctor,
            Message::RefreshCatalog
            | Message::CatalogFetched(_)
            | Message::SelectEngine(_)
            | Message::ApplyEngine
            | Message::Channel(_)
            | Message::CopyEngineUrl
            | Message::OpenRelease => Domain::Catalog,
            Message::PrepareInstaller
            | Message::RetryInstaller
            | Message::InstallerKind(_)
            | Message::InstallerPrepared(_)
            | Message::InstallEngine
            | Message::RetryInstall
            | Message::CancelInstall
            | Message::EngineInstalled { .. } => Domain::Install,
            Message::VmCreated(_)
            | Message::VmStarted(_)
            | Message::EjectInstaller
            | Message::BuildCommand
            | Message::StartVm
            | Message::ConfirmInstallerBoot
            | Message::CancelStartConfirm
            | Message::StopVm
            | Message::VmStatus
            | Message::SnapshotVm
            | Message::ListSnapshots
            | Message::SnapshotsListed(_)
            | Message::RestoreSnapshot(_)
            | Message::DeleteSnapshot(_)
            | Message::AskRestoreSnapshot(_)
            | Message::AskDeleteSnapshot(_)
            | Message::CancelSnapshotConfirm
            | Message::SnapshotFinished { .. }
            | Message::CompactDisk
            | Message::CompactFinished(_)
            | Message::SuspendVm
            | Message::SuspendFinished(_)
            | Message::ResumeVm
            | Message::ResumeFinished(_)
            | Message::DiscardSuspend
            | Message::VmCommandDone { .. }
            | Message::CreateArmVm => Domain::Vm,
            Message::BridgeExited(_)
            | Message::BridgeHealth(_)
            | Message::HostClipboardRead(_)
            | Message::ClipboardPosted(_)
            | Message::GuestClipboardRead(_)
            | Message::ClipboardWritten
            | Message::FileDropped(_)
            | Message::FilesDropped(_) => Domain::Bridge,
            Message::MetricsFetched(_)
            | Message::VmMetricsFetched(_)
            | Message::ScreenCaptured(_)
            | Message::VmTuningDone(_) => Domain::Telemetry,
            Message::Edit(_, _) | Message::SaveSettings => Domain::Form,
        }
    }

    #[test]
    fn every_message_has_a_handler() {
        let messages = every_message();
        for message in &messages {
            assert_eq!(
                domain(message),
                expected_domain(message),
                "{message:?} is routed to the wrong handler"
            );
        }
        for category in [
            Domain::Shell,
            Domain::Doctor,
            Domain::Catalog,
            Domain::Install,
            Domain::Vm,
            Domain::Telemetry,
            Domain::Form,
        ] {
            assert!(
                messages.iter().any(|message| domain(message) == category),
                "no message covers {category:?}"
            );
        }
    }
}
