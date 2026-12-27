//! Message-routing coverage: every `Message` variant routes to its handler domain.
//! Split out of `tests.rs` for the 2,800-line source cap.

use super::{Domain, domain};
use crate::actions::ctl::CtlReplyKind;
use crate::snapshot::SnapshotOp;
use crate::{Field, InstallerKind, Message, Stage};
use reims_core::prelude::Channel;
use shadcn_iced::prelude::Mode;

/// A finished-export payload fixture for the routing table below.
fn diagnostics_export_fixture() -> crate::DiagnosticsDialogData {
    crate::DiagnosticsDialogData {
        outcome: crate::diagnostics::ExportOutcome {
            path: std::path::PathBuf::from("reports/x.zip"),
            bytes: 42,
            entries: vec![crate::diagnostics::ExportEntry {
                name: String::from("summary.txt"),
                size: 42,
            }],
            summary_text: String::from("summary"),
            log_findings: Vec::new(),
        },
        findings: Vec::new(),
    }
}

/// A minimal cleanup-plan fixture for the routing table below.
fn cleanup_plan_fixture() -> reims_platform::host_mutations::CleanupPlan {
    reims_platform::host_mutations::CleanupPlan {
        manifest_path: std::path::PathBuf::from("host-mutations.json"),
        items: Vec::new(),
        removable: 0,
        skipped: 0,
    }
}

