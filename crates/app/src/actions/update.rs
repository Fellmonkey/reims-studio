//! Message dispatch for the launcher.
//!
//! [`update`] only routes a message to the handler for its domain; the
//! domain submodules own the behaviour, one scenario per function.

use iced::Task;

use crate::ui::theme::Notice;
use crate::{Message, Studio};

pub(crate) mod apps;
pub(crate) use apps::enqueue_launch_target;
pub(crate) use apps::start_external_install;
mod autoinstall;
mod autoupdate;
mod bridge;
mod catalog;
mod datamigrate;
mod disk_ops;
mod disk_trim;
mod doctor;
pub(crate) mod engine_update;
mod form;
mod host_integration;
mod install;
mod installer_remove;
mod pipe;
mod shell;
mod snapshots;
mod telemetry;
mod tick;
mod vm;
mod vm_extra;
mod vms;

pub(crate) use engine_update::{engine_catalogs_task, evaluate_engine_update};
#[cfg(test)]
pub(crate) use pipe::run_pipe_command;
pub(crate) use snapshots::list_snapshots_task;
pub(crate) use vms::scan_vms_task;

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
    /// Machines page: inventory scan and per-VM operations by name.
    Vms,
    /// Settings data-folder move.
    DataMigrate,
    /// Settings host-integration cleanup.
    HostIntegration,
    /// Single-instance pipe requests and their worker completions.
    Pipe,
    /// Apps page, Stream view controls and app-window defaults.
    Apps,
    /// `--launch-app` orchestration flow.
    LaunchApp,
}

/// Routes one message to its domain handler.
pub(crate) fn update(studio: &mut Studio, message: Message) -> Task<Message> {
    match domain(&message) {
        Domain::Shell => shell::on_shell(studio, message),
        Domain::Doctor => doctor::on_doctor(studio, message),
        Domain::Catalog => catalog::on_catalog(studio, message),
        Domain::Install => install::on_install(studio, message),
        Domain::Vm => vm::on_vm(studio, message),
        Domain::Bridge => bridge::on_bridge(studio, message),
        Domain::Telemetry => telemetry::on_telemetry(studio, message),
        Domain::Form => form::on_form(studio, message),
        Domain::Vms => vms::on_vms(studio, message),
        Domain::DataMigrate => datamigrate::on_datamigrate(studio, message),
        Domain::HostIntegration => host_integration::on_host_integration(studio, message),
        Domain::Pipe => pipe::on_pipe(studio, message),
        Domain::Apps => apps::on_apps(studio, message),
        Domain::LaunchApp => crate::launch_app::on_message(studio, message),
    }
}

/// The persisted appearance preferences exactly as the studio holds them:
/// the single builder every toggle handler saves through, so one toggle
/// can never silently reset another preference to its default.
pub(crate) fn current_ui_prefs(studio: &Studio) -> crate::ui::UiPrefs {
    crate::ui::UiPrefs {
        mode: studio.theme.mode,
        follow_system: studio.theme.follow_system,
        base: studio.theme.base,
        accent: studio.theme.accent,
        radius: studio.theme.radius,
        autoupdate: studio.update.autoupdate,
        update_channel: studio.update.channel,
        tray_hide: studio.tray.hide,
        autostart_app: studio.tray.autostart_app,
        autostart_vm: studio.tray.autostart_vm,
        language: studio.locale.stored(),
        active_vm: Some(studio.vm.name.clone()),
        engine_update_channels: studio.engine_update.subscribed.clone(),
        log_height_px: Some(crate::ui::clamp_log_height(studio.logs_ui.height_px)),
        fullscreen_hotkey_enabled: studio.fullscreen_hotkey.enabled,
        fullscreen_hotkey: studio.fullscreen_hotkey.saved_chord.clone(),
        doctor_finding_ids: studio.doctor.previous_finding_ids.clone(),
        github_starred: studio.github_star.starred,
        star_popup_dismissed_unix: studio.github_star.popup_dismissed_unix,
    }
}

