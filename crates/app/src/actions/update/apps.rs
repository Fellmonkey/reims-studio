//! Apps page and Stream view controls.
//!
//! Handles the preferred-view saves, live Stream view switches, session
//! pause/resume, the display-profile restart confirmation and the placeholder
//! library actions (file pick and refresh) until the guest app service is
//! connected.

use iced::Task;
use reims_core::prelude::{DefaultViewMode, Resolution};

use crate::i18n::{make_args, str_arg};
use crate::state::{
    Modal, RunningProfile, ViewChoiceOutcome, mode_for_view, preferred_mode_key, running_profile,
    view_choice_outcome, view_switched_key,
};
use crate::stream_session;
use crate::ui::theme::{Notice, Tone};
use crate::{Message, Studio};

mod install;
mod jobs;
pub(super) mod pipe;
mod problem;
mod shortcuts;

pub(crate) use install::start_external_install;
pub(crate) use jobs::enqueue_launch_target;

/// Per-tick Apps phase: registry load, running-app sync and deferred waits.
pub(crate) fn tick_apps(studio: &mut Studio) -> Task<Message> {
    jobs::tick_apps(studio)
}

/// Test seam: installs a bridge-session entry carrying `service` for `vm`.
#[cfg(test)]
pub(super) fn attach_test_session(
    studio: &mut Studio,
    vm: &str,
    service: reims_guest_bridge::AppsJobService,
) {
    let (stop, _stopped) = tokio::sync::oneshot::channel();
    let session = studio.bridge.fresh_session(vm);
    studio.bridge.vms.insert(
        vm.to_owned(),
        crate::state::VmBridgeSession {
            session,
            stop: std::sync::Arc::new(std::sync::Mutex::new(Some(stop))),
            healthy: true,
            health_failures: 0,
            health_pending: false,
            served_port: Some(8080),
            served_token: Some(String::from("token")),
            install_secret: None,
            guest_tools_handle: None,
            clipboard_policy_handle: None,
            dns_policy_handle: None,
            windows_feed: None,
            menubar_feed: None,
            apps_jobs: Some(service),
            drag_in: None,
        },
    );
}

/// Routes one Apps-domain message to its handler.
pub(super) fn on_apps(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::SetStreamView(view) => on_set_vm_default_view_mode(studio, mode_for_view(view)),
        Message::SetVmDefaultViewMode(mode) => on_set_vm_default_view_mode(studio, mode),
        Message::AskViewSwitchRestart(target) => on_ask_view_switch_restart(studio, target),
        Message::CancelViewSwitchRestart => {
            if matches!(studio.form.modal, Some(Modal::ViewSwitchRestart { .. })) {
                studio.form.modal = None;
            }
            Task::none()
        }
        Message::ConfirmViewSwitchRestart(target) => on_confirm_view_switch_restart(studio, target),
        Message::AppsStartInStream => on_apps_start_in_stream(studio),
        Message::StreamPause => on_stream_pause(studio),
        Message::StreamResume => on_stream_resume(studio),
        Message::AppsQueryChanged(query) => {
            studio.apps.query = query;
            Task::none()
        }
        Message::AppsRefresh => jobs::on_refresh(studio),
        Message::AppsPickInstaller => install::on_pick_installer(studio),
        Message::AppsInstallPickFile => install::on_pick_file(studio),
        Message::AppsInstallPickBundle => install::on_pick_bundle(studio),
        Message::AppsInstallStart => install::on_install_start(studio),
        Message::AppsInstallCancel => install::on_install_cancel(studio),
        Message::AppsGotoPkgHelper => install::on_goto_pkg_helper(studio),
        Message::AppsInstallStaged { token, vm, result } => {
            install::on_install_staged(studio, token, vm, result)
        }
        Message::AppsJobDone { token, vm, outcome } => {
            jobs::on_job_done(studio, token, vm, outcome)
        }
        Message::AppsOpen(bundle) => jobs::on_open(studio, bundle),
        Message::AppsShow(bundle) => jobs::on_show(studio, bundle),
        Message::AppsAskUninstall(bundle) => jobs::on_ask_uninstall(studio, bundle),
        Message::AppsUninstallConfirm(bundle) => jobs::on_uninstall_confirm(studio, bundle),
        Message::AppsUninstallCancel => {
            studio.apps.confirm_uninstall = None;
            Task::none()
        }
        Message::AppsDismissError(bundle) => {
            if studio
                .apps
                .failed
                .as_ref()
                .is_some_and(|failure| failure.bundle == bundle)
            {
                studio.apps.failed = None;
                studio.apps.clear_banner();
            }
            Task::none()
        }
        Message::SetVmHeadlessRes(value) => on_set_vm_headless_res(studio, &value),
        Message::SetVmIdlePause(enabled) => {
            let result = crate::set_vm_idle_pause(studio, enabled);
            announce_power_save(studio, result);
            Task::none()
        }
        Message::SetVmIdlePauseDelay(seconds) => {
            let result = crate::set_vm_idle_pause_delay(studio, seconds);
            announce_power_save(studio, result);
            Task::none()
        }
        Message::SetVmPkgHelper(enabled) => {
            let result = crate::set_vm_pkg_helper(studio, enabled);
            announce_stream_save(studio, result);
            Task::none()
        }
        Message::RefreshShortcuts
        | Message::ShortcutsLoaded(_)
        | Message::ShortcutsSetShortcuts(_)
        | Message::ShortcutsSetAppShortcut { .. }
        | Message::ShortcutsSetAssociations(_)
        | Message::ShortcutsAskRemoveAll
        | Message::ShortcutsRemoveAllCancel
        | Message::ShortcutsRemoveAllConfirm
        | Message::ShortcutsRepair
        | Message::ShortcutsActionDone { .. }
        | Message::AppsShortcutRetired { .. } => shortcuts::on_message(studio, message),
        _ => Task::none(),
    }
}