/// Every `Message` variant, once, for the routing table below.
fn every_message() -> Vec<Message> {
    vec![
        Message::Tick,
        Message::AdoptProbed(crate::vm::AdoptionOutcome::default()),
        Message::AnimationTick,
        Message::DismissToast(1),
        Message::Stage(Stage::Dashboard),
        Message::SetTheme(Mode::Dark),
        Message::SetThemeSystem,
        Message::SystemModeDetected(Mode::Dark),
        Message::WindowResized(iced::Size {
            width: 1200.0,
            height: 800.0,
        }),
        Message::SetUiBase(shadcn_iced::theme::BaseColor::Zinc),
        Message::SetUiAccent(Some(shadcn_iced::theme::Accent::Blue)),
        Message::ToggleDropdown(crate::state::Dropdown::Language),
        Message::SetUiRadius(shadcn_iced::theme::Radius::Default),
        Message::SetLanguage(crate::i18n::Locale::RUSSIAN),
        Message::SetLanguageSystem,
        Message::LanguageQuery(String::from("ru")),
        Message::SetupNext,
        Message::SetupBack,
        Message::FinishSetup,
        Message::ExitSetup,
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
        Message::GuestWindowDiscovered(0, None, None),
        Message::AckWarnings(false),
        Message::CatalogFetched(Err(crate::error::AppError::Task(String::from("x")))),
        Message::CatalogBootRefreshed(Err(crate::error::AppError::Task(String::from("x")))),
        Message::EngineCatalogsRefreshed(Err(crate::error::AppError::Task(String::from("x")))),
        Message::DismissEngineUpdate,
        Message::ToggleEngineUpdateBanner,
        Message::ViewEngineUpdate,
        Message::SetEngineUpdateChannel(Channel::Master, true),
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
        Message::DiskImported(Err(String::from("x"))),
        Message::CancelDiskImport,
        Message::RetryDiskImport,
        Message::VmCreated(Err(String::from("x"))),
        Message::VmStarted(Err(String::from("x"))),
        Message::EjectInstaller,
        Message::AskRemoveInstaller,
        Message::CancelRemoveInstaller,
        Message::ConfirmRemoveInstaller,
        Message::ApplyHostFix(0),
        Message::FixApplied {
            label: String::from("Enable WHPX"),
            code: String::from("whpx"),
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
        Message::RestartVm,
        Message::AskForceStopVm,
        Message::ConfirmForceStopVm,
        Message::AskDeleteVm,
        Message::ConfirmDeleteVm,
        Message::CancelVmConfirm,
        Message::ToggleDeleteKeepFiles(true),
        Message::ToggleFullscreen,
        Message::VmRestarted(Err(crate::VmRestartError {
            message: String::from("x"),
            was_running: true,
            stopped: false,
            suspended: false,
        })),
        Message::VmDeleted(Err(String::from("x"))),
        Message::PipeCommand(crate::pipe_bridge::PipeRequest {
            request: crate::pipe_proto::Request::new(&["ping"], Vec::new(), false, false),
            reply: std::sync::mpsc::channel().0,
        }),
        Message::PipeCommandFinished {
            request: crate::pipe_proto::Request::new(&["ping"], Vec::new(), false, false),
            outcome: crate::cli_cmd::CmdOutcome::ok(serde_json::json!({}), String::new()),
            reply: std::sync::mpsc::channel().0,
        },
        Message::VmStatus,
        Message::ScreenCaptured(Err(String::from("no QMP"))),
        Message::BridgeExited(crate::state::BridgeExit {
            session: crate::state::BridgeSession::default(),
            result: Ok(()),
        }),
        Message::BridgeHealth(true),
        Message::BridgeVmHealth {
            vm: String::from("other"),
            healthy: true,
        },
        Message::HostClipboardRead(crate::bridge::HostClipboardReadAnswer {
            generation: 0,
            result: Ok(Some(String::from("text"))),
        }),
        Message::ClipboardPosted(crate::bridge::HostTextPosted {
            generation: 0,
            result: Ok(String::from("text")),
        }),
        Message::HostTypedClipboard(crate::bridge::HostTypedCaptureAnswer {
            generation: 0,
            capture: crate::bridge::HostTypedCapture::Unchanged(0),
        }),
        Message::HostClipboardSequence(crate::bridge::HostSequenceProbe {
            generation: 0,
            sequence: 0,
        }),
        Message::TypedClipboardPosted(crate::bridge::HostTypedPosted {
            generation: 0,
            result: Ok((String::new(), 0)),
        }),
        Message::GuestTypedClipboard(Ok(crate::bridge::GuestTypedClipboard::Unchanged { id: 0 })),
        Message::GuestTextWritten {
            id: 1,
            text: String::from("text"),
            result: Ok(()),
        },
        Message::GuestClipboardStats(Ok(reims_guest_bridge::ClipboardStats::default())),
        Message::GuestNetworkRead(Ok(String::from("en0=10.0.2.15"))),
        Message::GuestActiveWindowRead(Ok(String::from("{}"))),
        Message::GuestPastePending(Ok(Some(3))),
        Message::GuestPasteSent(crate::bridge::PasteSendResult::Confirmed(3)),
        Message::ClipboardWritten,
        Message::ReinstallGuestAgent,
        Message::SendIncomingToGuest,
        Message::PickFilesForGuest,
        Message::PickedFilesCopied {
            before: Vec::new(),
            result: Ok(String::from("copied")),
        },
        Message::FrontmostClipboardWritten(Ok((Vec::new(), String::from("a.txt:1")))),
        Message::FrontmostPastePressed(Ok(())),
        Message::VmTuningDone(Err(String::from("x"))),
        Message::SnapshotVm,
        Message::ListSnapshots,
        Message::SnapshotsListed(Ok(crate::snapshot::SnapshotList {
            snapshots: Vec::new(),
            disk_actual_bytes: 0,
            disk_virtual_bytes: 0,
            format: String::from("qcow2"),
            pending_resize: None,
            extended_l2: None,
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
        Message::ToggleCompactCompress(true),
        Message::CompactFinished(Ok(crate::disk::CompactResult {
            before_bytes: 10,
            after_bytes: 8,
            reclaimed_bytes: 2,
            extended_l2_enabled: false,
            compressed: true,
        })),
        Message::AskResizeDisk,
        Message::CancelResizeDisk,
        Message::ResizeDiskConfirmed,
        Message::ResizeFinished(Ok(crate::disk::ResizeResult {
            path: std::path::PathBuf::from("disk.qcow2"),
            old_virtual_bytes: 10,
            new_virtual_bytes: 20,
            guest_expand_cmd: String::from("cmd"),
        })),
        Message::MarkGuestExpanded,
        Message::SuspendVm,
        Message::SuspendFinished(Err(String::from("x"))),
        Message::ResumeVm,
        Message::ResumeFinished(Err(String::from("x"))),
        Message::DiscardSuspend,
        Message::VmCommandDone {
            kind: CtlReplyKind::Status,
            result: Ok(String::new()),
        },
        Message::StreamTaskDone {
            action: "stop stream VM",
            vm: String::from("macos-tahoe"),
            result: Ok(()),
        },
        Message::SetStreamView(reims_core::prelude::StreamView::AppWindows),
        Message::SetVmDefaultViewMode(reims_core::prelude::DefaultViewMode::AppWindows),
        Message::AskViewSwitchRestart(reims_core::prelude::DefaultViewMode::AppWindows),
        Message::CancelViewSwitchRestart,
        Message::ConfirmViewSwitchRestart(reims_core::prelude::DefaultViewMode::AppWindows),
        Message::AppsStartInStream,
        Message::StreamPause,
        Message::StreamResume,
        Message::AppsQueryChanged(String::from("safari")),
        Message::AppsRefresh,
        Message::AppsPickInstaller,
        Message::AppsInstallPickFile,
        Message::AppsInstallPickBundle,
        Message::AppsInstallStart,
        Message::AppsInstallCancel,
        Message::AppsGotoPkgHelper,
        Message::AppsInstallStaged {
            token: 1,
            vm: String::from("macos-tahoe"),
            result: Err(crate::apps_registry::StageError::TooLarge(String::from(
                "x",
            ))),
        },
        Message::AppsJobDone {
            token: 1,
            vm: String::from("macos-tahoe"),
            outcome: Ok(serde_json::json!({})),
        },
        Message::AppsOpen(String::from("com.apple.Safari")),
        Message::AppsShow(String::from("com.apple.Safari")),
        Message::AppsAskUninstall(String::from("com.example.app")),
        Message::AppsUninstallConfirm(String::from("com.example.app")),
        Message::AppsUninstallCancel,
        Message::AppsDismissError(String::from("com.example.app")),
        Message::SetVmHeadlessRes(String::from("1920x1080")),
        Message::SetVmIdlePause(true),
        Message::SetVmIdlePauseDelay(300),
        Message::SetVmPkgHelper(true),
        Message::RefreshShortcuts,
        Message::ShortcutsLoaded(Ok(crate::app_integration::ShortcutSummary {
            platform_supported: true,
            launcher: None,
            apps: Vec::new(),
            associations: crate::app_integration::IntegrationRow {
                state: crate::app_integration::IntegrationState::Off,
                message: String::new(),
                recorded: false,
            },
            overall: crate::app_integration::OverallState::None,
            repairable: false,
            removable: 0,
        })),
        Message::ShortcutsSetShortcuts(true),
        Message::ShortcutsSetAppShortcut {
            bundle: String::from("com.apple.Safari"),
            create: true,
        },
        Message::ShortcutsSetAssociations(true),
        Message::ShortcutsAskRemoveAll,
        Message::ShortcutsRemoveAllCancel,
        Message::ShortcutsRemoveAllConfirm,
        Message::ShortcutsRepair,
        Message::ShortcutsActionDone {
            action: crate::state::ShortcutAction::ApplyAll,
            result: Ok(crate::app_integration::BatchReport::default()),
        },
        Message::AppsShortcutRetired { result: Ok(true) },
        Message::LaunchApp(crate::launch_app::LaunchIntent {
            vm: None,
            target: String::from("com.apple.Safari"),
        }),
        Message::LaunchAppVmStarted {
            vm: String::from("macos-tahoe"),
            result: Ok(()),
        },
        Message::InstallApp(crate::launch_app::InstallIntent {
            vm: None,
            path: String::from("C:/installers/Foo.dmg"),
        }),
        Message::CreateArmVm,
        Message::ToggleAutoInstall(true),
        Message::ToggleAutoInstallSla(true),
        Message::ToggleProvision(true),
        Message::ToggleProvisionSla(true),
        Message::ToggleGuestTools(true),
        Message::AutoInstallStart,
        Message::AutoInstallPause,
        Message::AutoInstallResume,
        Message::AutoInstallStop,
        Message::AutoInstallProgress {
            vm_name: String::from("macos-tahoe"),
            view: crate::autoinstall::StatusView::idle(),
        },
        Message::RefreshVms,
        Message::VmsScanned(Err(String::from("x"))),
        Message::VmListStart(String::from("other")),
        Message::VmListStop(String::from("other")),
        Message::VmListCompact(String::from("other")),
        Message::VmListPrepareInstaller(String::from("other")),
        Message::VmOpFinished {
            name: String::from("other"),
            kind: crate::state::VmOpKind::Start,
            result: Ok(String::new()),
        },
        Message::VmListAskDelete(String::from("other")),
        Message::VmListCancelDelete,
        Message::VmListConfirmDelete,
        Message::VmListAskClone(String::from("other")),
        Message::VmListCloneDraft(String::from("other-clone")),
        Message::VmListConfirmClone,
        Message::VmListCancelClone,
        Message::VmListAskMoveStorage(String::from("other")),
        Message::VmStorageMoveDraft(String::from("D:/VMs")),
        Message::VmStorageMoveUseDefault,
        Message::VmStorageMoveBrowse,
        Message::VmStorageMoveStart,
        Message::VmStorageMoveCancel,
        Message::VmStorageMoveClose,
        Message::VmStorageMoveFinished {
            name: String::from("other"),
            cancelled: false,
            result: Err(String::from("x")),
        },
        Message::VmListDeleted {
            name: String::from("other"),
            result: Err(String::from("x")),
        },
        Message::VmListSnapshotOp {
            name: String::from("other"),
            op: SnapshotOp::Create,
            tag: String::new(),
        },
        Message::VmListAskSnapshotConfirm {
            name: String::from("other"),
            op: SnapshotOp::Restore,
            tag: String::from("studio-1"),
        },
        Message::VmListCancelSnapshotConfirm,
        Message::VmSnapshotsLoaded {
            name: String::from("other"),
            result: Err(String::from("x")),
        },
        Message::ToggleVmImages(String::from("other")),
        Message::ToggleVmSettings(String::from("other")),
        Message::VmImagesLoaded {
            name: String::from("other"),
            result: Err(String::from("x")),
        },
        Message::ToggleVmOverflow(String::from("other")),
        Message::InstallEngine,
        Message::InstallEngineUpdate,
        Message::CancelInstall,
        Message::RetryInstall,
        Message::EngineInstalled {
            engine_id: String::from("engine"),
            result: Ok(()),
        },
        Message::Edit(Field::Ram, String::from("8192")),
        Message::PickInstallerImage,
        Message::PickStorageDir,
        Message::ToggleSshForward(true),
        Message::ToggleSmbForward(false),
        Message::ToggleScreenSharingForward(true),
        Message::ToggleVmAudio(true),
        Message::SetVmGraphics(reims_core::prelude::GraphicsMode::Reims),
        Message::SetVmDiskBus(reims_core::prelude::DiskBus::Nvme),
        Message::SetVmDiskCache(reims_core::prelude::DiskCache::None),
        Message::SetVmNetworkMode(reims_core::prelude::NetworkMode::Bridge),
        Message::SetVmNetworkUplink(String::from("{12345678-9abc-def0-1122-334455667788}")),
        Message::ToggleExtendedL2(true),
        Message::ToggleRawDiskPassthrough(false),
        Message::ProbeRawDisks,
        Message::RawDisksProbed(Ok(Vec::new())),
        Message::SelectRawDisk(String::from(r"\\.\PhysicalDrive2")),
        Message::SaveRawDisk,
        Message::SetVmResolution(String::from("1920x1080")),
        Message::SaveVmSizing,
        Message::ToggleVmVerbose(true),
        Message::SaveVmMac,
        Message::SaveTargetDisplay,
        Message::SaveClipboardLimits,
        Message::ToggleSharedFolderWritable(false),
        Message::AddSharedFolder,
        Message::RemoveSharedFolder(0),
        Message::AddUsbDevice,
        Message::RemoveUsbDevice(0),
        Message::ToggleLockAspect(false),
        Message::SetDisplays(2),
        Message::ToggleAutoResolution(false),
        Message::ToggleBorderless(false),
        Message::ToggleDropToGuest(true),
        Message::ToggleImeBridge(false),
        Message::SetFullscreenHotkeyEnabled(true),
        Message::EditFullscreenHotkeyChord(String::from("Ctrl+Shift+F")),
        Message::SetClipboardEnabled(false),
        Message::SetClipboardDirection(reims_core::prelude::ClipboardDirection::HostToGuest),
        Message::SetDnsMode(reims_core::contracts::DnsMode::Doh),
        Message::EditDnsEndpoint(String::from("https://dns.google/dns-query")),
        Message::SaveDnsEndpoint,
        Message::TestDnsLookup,
        Message::DnsLookupFinished(Ok(String::from("example.com → 93.184.216.34"))),
        Message::ToggleClipboardSyncText(false),
        Message::ToggleClipboardSyncFiles(true),
        Message::ToggleClipboardSyncImages(false),
        Message::SetKeymapPreset(reims_core::prelude::KeymapPreset::Mac),
        Message::SetKeymapMod(
            crate::state::KeyMod::Ctrl,
            reims_core::prelude::ModTarget::Meta,
        ),
        Message::EditKeymapBindingHost(0, String::from("alt+space")),
        Message::EditKeymapBindingGuest(0, String::from("cmd+space")),
        Message::AddKeymapBinding,
        Message::AddKeymapBindingPreset("alt+space", "cmd+space"),
        Message::DeleteKeymapBinding(0),
        Message::AddPresetForward(0),
        Message::RemoveForward(0),
        Message::CycleForwardBind(0),
        Message::ForwardDraftHost(String::from("8080")),
        Message::ForwardDraftGuest(String::from("80")),
        Message::ForwardDraftUdp(true),
        Message::ForwardDraftAll(false),
        Message::AddForward,
        Message::BuildCommand,
        Message::StartVm,
        Message::ConfirmInstallerBoot,
        Message::CancelStartConfirm,
        Message::SaveSettings,
        Message::CopyLogsVisible,
        Message::CopyLogsAll,
        Message::CopyText(String::from("copy")),
        Message::ExportDiagnostics,
        Message::DiagnosticsExported(Ok(diagnostics_export_fixture())),
        Message::CloseDiagnosticsExport,
        Message::OpenPath(String::from("C:\\")),
        Message::ToggleLogs,
        Message::LogTabSelected(crate::log_view::LogTab::App),
        Message::LogQueryChanged(String::from("qemu")),
        Message::LogErrorsOnly(true),
        Message::LogScrolled(0.0),
        Message::LogJumpLatest,
        Message::LogRefresh,
        Message::LogMatchesPage(1),
        Message::LogTailLoaded {
            generation: 0,
            tab: crate::log_view::LogTab::Qemu,
            start: 0,
            bytes: Vec::new(),
            file_size: 0,
            initial: true,
        },
        Message::LogResizeStart,
        Message::LogResizeMove(12.0),
        Message::LogResizeEnd,
        Message::LogResizeReset,
        Message::CloseLargeCopy,
        Message::CopyLargeAnyway,
        Message::Pause,
        Message::Exit,
        Message::UpdateCheckFinished {
            channel: crate::update_check::UpdateChannel::Stable,
            result: Ok(None),
        },
        Message::UpdateDownloadFinished(Err(crate::error::AppError::Task(String::from("x")))),
        Message::DownloadUpdate,
        Message::InstallUpdate,
        Message::CancelUpdateDownload,
        Message::DismissUpdate,
        Message::StarOnGithub,
        Message::DismissGithubStarPopup,
        Message::ToggleUpdateCard,
        Message::SetAutoUpdate(true),
        Message::SetUpdateChannel(crate::update_check::UpdateChannel::Alpha),
        Message::TrayOpen,
        Message::TrayEvent(crate::tray::TrayEvent::Open),
        Message::WindowCloseRequested(iced::window::Id::unique()),
        Message::WindowHiddenApplied(iced::window::Id::unique(), true),
        Message::SetHideToTray(true),
        Message::SetAutostartApp(true),
        Message::SetAutostartVm(true),
        Message::AutostartFinished {
            enabled: true,
            result: Ok(()),
        },
        Message::TrayScreenshot,
        Message::TrayScreenshotFinished(Ok(())),
        Message::PickDataDest,
        Message::DataDestEdited(String::from("D:/Reims")),
        Message::ToggleDeleteOldData(true),
        Message::AskDeleteOldData,
        Message::ConfirmDeleteOldData,
        Message::CancelDeleteOldData,
        Message::StartDataMigration,
        Message::CancelDataMigration,
        Message::DataMigrationFinished {
            dst: std::path::PathBuf::from("D:/Reims"),
            cancelled: false,
            result: Err(String::from("x")),
        },
        Message::RefreshHostIntegration,
        Message::HostIntegrationLoaded(Ok(cleanup_plan_fixture())),
        Message::AskHostIntegrationCleanup,
        Message::CancelHostIntegrationCleanup,
        Message::ConfirmHostIntegrationCleanup,
        Message::HostIntegrationCleaned {
            cleanup: Ok(reims_platform::host_mutations::CleanupReport {
                manifest_path: std::path::PathBuf::from("host-mutations.json"),
                results: Vec::new(),
                removed: 0,
                already_absent: 0,
                skipped: 0,
                failed: 0,
                remaining: 0,
            }),
            plan: Ok(cleanup_plan_fixture()),
        },
    ]
}

/// The expected owner of each message, written out independently of
/// [`domain`]. Exhaustive, so a new variant fails this test at compile time.
fn expected_domain(message: &Message) -> Domain {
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
        | Message::CompactDisk
        | Message::ToggleExtendedL2(_)
        | Message::ToggleCompactCompress(_)
        | Message::CompactFinished(_)
        | Message::AskResizeDisk
        | Message::CancelResizeDisk
        | Message::ResizeDiskConfirmed
        | Message::ResizeFinished(_)
        | Message::MarkGuestExpanded
        | Message::SuspendVm
        | Message::SuspendFinished(_)
        | Message::ResumeVm
        | Message::ResumeFinished(_)
        | Message::DiscardSuspend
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
        Message::BridgeExited(_)
        | Message::BridgeHealth(_)
        | Message::BridgeVmHealth { .. }
        | Message::HostClipboardRead(_)
        | Message::ClipboardPosted(_)
        | Message::HostTypedClipboard(_)
        | Message::HostClipboardSequence(_)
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
        Domain::Vms,
        Domain::DataMigrate,
        Domain::HostIntegration,
        Domain::Apps,
        Domain::LaunchApp,
        Domain::Pipe,
    ] {
        assert!(
            messages.iter().any(|message| domain(message) == category),
            "no message covers {category:?}"
        );
    }
}