/// Persists the dashboard's VM binding (`active_vm`) so the next boot can
/// prefer it among several running VMs, or keep it when none runs. A save
/// failure is logged, never fatal: the in-memory binding already applied.
pub(crate) fn persist_active_vm_pref(studio: &mut Studio) {
    let prefs = current_ui_prefs(studio);
    if let Err(error) = crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        studio.push_log(
            studio
                .locale
                .tr_error("appearance-not-saved", error.to_string()),
        );
    }
}

/// Persists the GitHub-star prefs (starred flag and popup cooldown
/// stamp) through the shared prefs builder. A save failure is logged,
/// never fatal: the in-memory state already applied.
pub(crate) fn persist_github_star_prefs(studio: &mut Studio) {
    let prefs = current_ui_prefs(studio);
    if let Err(error) = crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        studio.push_log(
            studio
                .locale
                .tr_error("appearance-not-saved", error.to_string()),
        );
    }
}

/// Shows the floating GitHub-star popup when the pure eligibility
/// predicate allows it (not starred, milestone seen this session,
/// cooldown expired). The show stamps the persisted cooldown at once,
/// so closing the app mid-popup still counts as shown.
pub(crate) fn maybe_show_github_star_popup(studio: &mut Studio) {
    let now_unix = crate::ui::github_star::now_unix();
    if crate::ui::github_star::star_popup_eligible(
        studio.github_star.starred,
        studio.github_star.popup_dismissed_unix,
        now_unix,
        studio.github_star.milestone_seen,
    ) {
        studio.github_star.popup_dismissed_unix = now_unix;
        studio.github_star.begin_show(std::time::Instant::now());
        persist_github_star_prefs(studio);
    }
}

/// Rebuilds the theme from the studio's appearance fields and persists it.
fn apply_ui_prefs(studio: &mut Studio) {
    let prefs = current_ui_prefs(studio);
    studio.theme.theme = crate::ui::theme_for(&prefs);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) => studio.status = Notice::success(studio.locale.tr("appearance-saved")),
        Err(error) => {
            studio.status = Notice::error(studio.locale.tr_error("appearance-not-saved", error));
        }
    }
}