/// Whether the active engine bundle advertises the `window-stream`
/// capability (the direct reader for click handlers; the screen uses the
/// cached query).
fn stream_supported(studio: &Studio) -> bool {
    studio.engine_id().is_some_and(|engine_id| {
        crate::engine_supports_window_stream(&studio.portable_root, engine_id)
    })
}

/// The running profile of the active VM from the live session facts.
fn active_running_profile(studio: &Studio, vm: &str) -> RunningProfile {
    let status = stream_session::status_for(studio, vm);
    running_profile(
        studio.vm.launched || status.running,
        studio.stream.is_active_for(vm),
    )
}

/// Saves the chosen preferred view and applies it to the running VM when it
/// can be applied without a restart.
fn on_set_vm_default_view_mode(studio: &mut Studio, mode: DefaultViewMode) -> Task<Message> {
    let vm = studio.vm.name.clone();
    let status = stream_session::status_for(studio, &vm);
    let running = running_profile(
        studio.vm.launched || status.running,
        studio.stream.is_active_for(&vm),
    );
    let outcome = view_choice_outcome(running, mode);
    let current = studio
        .vm_config
        .as_ref()
        .map(|config| config.default_view_mode)
        .unwrap_or_default();
    if outcome == ViewChoiceOutcome::SwitchLive
        && current == mode
        && mode.stream_view() == Some(status.view)
    {
        return Task::none();
    }
    if let Err(error) = crate::set_vm_default_view_mode(studio, mode) {
        studio.status = Notice::key_error("act-stream-save-failed", &error);
        studio.push_log(studio.locale.tr_error("act-stream-save-failed", error));
        return Task::none();
    }
    match outcome {
        ViewChoiceOutcome::Persist => {
            let label = studio.locale.tr(preferred_mode_key(mode));
            studio.status = Notice::key(Tone::Success, "view-pref-saved");
            studio.push_log(studio.locale.tr_args(
                "view-pref-saved-log",
                &make_args([("mode", str_arg(&label))]),
            ));
        }
        ViewChoiceOutcome::SwitchLive => {
            let view = mode.stream_view().unwrap_or_default();
            match stream_session::set_view(studio, &vm, view) {
                Ok(_) => {
                    let key = view_switched_key(view);
                    studio.status = Notice::key(Tone::Success, key);
                    studio.push_log(studio.locale.tr(key));
                }
                Err(error) => {
                    studio.status = Notice::key_error("act-stream-failed", &error);
                    studio.push_log(studio.locale.tr_error("act-stream-failed", error));
                }
            }
        }
        ViewChoiceOutcome::RestartNeeded => {
            studio.status = Notice::key(Tone::Warning, "view-restart-required");
            studio.push_log(studio.locale.tr("view-restart-required"));
        }
    }
    Task::none()
}

/// Opens the display-profile restart confirmation. A stopped VM only records
/// the preference; a missing `window-stream` capability refuses instead of
/// promising a Stream start.
fn on_ask_view_switch_restart(studio: &mut Studio, target: DefaultViewMode) -> Task<Message> {
    if target.stream_view().is_some() && !stream_supported(studio) {
        studio.status = Notice::key(Tone::Error, "stream-error-no-capability");
        studio.push_log(studio.locale.tr("stream-error-no-capability"));
        return Task::none();
    }
    let vm = studio.vm.name.clone();
    if active_running_profile(studio, &vm) == RunningProfile::Stopped {
        return on_set_vm_default_view_mode(studio, target);
    }
    studio.form.modal = Some(Modal::ViewSwitchRestart { target });
    Task::none()
}

/// Confirms a display-profile switch, persists the target preference and
/// restarts (or starts) the VM through the existing lifecycle actions.
fn on_confirm_view_switch_restart(studio: &mut Studio, target: DefaultViewMode) -> Task<Message> {
    studio.form.modal = None;
    if let Err(error) = crate::set_vm_default_view_mode(studio, target) {
        studio.status = Notice::key_error("act-stream-save-failed", &error);
        studio.push_log(studio.locale.tr_error("act-stream-save-failed", error));
        return Task::none();
    }
    let vm = studio.vm.name.clone();
    if studio.vm.launched || stream_session::status_for(studio, &vm).running {
        Task::done(Message::RestartVm)
    } else {
        Task::done(Message::StartVm)
    }
}

/// Starts a stopped VM in the Stream profile: remembers App windows as the
/// preferred view and dispatches the regular start action.
fn on_apps_start_in_stream(studio: &mut Studio) -> Task<Message> {
    if let Err(error) = crate::set_vm_default_view_mode(studio, DefaultViewMode::AppWindows) {
        studio.status = Notice::key_error("act-stream-save-failed", &error);
        studio.push_log(studio.locale.tr_error("act-stream-save-failed", error));
        return Task::none();
    }
    Task::done(Message::StartVm)
}

/// Pauses the active Stream session with QMP `stop`.
fn on_stream_pause(studio: &mut Studio) -> Task<Message> {
    let vm = studio.vm.name.clone();
    match stream_session::pause(studio, &vm) {
        Ok(_) => {
            studio.status = Notice::key(Tone::Info, "stream-status-paused");
            studio.push_log(format!("stream: {vm}: paused by user"));
        }
        Err(error) => {
            studio.status = Notice::key_error("act-stream-failed", &error);
            studio.push_log(format!("stream: {vm}: pause failed: {error}"));
        }
    }
    Task::none()
}

/// Resumes the paused active Stream session with QMP `cont`.
fn on_stream_resume(studio: &mut Studio) -> Task<Message> {
    let vm = studio.vm.name.clone();
    match stream_session::resume(studio, &vm) {
        Ok(_) => {
            studio.status = Notice::key(Tone::Success, "stream-notice-resumed");
            studio.push_log(format!("stream: {vm}: resumed by user"));
        }
        Err(error) => {
            studio.status = Notice::key_error("act-stream-failed", &error);
            studio.push_log(format!("stream: {vm}: resume failed: {error}"));
        }
    }
    Task::none()
}

/// Parses and saves the maximum headless resolution chosen in Settings.
fn on_set_vm_headless_res(studio: &mut Studio, value: &str) -> Task<Message> {
    let resolution = match value.parse::<Resolution>() {
        Ok(resolution) => resolution,
        Err(error) => {
            studio.status = Notice::key_error("act-stream-save-failed", error);
            studio.push_log(format!("apps: invalid headless resolution: {error}"));
            return Task::none();
        }
    };
    let result = crate::set_vm_headless_max_res(studio, resolution);
    announce_stream_save(studio, result);
    Task::none()
}

/// Announces one App windows settings save outcome in the status line and log.
fn announce_stream_save(studio: &mut Studio, result: crate::AppResult<()>) {
    match result {
        Ok(()) => {
            studio.status = Notice::key(Tone::Success, "act-stream-saved");
            studio.push_log(studio.locale.tr("act-stream-saved-log"));
        }
        Err(error) => {
            studio.status = Notice::key_error("act-stream-save-failed", &error);
            studio.push_log(studio.locale.tr_error("act-stream-save-failed", error));
        }
    }
}