/// Exhaustive routing table: a new message cannot be forgotten here.
fn domain(message: &Message) -> Domain {
    match message {
        Message::Tick
        | Message::AdoptProbed(_)
        | Message::AnimationTick
        | Message::DismissToast(_)
        | Message::Stage(_)
        | Message::SetTheme(_)
        | Message::SetThemeSystem
        | Message::SystemModeDetected(_)
        | Message::SetUiBase(_)
        | Message::SetUiAccent(_)
        | Message::ToggleDropdown(_)
        | Message::SetUiRadius(_)
        | Message::SetLanguage(_)
        | Message::SetLanguageSystem
        | Message::LanguageQuery(_)
        | Message::SetupNext
        | Message::SetupBack
        | Message::FinishSetup
        | Message::ExitSetup
        | Message::RerunSetup
        | Message::OpenDoc(_)
        | Message::CopyLogsVisible
        | Message::CopyLogsAll
        | Message::CopyText(_)
        | Message::ExportDiagnostics
        | Message::DiagnosticsExported(_)
        | Message::CloseDiagnosticsExport
        | Message::OpenPath(_)
        | Message::ToggleLogs
        | Message::LogTabSelected(_)
        | Message::LogQueryChanged(_)
        | Message::LogErrorsOnly(_)
        | Message::LogScrolled(_)
        | Message::LogJumpLatest
        | Message::LogRefresh
        | Message::LogMatchesPage(_)
        | Message::LogTailLoaded { .. }
        | Message::LogResizeStart
        | Message::LogResizeMove(_)
        | Message::LogResizeEnd
        | Message::LogResizeReset
        | Message::CloseLargeCopy
        | Message::CopyLargeAnyway
        | Message::Pause
        | Message::Exit
        | Message::UpdateCheckFinished { .. }
        | Message::UpdateDownloadFinished(_)
        | Message::DownloadUpdate
        | Message::InstallUpdate
        | Message::CancelUpdateDownload
        | Message::DismissUpdate
        | Message::StarOnGithub
        | Message::DismissGithubStarPopup
        | Message::ToggleUpdateCard
        | Message::SetAutoUpdate(_)
        | Message::SetUpdateChannel(_)
        | Message::TrayOpen
        | Message::TrayEvent(_)
        | Message::WindowCloseRequested(_)
        | Message::WindowHiddenApplied(_, _)
        | Message::WindowResized(_)
        | Message::GuestWindowDiscovered(..)
        | Message::SetHideToTray(_)
        | Message::SetAutostartApp(_)
        | Message::SetAutostartVm(_)
        | Message::AutostartFinished { .. }
        | Message::TrayScreenshot
        | Message::TrayScreenshotFinished(_) => Domain::Shell,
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
        | Message::CatalogBootRefreshed(_)
        | Message::EngineCatalogsRefreshed(_)
        | Message::SelectEngine(_)
        | Message::ApplyEngine
        | Message::Channel(_)
        | Message::CopyEngineUrl
        | Message::OpenRelease
        | Message::DismissEngineUpdate
        | Message::ToggleEngineUpdateBanner
        | Message::ViewEngineUpdate
        | Message::SetEngineUpdateChannel(..) => Domain::Catalog,
        Message::PrepareInstaller
        | Message::RetryInstaller
        | Message::InstallerKind(_)
        | Message::InstallerPrepared(_)
        | Message::DiskImported(_)
        | Message::CancelDiskImport
        | Message::RetryDiskImport
        | Message::InstallEngine
        | Message::InstallEngineUpdate
        | Message::RetryInstall
        | Message::CancelInstall
        | Message::EngineInstalled { .. } => Domain::Install,
        Message::VmCreated(_)
        | Message::VmStarted(_)
        | Message::EjectInstaller
        | Message::AskRemoveInstaller
        | Message::CancelRemoveInstaller
        | Message::ConfirmRemoveInstaller
        | Message::BuildCommand
        | Message::StartVm
        | Message::ConfirmInstallerBoot
        | Message::CancelStartConfirm
        | Message::StopVm
        | Message::RestartVm
        | Message::AskForceStopVm
        | Message::ConfirmForceStopVm
        | Message::AskDeleteVm
        | Message::ConfirmDeleteVm
        | Message::CancelVmConfirm
        | Message::ToggleDeleteKeepFiles(_)
        | Message::ToggleFullscreen
        | Message::VmRestarted(_)
        | Message::VmDeleted(_)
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
        | Message::ToggleExtendedL2(_)
        | Message::ToggleCompactCompress(_)
        | Message::TrimGuestDisk
        | Message::TrimGuestFinished { .. }
        | Message::CompactFinished(_)
        | Message::AskResizeDisk
        | Message::CancelResizeDisk
        | Message::ResizeDiskConfirmed
        | Message::ResizeFinished(_)
        | Message::MarkGuestExpanded
        | Message::VmCommandDone { .. }
        | Message::StreamTaskDone { .. }
        | Message::CreateArmVm
        | Message::ToggleAutoInstall(_)
        | Message::ToggleAutoInstallSla(_)
        | Message::AutoInstallStart
        | Message::AutoInstallPause
        | Message::AutoInstallResume
        | Message::AutoInstallStop
        | Message::AutoInstallProgress { .. } => Domain::Vm,
        Message::RefreshVms
        | Message::VmsScanned(_)
        | Message::VmListStart(_)
        | Message::VmListStop(_)
        | Message::VmListCompact(_)
        | Message::VmListPrepareInstaller(_)
        | Message::VmOpFinished { .. }
        | Message::VmListAskDelete(_)
        | Message::VmListCancelDelete
        | Message::VmListConfirmDelete
        | Message::VmListAskClone(_)
        | Message::VmListCloneDraft(_)
        | Message::VmListConfirmClone
        | Message::VmListCancelClone
        | Message::VmListAskMoveStorage(_)
        | Message::VmStorageMoveDraft(_)
        | Message::VmStorageMoveUseDefault
        | Message::VmStorageMoveBrowse
        | Message::VmStorageMoveStart
        | Message::VmStorageMoveCancel
        | Message::VmStorageMoveClose
        | Message::VmStorageMoveFinished { .. }
        | Message::VmListDeleted { .. }
        | Message::VmListSnapshotOp { .. }
        | Message::VmListAskSnapshotConfirm { .. }
        | Message::VmListCancelSnapshotConfirm
        | Message::VmSnapshotsLoaded { .. }
        | Message::ToggleVmImages(_)
        | Message::ToggleVmSettings(_)
        | Message::VmImagesLoaded { .. }
        | Message::ToggleVmOverflow(_) => Domain::Vms,
        Message::BridgeExited(_)
        | Message::BridgeHealth(_)
        | Message::BridgeVmHealth { .. }
        | Message::HostClipboardRead(_)
        | Message::ClipboardPosted(_)
        | Message::HostTypedClipboard(_)
        | Message::TypedClipboardPosted(_)
        | Message::GuestTypedClipboard(_)
        | Message::GuestTextWritten { .. }
        | Message::GuestClipboardStats(_)
        | Message::GuestNetworkRead(_)
        | Message::GuestActiveWindowRead(_)
        | Message::GuestPastePending(_)
        | Message::GuestPasteSent(_)
        | Message::ClipboardWritten
        | Message::ReinstallGuestAgent
        | Message::SendIncomingToGuest
        | Message::PickFilesForGuest
        | Message::PickedFilesCopied { .. }
        | Message::FrontmostClipboardWritten(_)
        | Message::FrontmostPastePressed(_) => Domain::Bridge,
        Message::MetricsFetched(_)
        | Message::VmMetricsFetched(_)
        | Message::ScreenCaptured(_)
        | Message::VmTuningDone(_) => Domain::Telemetry,
        Message::Edit(_, _)
        | Message::PickInstallerImage
        | Message::PickStorageDir
        | Message::SaveSettings
        | Message::ToggleSshForward(_)
        | Message::ToggleSmbForward(_)
        | Message::ToggleScreenSharingForward(_)
        | Message::ToggleProvision(_)
        | Message::ToggleProvisionSla(_)
        | Message::ToggleGuestTools(_)
        | Message::ToggleVmAudio(_)
        | Message::SetVmGraphics(_)
        | Message::SetVmDiskBus(_)
        | Message::SetVmDiskCache(_)
        | Message::SetVmNetworkMode(_)
        | Message::SetVmNetworkUplink(_)
        | Message::ToggleRawDiskPassthrough(_)
        | Message::ProbeRawDisks
        | Message::RawDisksProbed(_)
        | Message::SelectRawDisk(_)
        | Message::SaveRawDisk
        | Message::SetVmResolution(_)
        | Message::SaveVmSizing
        | Message::ToggleVmVerbose(_)
        | Message::SaveVmMac
        | Message::SaveTargetDisplay
        | Message::SaveClipboardLimits
        | Message::ToggleSharedFolderWritable(_)
        | Message::AddSharedFolder
        | Message::RemoveSharedFolder(_)
        | Message::AddUsbDevice
        | Message::RemoveUsbDevice(_)
        | Message::ToggleLockAspect(_)
        | Message::SetDisplays(_)
        | Message::ToggleAutoResolution(_)
        | Message::ToggleBorderless(_)
        | Message::ToggleDropToGuest(_)
        | Message::ToggleImeBridge(_)
        | Message::SetFullscreenHotkeyEnabled(_)
        | Message::EditFullscreenHotkeyChord(_)
        | Message::SetClipboardEnabled(_)
        | Message::SetClipboardDirection(_)
        | Message::SetDnsMode(_)
        | Message::EditDnsEndpoint(_)
        | Message::SaveDnsEndpoint
        | Message::TestDnsLookup
        | Message::DnsLookupFinished(_)
        | Message::ToggleClipboardSyncText(_)
        | Message::ToggleClipboardSyncFiles(_)
        | Message::ToggleClipboardSyncImages(_)
        | Message::SetKeymapPreset(_)
        | Message::SetKeymapMod(..)
        | Message::EditKeymapBindingHost(..)
        | Message::EditKeymapBindingGuest(..)
        | Message::AddKeymapBinding
        | Message::AddKeymapBindingPreset(..)
        | Message::DeleteKeymapBinding(_)
        | Message::AddPresetForward(_)
        | Message::RemoveForward(_)
        | Message::CycleForwardBind(_)
        | Message::ForwardDraftHost(_)
        | Message::ForwardDraftGuest(_)
        | Message::ForwardDraftUdp(_)
        | Message::ForwardDraftAll(_)
        | Message::AddForward => Domain::Form,
        Message::PickDataDest
        | Message::DataDestEdited(_)
        | Message::ToggleDeleteOldData(_)
        | Message::AskDeleteOldData
        | Message::ConfirmDeleteOldData
        | Message::CancelDeleteOldData
        | Message::StartDataMigration
        | Message::CancelDataMigration
        | Message::DataMigrationFinished { .. } => Domain::DataMigrate,
        Message::RefreshHostIntegration
        | Message::HostIntegrationLoaded(_)
        | Message::AskHostIntegrationCleanup
        | Message::CancelHostIntegrationCleanup
        | Message::ConfirmHostIntegrationCleanup
        | Message::HostIntegrationCleaned { .. } => Domain::HostIntegration,
        Message::PipeCommand(_) | Message::PipeCommandFinished { .. } => Domain::Pipe,
        Message::SetStreamView(_)
        | Message::SetVmDefaultViewMode(_)
        | Message::AskViewSwitchRestart(_)
        | Message::CancelViewSwitchRestart
        | Message::ConfirmViewSwitchRestart(_)
        | Message::AppsStartInStream
        | Message::StreamPause
        | Message::StreamResume
        | Message::AppsQueryChanged(_)
        | Message::AppsRefresh
        | Message::AppsPickInstaller
        | Message::AppsInstallPickFile
        | Message::AppsInstallPickBundle
        | Message::AppsInstallStart
        | Message::AppsInstallCancel
        | Message::AppsGotoPkgHelper
        | Message::AppsInstallStaged { .. }
        | Message::AppsJobDone { .. }
        | Message::AppsOpen(_)
        | Message::AppsShow(_)
        | Message::AppsAskUninstall(_)
        | Message::AppsUninstallConfirm(_)
        | Message::AppsUninstallCancel
        | Message::AppsDismissError(_)
        | Message::SetVmHeadlessRes(_)
        | Message::SetVmIdlePause(_)
        | Message::SetVmIdlePauseDelay(_)
        | Message::SetVmPkgHelper(_)
        | Message::RefreshShortcuts
        | Message::ShortcutsLoaded(_)
        | Message::ShortcutsSetShortcuts(_)
        | Message::ShortcutsSetAppShortcut { .. }
        | Message::ShortcutsSetAssociations(_)
        | Message::ShortcutsAskRemoveAll
        | Message::ShortcutsRemoveAllCancel
        | Message::ShortcutsRemoveAllConfirm
        | Message::ShortcutsRepair
        | Message::ShortcutsActionDone { .. }
        | Message::AppsShortcutRetired { .. } => Domain::Apps,
        Message::LaunchApp(_) | Message::LaunchAppVmStarted { .. } | Message::InstallApp(_) => {
            Domain::LaunchApp
        }
    }
}

#[cfg(test)]
mod autoupdate_tests;
#[cfg(test)]
mod form_vm_tests;
#[cfg(test)]
mod message_routing_tests;
#[cfg(test)]
mod tests;