/// Announces one Power settings save outcome in the status line and log.
fn announce_power_save(studio: &mut Studio, result: crate::AppResult<()>) {
    match result {
        Ok(()) => {
            studio.status = Notice::key(Tone::Success, "set-power-saved");
            studio.push_log(studio.locale.tr("set-power-saved-log"));
        }
        Err(error) => {
            studio.status = Notice::key_error("set-power-save-failed", &error);
            studio.push_log(studio.locale.tr_error("set-power-save-failed", error));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AppFailure, Load};
    use reims_core::prelude::{Resolution, VmConfig};

    fn studio_with_vm(root: &std::path::Path) -> Studio {
        let mut studio = crate::test_support::boot_with_root(root);
        let name = studio.vm.name.clone();
        let dir = root.join("vms").join(&name);
        std::fs::create_dir_all(&dir).expect("vm dir");
        crate::fsutil::write_toml(&dir.join("vm.toml"), &VmConfig::new(name.clone()))
            .expect("vm.toml");
        studio.vm_config = Some(VmConfig::new(name));
        studio
    }

    fn notice_text(studio: &Studio) -> String {
        studio.status.resolve(&studio.locale.translator)
    }

    #[test]
    fn stopped_vm_view_choice_persists_the_preference() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = studio_with_vm(directory.path());
        let name = studio.vm.name.clone();
        let _ = crate::update(
            &mut studio,
            Message::SetVmDefaultViewMode(DefaultViewMode::MacMode),
        );
        let saved = crate::read_vm_config(directory.path(), &name).expect("config");
        assert_eq!(saved.default_view_mode, DefaultViewMode::MacMode);
        assert_eq!(notice_text(&studio), "Preferred view saved");
    }

    #[test]
    fn running_window_vm_saves_the_preference_and_asks_for_a_restart() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = studio_with_vm(directory.path());
        let name = studio.vm.name.clone();
        studio.vm.launched = true;
        let _ = crate::update(
            &mut studio,
            Message::SetVmDefaultViewMode(DefaultViewMode::AppWindows),
        );
        let saved = crate::read_vm_config(directory.path(), &name).expect("config");
        assert_eq!(saved.default_view_mode, DefaultViewMode::AppWindows);
        assert_eq!(
            notice_text(&studio),
            "Restart the VM to apply the new display profile."
        );
    }

    #[test]
    fn start_in_stream_remembers_app_windows_as_the_preference() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = studio_with_vm(directory.path());
        let name = studio.vm.name.clone();
        let _ = crate::update(&mut studio, Message::AppsStartInStream);
        let saved = crate::read_vm_config(directory.path(), &name).expect("config");
        assert_eq!(saved.default_view_mode, DefaultViewMode::AppWindows);
    }

    #[test]
    fn headless_resolution_and_power_choices_persist_with_validation() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = studio_with_vm(directory.path());
        let name = studio.vm.name.clone();
        let _ = crate::update(
            &mut studio,
            Message::SetVmHeadlessRes(String::from("2560x1440")),
        );
        let _ = crate::update(&mut studio, Message::SetVmIdlePause(false));
        let _ = crate::update(&mut studio, Message::SetVmIdlePauseDelay(600));
        let saved = crate::read_vm_config(directory.path(), &name).expect("config");
        assert_eq!(
            saved.headless_max_res,
            Some(Resolution {
                width: 2560,
                height: 1440
            })
        );
        let power = saved.power.expect("power block");
        assert!(!power.idle_pause);
        assert_eq!(power.idle_pause_delay_secs, 600);
        assert!(power.wake_on_input);

        let error = crate::set_vm_headless_max_res(
            &mut studio,
            Resolution {
                width: 10,
                height: 10,
            },
        )
        .expect_err("an out-of-range resolution is refused");
        assert!(!error.to_string().is_empty());
        let unchanged = crate::read_vm_config(directory.path(), &name).expect("config");
        assert_eq!(unchanged.headless_max_res, saved.headless_max_res);
    }

    #[test]
    fn invalid_headless_resolution_text_is_refused() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = studio_with_vm(directory.path());
        let _ = crate::update(&mut studio, Message::SetVmHeadlessRes(String::from("nope")));
        assert!(notice_text(&studio).starts_with("App window settings were not saved:"));
        assert_eq!(studio.status.tone, Tone::Error);
    }

    #[test]
    fn restart_confirmation_requires_the_stream_capability_and_persists_on_confirm() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = studio_with_vm(directory.path());
        let name = studio.vm.name.clone();
        studio.vm.launched = true;
        // No installed engine manifest: the Stream target is refused.
        let _ = crate::update(
            &mut studio,
            Message::AskViewSwitchRestart(DefaultViewMode::AppWindows),
        );
        assert!(studio.form.modal.is_none());
        assert_eq!(
            notice_text(&studio),
            "This engine cannot run the Stream display profile (window-stream capability missing)."
        );
        // Confirming a target persists it and clears the modal.
        studio.form.modal = Some(Modal::ViewSwitchRestart {
            target: DefaultViewMode::AppWindows,
        });
        let _ = crate::update(
            &mut studio,
            Message::ConfirmViewSwitchRestart(DefaultViewMode::AppWindows),
        );
        assert!(studio.form.modal.is_none());
        let saved = crate::read_vm_config(directory.path(), &name).expect("config");
        assert_eq!(saved.default_view_mode, DefaultViewMode::AppWindows);
    }

    #[test]
    fn stream_pause_without_a_session_reports_the_failure() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = studio_with_vm(directory.path());
        let _ = crate::update(&mut studio, Message::StreamPause);
        assert!(notice_text(&studio).starts_with("Stream session failed:"));
        assert_eq!(studio.status.tone, Tone::Error);
    }

    #[test]
    fn apps_refresh_and_dismiss_handle_local_state() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = studio_with_vm(directory.path());
        // Refresh outside a live Stream session explains the gate instead of
        // enqueueing a job.
        let _ = crate::update(&mut studio, Message::AppsRefresh);
        assert!(notice_text(&studio).contains("Start the VM in Stream"));
        assert_eq!(studio.status.tone, Tone::Warning);
        let _ = crate::update(
            &mut studio,
            Message::AppsQueryChanged(String::from("safari")),
        );
        assert_eq!(studio.apps.query, "safari");
        assert!(matches!(studio.apps.list, Load::Idle));
        studio.apps.failed = Some(AppFailure {
            bundle: String::from("com.example.app"),
            name: String::from("App"),
            code: String::from("Failed"),
            message: String::from("boom"),
        });
        let _ = crate::update(
            &mut studio,
            Message::AppsDismissError(String::from("other")),
        );
        assert!(studio.apps.failed.is_some());
        let _ = crate::update(
            &mut studio,
            Message::AppsDismissError(String::from("com.example.app")),
        );
        assert!(studio.apps.failed.is_none());
    }

    #[test]
    fn install_buttons_open_and_cancel_the_modal_and_helper_toggle_persists() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = studio_with_vm(directory.path());
        let _ = crate::update(&mut studio, Message::AppsPickInstaller);
        assert!(studio.apps.install_modal.is_some());
        let _ = crate::update(&mut studio, Message::AppsInstallCancel);
        assert!(studio.apps.install_modal.is_none());
        let name = studio.vm.name.clone();
        let _ = crate::update(&mut studio, Message::SetVmPkgHelper(true));
        let saved = crate::read_vm_config(directory.path(), &name).expect("config");
        assert!(saved.pkg_helper);
        assert_eq!(notice_text(&studio), "App window settings saved");
        let _ = crate::update(&mut studio, Message::SetVmPkgHelper(false));
        let saved = crate::read_vm_config(directory.path(), &name).expect("config");
        assert!(!saved.pkg_helper);
    }

    #[test]
    fn uninstall_requires_a_managed_registry_entry() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = studio_with_vm(directory.path());
        let name = studio.vm.name.clone();
        let _ = crate::update(
            &mut studio,
            Message::AppsAskUninstall(String::from("com.example.Missing")),
        );
        assert!(studio.apps.confirm_uninstall.is_none());
        assert_eq!(studio.apps.last_error_key, Some("apps-error-not-managed"));
        let _ = crate::update(&mut studio, Message::SetVmPkgHelper(true));
        let saved = crate::read_vm_config(directory.path(), &name).expect("config");
        assert!(saved.pkg_helper);
    }
}
