//! Messages produced by widgets and subscriptions.

use super::job::Stage;
use super::setup::{Diagnosis, Field, InstallerKind, KeyMod};
use super::{BridgeExit, DiagnosticsDialogData, Dropdown};
use crate::CtlReplyKind;
use crate::disk;
use crate::error::AppError;
use crate::i18n::Locale;
use crate::screen;
use crate::snapshot;
use crate::suspend;
use crate::update_check;
use reims_core::prelude::Channel;
use reims_core::prelude::DefaultViewMode;
use reims_core::prelude::DiskBus;
use reims_core::prelude::DiskCache;
use reims_core::prelude::EngineRelease;
use reims_core::prelude::GraphicsMode;
use reims_core::prelude::KeymapPreset;
use reims_core::prelude::ModTarget;
use reims_core::prelude::NetworkMode;
use reims_core::prelude::StreamView;
use reims_core::prelude::VmConfig;
use reims_platform::HostMetrics;
use shadcn_iced::prelude::Mode;
use shadcn_iced::theme::Accent;
use shadcn_iced::theme::BaseColor;
use shadcn_iced::theme::Radius;
use std::path::PathBuf;

/// Messages produced by widgets and subscriptions.
#[derive(Debug, Clone)]
pub(crate) enum Message {
    /// Periodic timer tick.
    Tick,
    /// Off-thread pidfile adopt probe finished with this outcome (no
    /// adopted start when no VM is running, plus a refusal note for an
    /// unreadable runtime record).
    AdoptProbed(crate::vm::AdoptionOutcome),
    /// Redraw driver for the toast spinner (no app state changes).
    AnimationTick,
    /// Dismiss a toast by id.
    DismissToast(u64),
    /// Change the visible screen.
    Stage(Stage),
    /// Switch between dark and light appearance.
    SetTheme(Mode),
    /// Follow the OS light/dark appearance.
    SetThemeSystem,
    /// Result of the off-thread system appearance probe.
    SystemModeDetected(Mode),
    /// Switch the base color preset.
    SetUiBase(BaseColor),
    /// Switch the accent preset from its dropdown (`None` = follow base).
    SetUiAccent(Option<Accent>),
    /// Expand or collapse one appearance dropdown.
    ToggleDropdown(Dropdown),
    /// Switch the corner radius preset.
    SetUiRadius(Radius),
    /// Switch the interface language to an explicit pick.
    SetLanguage(Locale),
    /// Follow the OS language instead of a stored choice.
    SetLanguageSystem,
    /// Language-picker search text.
    LanguageQuery(String),
    /// Advance in the setup flow.
    SetupNext,
    /// Go back one setup step.
    SetupBack,
    /// Finish setup and open the dashboard.
    FinishSetup,
    /// Leave setup immediately for the dashboard (offered when VMs
    /// already exist; records setup as done without the wizard).
    ExitSetup,
    /// Reopen the setup flow.
    RerunSetup,
    /// Run host checks.
    RunDoctor,
    /// Result of the periodic host resource sample.
    MetricsFetched(HostMetrics),
    /// Result of the periodic VM process sample.
    VmMetricsFetched(Option<reims_platform::VmMetrics>),
    /// Off-thread guest-window discovery finished: the QEMU pid and the
    /// guest window handle it found, each when known.
    GuestWindowDiscovered(u64, Option<u32>, Option<reims_platform::GuestWindowHandle>),
    /// Result of applying CPU affinity / EcoQoS / memory priority to QEMU.
    VmTuningDone(Result<String, String>),
    /// Result of the background host checks.
    DoctorFinished(Result<Diagnosis, String>),
    /// Acknowledge advisory findings.
    AckWarnings(bool),
    /// Forward the guest's SSH port on this host alone.
    ToggleSshForward(bool),
    /// Forward the guest's file sharing on every host interface.
    ToggleSmbForward(bool),
    /// Forward the guest's Screen Sharing on every host interface.
    ToggleScreenSharingForward(bool),
    /// Enable or disable the recovery-only unattended install (wizard
    /// toggle and dashboard panel switch; persisted at once when a VM
    /// already exists, form-only in the wizard).
    ToggleAutoInstall(bool),
    /// Accept Apple's license terms for the unattended install (the
    /// SLA checkbox beside the toggle; persisted like the toggle).
    ToggleAutoInstallSla(bool),
    /// Enable or disable offline provisioning in the wizard (form-only:
    /// the password rides the creation job, so a saved VM's intent is
    /// managed by the `vm provision` CLI command, not persisted here).
    ToggleProvision(bool),
    /// Accept Apple's license terms for offline provisioning (the SLA
    /// checkbox beside the toggle; form-only like the toggle).
    ToggleProvisionSla(bool),
    /// Serve and maintain the guest tools for this VM (wizard checkbox and
    /// the VM card switch; persisted at once when a VM already exists).
    /// Off stops the automation but never uninstalls the guest's files.
    ToggleGuestTools(bool),
    /// Start the unattended-install worker for the running VM.
    AutoInstallStart,
    /// Pause the worker at its next gate.
    AutoInstallPause,
    /// Resume a gate-paused worker, or respawn a paused-for-user run
    /// from its checkpoint.
    AutoInstallResume,
    /// Ask the worker to cancel at its next gate.
    AutoInstallStop,
    /// One adopted worker snapshot, polled by the tick from the
    /// registry (the panel's half of the worker's status sink).
    AutoInstallProgress {
        /// Folder name of the VM the snapshot belongs to.
        vm_name: String,
        /// The worker's current status view.
        view: crate::autoinstall::StatusView,
    },
    /// Lock the guest window to the guest resolution's aspect ratio.
    ToggleLockAspect(bool),
    /// Set whether the VM gets sound devices; persisted at once when a
    /// VM already exists (Settings), form-only in the wizard.
    ToggleVmAudio(bool),
    /// Choose the graphics adapter mode (Reims or Safe Mode); persisted
    /// at once when a VM already exists.
    SetVmGraphics(GraphicsMode),
    /// Choose the system disk controller; persisted at once when a VM
    /// already exists and refused while the installer is attached.
    SetVmDiskBus(DiskBus),
    /// Choose the system disk cache; persisted at once when a VM
    /// already exists. `Unsafe` first opens its confirmation dialog.
    SetVmDiskCache(DiskCache),
    /// Choose how the guest reaches the host network (NAT, bridged via
    /// a physical uplink, or off); persisted at once when a VM already
    /// exists (the dashboard network card), form-only in the wizard.
    /// Applies at the next start.
    SetVmNetworkMode(NetworkMode),
    /// Pick the physical uplink adapter (by GUID) for bridge mode;
    /// persisted at once when a VM already exists, form-only in the
    /// wizard. Applies at the next start.
    SetVmNetworkUplink(String),
    /// Enable extended L2 entries on the next compaction (dashboard
    /// snapshots card toggle; a per-operation choice, not a save).
    ToggleExtendedL2(bool),
    /// Compress clusters with zstd on the next compaction (per-run toggle).
    ToggleCompactCompress(bool),
    /// Reclaim free space inside the running guest (APFS trimspace).
    TrimGuestDisk,
    /// Result of a guest trim: the VM it ran for and the outcome.
    TrimGuestFinished {
        vm: String,
        result: Result<disk::TrimOutcome, String>,
    },
    /// Pass a raw host disk through as the VM's system disk
    /// instead of importing an image file (the wizard's ExistingDisk
    /// branch toggle, reused by the Settings VM card).
    ToggleRawDiskPassthrough(bool),
    /// Probe the host for raw-disk passthrough candidates.
    ProbeRawDisks,
    /// Result of the raw-disk probe: the fail-closed candidate list.
    RawDisksProbed(Result<Vec<reims_platform::RawDiskCandidate>, String>),
    /// Pick one probed raw disk by its device path.
    SelectRawDisk(String),
    /// Save the raw-disk toggle and device path of the Settings VM card
    /// into the saved config (the contract validates the pair without
    /// writing on a refusal).
    SaveRawDisk,
    /// Choose the guest resolution (`WIDTHxHEIGHT`); persisted at once
    /// when a VM already exists.
    SetVmResolution(String),
    /// Save the RAM/vCPU fields of the Settings VM card into the saved
    /// config (validation refuses without writing).
    SaveVmSizing,
    /// Set whether verbose boot (`-v`) is enabled; persisted at once
    /// when a VM already exists (Settings), form-only otherwise.
    ToggleVmVerbose(bool),
    /// Save the MAC address field of the Settings VM card into the
    /// saved config (the contract's format check refuses without
    /// writing).
    SaveVmMac,
    /// Save the target-display field of the Settings display card
    /// into the saved config (empty means unset).
    SaveTargetDisplay,
    /// Save the clipboard size-limit fields (MiB) of the Settings
    /// clipboard card into the saved policy (the contract ranges
    /// validate without writing on a refusal).
    SaveClipboardLimits,
    /// Set whether the new-shared-folder draft is guest-writable.
    ToggleSharedFolderWritable(bool),
    /// Add the drafted shared folder to the saved VM config.
    AddSharedFolder,
    /// Remove the shared folder at this index from the saved config.
    RemoveSharedFolder(usize),
    /// Add the drafted `VID:PID` USB device to the saved VM config.
    AddUsbDevice,
    /// Remove the USB device at this index from the saved config.
    RemoveUsbDevice(usize),
    /// Set how many displays the guest has (1 to 4).
    SetDisplays(u32),
    /// Resolve the guest resolution from the target display at every start.
    ToggleAutoResolution(bool),
    /// Start with the guest window borderless.
    ToggleBorderless(bool),
    /// Forward files dropped onto the engine window into the guest.
    ToggleDropToGuest(bool),
    /// Forward files dropped onto the engine window into the guest.
    /// Bridge Windows IME text into the guest (Windows only). On a
    /// running VM this starts/stops the hook at once.
    ToggleImeBridge(bool),
    /// Arm or disarm the fullscreen hotkey preference.
    SetFullscreenHotkeyEnabled(bool),
    /// Edit the fullscreen chord draft as typed (Settings text field;
    /// only a parseable chord is persisted).
    EditFullscreenHotkeyChord(String),
    /// Enable or disable clipboard sync entirely for the VM.
    SetClipboardEnabled(bool),
    /// Choose which clipboard directions may move payloads.
    SetClipboardDirection(reims_core::prelude::ClipboardDirection),
    /// Sync plain-text clipboard payloads.
    ToggleClipboardSyncText(bool),
    /// Sync copied files as files.
    ToggleClipboardSyncFiles(bool),
    /// Sync copied PNG images.
    ToggleClipboardSyncImages(bool),
    /// Choose how the guest's DNS questions are answered on the host
    /// (dashboard Network editor; saved to `vm.toml` and retuned live
    /// in the running bridge, endpoint preserved).
    SetDnsMode(reims_core::contracts::DnsMode),
    /// Edit the DoH endpoint draft as typed (dashboard Network editor;
    /// nothing is saved until [`SaveDnsEndpoint`](Self::SaveDnsEndpoint);
    /// the preset buttons send this too).
    EditDnsEndpoint(String),
    /// Save the drafted DoH endpoint into the DNS config (keeping the
    /// mode; a non-https endpoint is refused without writing).
    SaveDnsEndpoint,
    /// Run one test lookup through the host resolver under the current
    /// DNS config; the answer arrives as [`DnsLookupFinished`](Self::DnsLookupFinished).
    TestDnsLookup,
    /// Result of the dashboard DNS test lookup: one summary line on
    /// success, the failure otherwise; shown as a toast.
    DnsLookupFinished(Result<String, String>),
    /// Apply a whole keymap preset (Raw or macOS shortcuts) to the form
    /// and, when a VM already exists, to its saved config — modifiers
    /// only, bindings survive. The Custom tab sends this too: it sets
    /// the session forced-custom flag and changes no row.
    SetKeymapPreset(KeymapPreset),
    /// Set one modifier row of the keymap to a new guest target.
    SetKeymapMod(KeyMod, ModTarget),
    /// Edit the host side of per-VM binding row by index (draft text).
    EditKeymapBindingHost(usize, String),
    /// Edit the guest side of per-VM binding row by index (draft text).
    EditKeymapBindingGuest(usize, String),
    /// Append an empty per-VM binding draft row.
    AddKeymapBinding,
    /// Add a complete per-VM binding from a quick-add chip (host, guest).
    AddKeymapBindingPreset(&'static str, &'static str),
    /// Delete per-VM binding draft row by index.
    DeleteKeymapBinding(usize),
    /// Add one preset forward (0 SSH, 1 file sharing, 2 Screen Sharing).
    AddPresetForward(usize),
    /// Remove the forward at this index from the VM's configuration.
    RemoveForward(usize),
    /// Switch the forward at this index between this host alone and every interface.
    CycleForwardBind(usize),
    /// The custom-forward form's host port, as typed.
    ForwardDraftHost(String),
    /// The custom-forward form's guest port, as typed.
    ForwardDraftGuest(String),
    /// The custom-forward form speaks UDP.
    ForwardDraftUdp(bool),
    /// The custom-forward form binds every host interface.
    ForwardDraftAll(bool),
    /// Add the custom-forward form's forward to the VM's configuration.
    AddForward,
    /// Result of a catalog download.
    CatalogFetched(Result<Vec<EngineRelease>, AppError>),
    /// Result of the silent background catalog refresh at boot.
    CatalogBootRefreshed(Result<Vec<EngineRelease>, AppError>),
    /// Reload the catalog from the GitHub release.
    RefreshCatalog,
    /// Pick an engine from the catalog.
    SelectEngine(usize),
    /// Reprovision the existing VM with the selected engine build.
    ApplyEngine,
    /// Select an engine channel.
    Channel(Channel),
    /// Copy the selected engine's download URL.
    CopyEngineUrl,
    /// Open the selected engine's release page in a browser.
    OpenRelease,
    /// Download Apple's recovery image and attach it as the VM's installer.
    PrepareInstaller,
    /// Delete a bad installer image and try again.
    RetryInstaller,
    /// Choose where the installer image comes from.
    InstallerKind(InstallerKind),
    /// Open a native file picker for a custom installer image.
    PickInstallerImage,
    /// Open a native folder picker for the per-VM storage folder.
    PickStorageDir,
    /// Result of the automatic installer preparation.
    InstallerPrepared(Result<(), String>),
    /// Result of importing an existing disk into the fresh VM: the
    /// imported `disk.qcow2` path, or why the import could not finish.
    DiskImported(Result<PathBuf, String>),
    /// Cancel the running disk import at the next convert read.
    CancelDiskImport,
    /// Try the existing-disk import again after a failure or cancel.
    RetryDiskImport,
    /// Result of creating the VM on a background task: the config and the
    /// host-side OpenCore settings error, when that follow-up write failed.
    VmCreated(Result<(VmConfig, Option<String>), String>),
    /// Result of registering and starting the VM on a background task.
    VmStarted(Result<VmConfig, String>),
    /// Detach the macOS installer after installation.
    EjectInstaller,
    /// Ask to confirm removing installer.img from disk.
    AskRemoveInstaller,
    /// Dismiss the installer-image removal confirmation.
    CancelRemoveInstaller,
    /// Remove installer.img after confirmation.
    ConfirmRemoveInstaller,
    /// Apply one elevated host-side fix from the Doctor advice.
    ApplyHostFix(usize),
    /// Result of an elevated fix running on a background task.
    FixApplied {
        /// Localized fix title, for the status line.
        label: String,
        /// Finding code of the fix; the handler marks completion by code,
        /// never by comparing display text.
        code: String,
        result: Result<String, String>,
        restart: bool,
    },
    /// Apply the fix attached to a Doctor finding, right where it is shown.
    ApplyDoctorFix(String),
    /// Apply every remaining quick fix (non-restart) in one queue.
    ApplyAllFixes,
    /// Open the step-by-step explanation for a finding.
    ShowFixHelp(&'static str),
    /// Close the explanation modal.
    CloseFixHelp,
    /// Open an official instruction page in the browser.
    OpenDoc(String),
    /// Restart the PC, with a second click as confirmation.
    RestartHost,
    /// Gracefully stop the VM through QMP (reims-ctl stop).
    StopVm,
    /// Stop the running VM and start it again.
    RestartVm,
    /// Ask to confirm force-stopping the running VM.
    AskForceStopVm,
    /// Force-stop the VM (reims-ctl stop --force) after confirmation.
    ConfirmForceStopVm,
    /// Ask to confirm deleting the VM.
    AskDeleteVm,
    /// Delete the VM after confirmation.
    ConfirmDeleteVm,
    /// Dismiss the VM restart/force-stop/delete confirmation dialog.
    CancelVmConfirm,
    /// Keep the VM's files when deleting it.
    ToggleDeleteKeepFiles(bool),
    /// Flip the desired fullscreen state of the guest window
    /// (dashboard button, tray item, hotkey). The tick applies it.
    ToggleFullscreen,
    /// Result of a VM restart on a background task. The error stays typed:
    /// `stopped` tells a stop failure (VM still running) from a start
    /// failure after a successful stop (VM now off).
    VmRestarted(Result<crate::VmRestartOutcome, crate::VmRestartError>),
    /// Result of a VM deletion on a background task.
    VmDeleted(Result<crate::VmDeleteOutcome, String>),
    /// A `--cli` request arrived over the single-instance pipe: the reducer
    /// validates and runs it, then answers through `reply` (the same
    /// command layer GUI actions use).
    PipeCommand(crate::pipe_bridge::PipeRequest),
    /// Result of a Stream background task (Unicode typing post or a
    /// cleanup VM stop).
    StreamTaskDone {
        /// Short English label of what the task did.
        action: &'static str,
        /// VM the task belonged to.
        vm: String,
        /// Outcome of the background action.
        result: Result<(), String>,
    },
    /// Switch the Stream view of the active VM (App windows / Mac mode) and
    /// record it as the preferred view when the VM is or starts in Stream.
    SetStreamView(StreamView),
    /// Pick the preferred view mode at start (Window / App windows / Mac mode).
    SetVmDefaultViewMode(DefaultViewMode),
    /// Ask to confirm restarting the running VM to switch the display profile.
    AskViewSwitchRestart(DefaultViewMode),
    /// Dismiss the display-profile restart confirmation.
    CancelViewSwitchRestart,
    /// Restart the VM in the confirmed target display profile.
    ConfirmViewSwitchRestart(DefaultViewMode),
    /// Start the stopped VM in the Stream profile and remember it.
    AppsStartInStream,
    /// Pause the active Stream session with QMP stop.
    StreamPause,
    /// Resume the paused active Stream session with QMP cont.
    StreamResume,
    /// App library search text changed.
    AppsQueryChanged(String),
    /// Reload the app list from the guest (placeholder until the app service
    /// is connected).
    AppsRefresh,
    /// Open the install modal (pick an installer to install into the guest).
    AppsPickInstaller,
    /// Pick a `.dmg` or `.pkg` file in the native file dialog.
    AppsInstallPickFile,
    /// Pick a `.app` bundle folder in the native folder dialog.
    AppsInstallPickBundle,
    /// Start staging and submitting the selected installer.
    AppsInstallStart,
    /// Close the install modal.
    AppsInstallCancel,
    /// Jump from the install modal to the package-helper setting.
    AppsGotoPkgHelper,
    /// Off-thread staging finished for one install job.
    AppsInstallStaged {
        /// Internal job token.
        token: u64,
        /// VM folder name.
        vm: String,
        /// Staged installer, or the local staging failure.
        result: Result<crate::apps_registry::StagedInstall, crate::apps_registry::StageError>,
    },
    /// One asynchronous app job finished (success value or failure).
    AppsJobDone {
        /// Internal job token.
        token: u64,
        /// VM folder name.
        vm: String,
        /// Guest result object or the mapped client failure.
        outcome: Result<serde_json::Value, crate::bridge::apps::AppsClientError>,
    },
    /// Launch an app from the library tile (`bundle`).
    AppsOpen(String),
    /// Raise a running app's window (`bundle`).
    AppsShow(String),
    /// Ask to confirm uninstalling one managed app (`bundle`).
    AppsAskUninstall(String),
    /// Confirm the uninstall dialog with the selected bundle.
    AppsUninstallConfirm(String),
    /// Dismiss the uninstall confirmation dialog.
    AppsUninstallCancel,
    /// Dismiss the inline failure on one app tile.
    AppsDismissError(String),
    /// Choose the maximum headless display resolution for Stream
    /// (`WIDTHxHEIGHT`).
    SetVmHeadlessRes(String),
    /// Toggle idle auto-pause for Stream sessions.
    SetVmIdlePause(bool),
    /// Set the idle delay before auto-pause, in seconds.
    SetVmIdlePauseDelay(u32),
    /// Enable or disable the root package helper for `.pkg` installs.
    SetVmPkgHelper(bool),
    /// A pipe command finished on its worker: apply its GUI state effects
    /// and send the response back to the waiting connection.
    PipeCommandFinished {
        /// The request being answered.
        request: crate::pipe_proto::Request,
        /// What the shared CLI executor returned.
        outcome: crate::cli_cmd::CmdOutcome,
        /// Where the response goes.
        reply: crate::pipe_bridge::ReplySender,
    },
    /// Rescan the `vms/` inventory for the Machines page.
    RefreshVms,
    /// Result of an inventory scan.
    VmsScanned(Result<Vec<crate::vm_inventory::VmEntry>, String>),
    /// Start one stopped, non-active VM by folder name.
    VmListStart(String),
    /// Stop one running, non-active VM by folder name.
    VmListStop(String),
    /// Compact one stopped, non-active VM's disk by folder name.
    VmListCompact(String),
    /// Prepare the installer image of one non-active VM by folder name.
    VmListPrepareInstaller(String),
    /// A Machines-page operation finished for one VM.
    VmOpFinished {
        /// Folder name of the VM the operation targeted.
        name: String,
        /// Which operation finished.
        kind: crate::state::VmOpKind,
        /// One-line success summary, or why the operation failed.
        result: Result<String, String>,
    },
    /// Ask to confirm deleting one non-active VM by folder name.
    VmListAskDelete(String),
    /// Dismiss the Machines-page delete confirmation.
    VmListCancelDelete,
    /// Delete the confirmed non-active VM.
    VmListConfirmDelete,
    /// Ask to clone one VM by folder name (opens the new-name dialog).
    VmListAskClone(String),
    /// Edit the clone new-name draft as typed.
    VmListCloneDraft(String),
    /// Clone with the drafted new name.
    VmListConfirmClone,
    /// Dismiss the clone new-name dialog.
    VmListCancelClone,
    /// Open the storage-move dialog for one VM by folder name.
    VmListAskMoveStorage(String),
    /// Edit the storage-move destination draft as typed.
    VmStorageMoveDraft(String),
    /// Clear the destination draft so the VM uses the default folder.
    VmStorageMoveUseDefault,
    /// Open a native folder picker for the storage-move destination.
    VmStorageMoveBrowse,
    /// Start copying the VM's large files to the drafted storage folder.
    VmStorageMoveStart,
    /// Cancel the running storage copy at the next chunk.
    VmStorageMoveCancel,
    /// Dismiss the storage-move dialog (ignored while a copy runs).
    VmStorageMoveClose,
    /// Result of one storage-move worker: a report, or why it failed.
    VmStorageMoveFinished {
        /// Folder name of the VM the move targeted.
        name: String,
        /// Whether the worker stopped because the cancel flag was set.
        cancelled: bool,
        /// What moved, or the failure text.
        result: Result<crate::vm_storage_move::VmStorageMoveReport, String>,
    },
    /// Result of a Machines-page VM deletion.
    VmListDeleted {
        /// Folder name of the deleted VM.
        name: String,
        /// What the deletion removed, or why it failed.
        result: Result<crate::VmDeleteOutcome, String>,
    },
    /// Run one snapshot operation for a non-active VM.
    VmListSnapshotOp {
        /// Folder name of the VM owning the disk.
        name: String,
        /// Which snapshot operation to run.
        op: snapshot::SnapshotOp,
        /// Snapshot tag (empty on create requests an auto-generated tag).
        tag: String,
    },
    /// Ask to confirm a snapshot restore/delete for a non-active VM.
    VmListAskSnapshotConfirm {
        /// Folder name of the VM owning the snapshot.
        name: String,
        /// Which snapshot operation awaits confirmation.
        op: snapshot::SnapshotOp,
        /// Snapshot tag the operation names.
        tag: String,
    },
    /// Dismiss the Machines-page snapshot confirmation.
    VmListCancelSnapshotConfirm,
    /// Result of listing one non-active VM's snapshots.
    VmSnapshotsLoaded {
        /// Folder name the list belongs to.
        name: String,
        /// The snapshot list, or why it failed.
        result: Result<snapshot::SnapshotList, String>,
    },
    /// Expand or collapse one card's Images section; expanding lazily
    /// loads its disk info and snapshot list.
    ToggleVmImages(String),
    /// Expand or collapse one card's VM settings section (active VM only).
    ToggleVmSettings(String),
    /// Result of loading one VM's `qemu-img info`.
    VmImagesLoaded {
        /// Folder name the info belongs to.
        name: String,
        /// The parsed info, or why it failed.
        result: Result<crate::qimg::Qcow2Info, String>,
    },
    /// Open or close one card's overflow popover (also its dismiss).
    ToggleVmOverflow(String),
    /// Ask QMP for the VM's current state (reims-ctl status).
    VmStatus,
    /// Result of a QMP screen dump for the live preview.
    ScreenCaptured(Result<screen::Frame, String>),
    /// The in-process guest bridge stopped, cleanly or with an error. The
    /// payload names the session it belonged to, so a delayed exit from an
    /// older one does not clear the live bridge's state.
    BridgeExited(BridgeExit),
    /// Result of a loopback health probe of the active guest bridge.
    BridgeHealth(bool),
    /// Result of a loopback health probe of a non-active VM's bridge.
    BridgeVmHealth { vm: String, healthy: bool },
    /// Current host clipboard text, read for the host-to-guest direction.
    HostClipboardRead(Option<String>),
    /// Result of pushing host clipboard text to the bridge: `Ok` carries
    /// the text the bridge accepted, stamped into the echo guards only now.
    ClipboardPosted(Result<String, String>),
    /// Typed host clipboard capture (files/image), when file sync is on.
    HostTypedClipboard(crate::bridge::HostTypedCapture),
    /// Result of pushing a typed (files/image) payload to the bridge:
    /// `Ok` carries `(fingerprint, sequence)` — the fingerprint to stamp
    /// as the echo guard (empty is the `Unchanged` sentinel: stamp only
    /// the sequence) and the clipboard sequence the post belonged to.
    TypedClipboardPosted(Result<(String, u32), String>),
    /// Typed bridge clipboard read for the guest-to-host direction.
    GuestTypedClipboard(Result<crate::bridge::GuestTypedClipboard, String>),
    /// Result of reading the guest agent's network report from the bridge.
    GuestNetworkRead(Result<String, String>),
    /// Result of reading the bridge clipboard counters (`/clipboard/stats`).
    GuestClipboardStats(Result<reims_guest_bridge::ClipboardStats, String>),
    /// Result of reading the guest agent's active-window report from the bridge.
    GuestActiveWindowRead(Result<String, String>),
    /// The bridge reported a guest paste staged and waiting for the chord
    /// (`Some(seq)`), or none pending (`None`).
    GuestPastePending(Result<Option<u64>, String>),
    /// The paste chord send finished for this sequence (or failed).
    GuestPasteSent(crate::bridge::PasteSendResult),
    /// The guest clipboard text was written to the host clipboard.
    ClipboardWritten,
    /// The OS clipboard write of a guest text payload finished: `id` is the
    /// bridge payload it came from, `text` what was written and `result`
    /// the platform outcome. The payload counts as applied and the echo
    /// guards are stamped only on `Ok`.
    GuestTextWritten {
        /// Bridge payload id the text came from.
        id: u64,
        /// The text that was written (the guards are stamped with it).
        text: String,
        /// The platform write result.
        result: Result<(), String>,
    },
    /// Reinstall the guest agent for an outdated/legacy install: refresh
    /// the embedded binaries in `share/`, copy the bootstrap command to
    /// the host clipboard and tell the user to paste it into the guest
    /// Terminal by hand (no blind auto-typing — focus is not guaranteed).
    ReinstallGuestAgent,
    /// Send everything in `<share>/incoming` to the guest frontmost app:
    /// put the files on the host clipboard, let the capture contour
    /// publish them to the guest, then press Cmd+V in the guest.
    SendIncomingToGuest,
    /// Pick files with a native dialog, copy them into `<share>/incoming`
    /// like a drop, then send exactly those to the guest frontmost app.
    PickFilesForGuest,
    /// Result of copying picked files into `incoming` for the frontmost
    /// send; `before` is the incoming snapshot from before the copies.
    PickedFilesCopied {
        /// Incoming files before the picked copies landed.
        before: Vec<PathBuf>,
        /// Copy outcome (the dropped-file summary, or why it failed).
        result: Result<String, String>,
    },
    /// Result of writing frontmost-send files to the host clipboard:
    /// `Ok` carries the files and the fingerprint the capture contour
    /// will stamp when it posts them.
    FrontmostClipboardWritten(Result<crate::bridge::FrontmostWrittenPayload, String>),
    /// Result of pressing Cmd+V in the guest for a frontmost send.
    FrontmostPastePressed(Result<(), String>),
    /// Take a disk snapshot of the stopped VM (`qemu-img snapshot -c`).
    SnapshotVm,
    /// List the disk snapshots of the stopped VM.
    ListSnapshots,
    /// Result of listing disk snapshots.
    SnapshotsListed(Result<snapshot::SnapshotList, String>),
    /// Ask to confirm restoring the named snapshot.
    AskRestoreSnapshot(String),
    /// Ask to confirm deleting the named snapshot.
    AskDeleteSnapshot(String),
    /// Dismiss the snapshot confirmation dialog.
    CancelSnapshotConfirm,
    /// Roll the disk back to the named snapshot (`qemu-img snapshot -a`).
    RestoreSnapshot(String),
    /// Delete the named snapshot (`qemu-img snapshot -d`).
    DeleteSnapshot(String),
    /// Result of a snapshot create/restore/delete operation.
    SnapshotFinished {
        /// Which operation finished.
        op: snapshot::SnapshotOp,
        /// Snapshot tag the operation named.
        name: String,
        /// One-line summary on success, the tool failure otherwise.
        result: Result<String, String>,
    },
    /// Save the running VM's live state to disk and close QEMU.
    SuspendVm,
    /// Result of a suspend migration.
    SuspendFinished(Result<suspend::SuspendInfo, String>),
    /// Restore a suspended VM from its saved live state.
    ResumeVm,
    /// Result of a resume migration.
    ResumeFinished(Result<(), String>),
    /// Delete a suspended VM's saved state without resuming it.
    DiscardSuspend,
    /// Compact the stopped VM's disk, returning freed host space.
    CompactDisk,
    /// Result of a disk compaction.
    CompactFinished(Result<disk::CompactResult, String>),
    /// Open the disk-resize dialog for the stopped VM.
    AskResizeDisk,
    /// Dismiss the disk-resize dialog.
    CancelResizeDisk,
    /// Grow the stopped VM's disk to the dialog's drafted size.
    ResizeDiskConfirmed,
    /// Result of a disk resize.
    ResizeFinished(Result<disk::ResizeResult, String>),
    /// Record that the guest APFS volume was expanded by hand.
    MarkGuestExpanded,
    /// Result of a QMP or snapshot command.
    VmCommandDone {
        /// Which command produced the reply.
        kind: CtlReplyKind,
        /// Reply or error.
        result: Result<String, String>,
    },
    /// Create an arm64 VM with the bundled reims-ctl (Linux only).
    CreateArmVm,
    /// Download, verify and unpack the selected engine.
    InstallEngine,
    /// Stop the running download at the next read.
    CancelInstall,
    /// Try the selected engine again after a failure or cancel.
    RetryInstall,
    /// Result of an engine installation for a captured engine id.
    EngineInstalled {
        /// Engine selected when the download started.
        engine_id: String,
        /// Installation result.
        result: Result<(), AppError>,
    },
    /// Edit one field of the settings form.
    Edit(Field, String),
    /// Render the QEMU command for diagnostics.
    BuildCommand,
    /// Start the emulator for the configured VM.
    StartVm,
    /// Boot the attached installer even though an installed system exists.
    ConfirmInstallerBoot,
    /// Stay put instead of booting the installer over the installed system.
    /// A plain dismiss that neither ejects nor boots; also the dialog's
    /// Escape/backdrop message.
    CancelStartConfirm,
    /// Persist settings.toml.
    SaveSettings,
    /// Copy the currently visible log text to the clipboard.
    CopyLogsVisible,
    /// Copy the whole active log tab to the clipboard.
    CopyLogsAll,
    /// Copy any guest-tool command or path to the clipboard.
    CopyText(String),
    /// Write a redacted diagnostics bundle (zip) into the portable folder.
    ExportDiagnostics,
    /// Diagnostics bundle export finished: `Ok` carries the dialog
    /// payload (export outcome plus the non-`Ok` Doctor findings).
    DiagnosticsExported(Result<DiagnosticsDialogData, String>),
    /// Dismiss the post-export diagnostics dialog.
    CloseDiagnosticsExport,
    /// Open a local file or folder in the host's file manager.
    OpenPath(String),
    /// Show or hide the collapsible launcher log on the dashboard.
    ToggleLogs,
    /// Select a log tab (App, QEMU, Serial).
    LogTabSelected(crate::log_view::LogTab),
    /// Log search text as typed.
    LogQueryChanged(String),
    /// Toggle the errors-only log filter.
    LogErrorsOnly(bool),
    /// The log scroll viewport moved; carries the pixel distance from
    /// the end (`content_bottom - viewport_bottom`).
    LogScrolled(f32),
    /// Jump to the latest line: unfreeze, refollow, snap to the end.
    LogJumpLatest,
    /// Re-read the active file tab (and the vm-launch section on App).
    LogRefresh,
    /// Step the match pager by a signed delta (pages of visible lines).
    LogMatchesPage(i32),
    /// Off-thread tail read finished: the generation it was minted
    /// under, its tab, the bytes read, the file size observed and
    /// whether the read started at a line-aligned initial window.
    LogTailLoaded {
        /// Generation minted when the read was spawned.
        generation: u64,
        /// Tab the read belongs to.
        tab: crate::log_view::LogTab,
        /// Byte offset of the first byte read.
        start: u64,
        /// Bytes read.
        bytes: Vec<u8>,
        /// File size observed when read.
        file_size: u64,
        /// True for an initial window read (reseed), false for follow
        /// chunks (append at the tail offset).
        initial: bool,
    },
    /// Resize drag started on the log pane handle.
    LogResizeStart,
    /// Resize drag pointer moved to this local Y on the handle.
    LogResizeMove(f32),
    /// Resize drag ended; persist the height.
    LogResizeEnd,
    /// Double-click on the handle: back to the default height.
    LogResizeReset,
    /// Dismiss the large-copy confirmation modal.
    CloseLargeCopy,
    /// Copy the pending large log text anyway.
    CopyLargeAnyway,
    /// Pause or resume the log view (freezes the App view in place;
    /// ingest keeps appending underneath).
    Pause,
    /// Close the window.
    Exit,
    /// Result of the periodic GitHub release check: a candidate when a newer
    /// release exists for this OS, `None` when up to date.
    /// Result of a release check: the channel it ran for (a result from a
    /// channel the user switched away from is dropped) plus the outcome.
    UpdateCheckFinished {
        /// Channel the check ran on.
        channel: update_check::UpdateChannel,
        /// Candidate found, or the check failure.
        result: Result<Option<update_check::UpdateCandidate>, String>,
    },
    /// Result of the update download: the verified file in the update cache.
    UpdateDownloadFinished(Result<PathBuf, AppError>),
    /// Start downloading the available update.
    DownloadUpdate,
    /// Stage the downloaded update, spawn the install helper and quit.
    InstallUpdate,
    /// Stop the update download at the next chunk.
    CancelUpdateDownload,
    /// Hide the update card until a newer version is found.
    DismissUpdate,
    /// Star the project on GitHub: open the repository in the browser
    /// and record the starred state (the header star and the floating
    /// popup's star button both send this; opening counts as acting).
    StarOnGithub,
    /// Dismiss the floating GitHub-star popup ("Later" / close cross):
    /// starts its exit and refreshes the persisted cooldown stamp.
    DismissGithubStarPopup,
    /// Expand or collapse the floating update card.
    ToggleUpdateCard,
    /// Enable or disable the periodic update check.
    SetAutoUpdate(bool),
    /// Switch the launcher release channel used by update checks.
    SetUpdateChannel(crate::update_check::UpdateChannel),
    /// Result of fetching subscribed channels' catalogs beyond the current
    /// catalog channel, used only to evaluate engine update offers.
    EngineCatalogsRefreshed(Result<Vec<EngineRelease>, AppError>),
    /// Hide the engine update banner until a newer build is found.
    DismissEngineUpdate,
    /// Expand or collapse the engine update banner.
    ToggleEngineUpdateBanner,
    /// Open the candidate build on the Engine page.
    ViewEngineUpdate,
    /// Download (if needed) and apply the offered engine build.
    InstallEngineUpdate,
    /// Subscribe or unsubscribe one channel's engine updates.
    SetEngineUpdateChannel(Channel, bool),
    /// Show/focus the main window (tray Open item or tray icon click).
    TrayOpen,
    /// A tray interaction delivered by the event-driven tray subscription;
    /// translated to its concrete message against the current state.
    TrayEvent(crate::tray::TrayEvent),
    /// The window's close button was requested; intercepted so the
    /// hide-to-tray preference can keep the launcher running instead.
    WindowCloseRequested(iced::window::Id),
    /// Result of a true-hide attempt on the main window: `true` when
    /// the platform hid it, `false` when the handler should fall back
    /// to minimizing instead.
    WindowHiddenApplied(iced::window::Id, bool),
    /// Enable or disable hiding to the tray on window close.
    SetHideToTray(bool),
    /// Enable or disable launch-at-login (the `--background` entry).
    SetAutostartApp(bool),
    /// Enable or disable starting the VM when the app launches.
    SetAutostartVm(bool),
    /// Result of writing/removing the launch-at-login entry for the
    /// requested state (`enabled` is the state the attempt applied).
    AutostartFinished {
        /// The state the finished attempt applied.
        enabled: bool,
        /// The outcome: `Ok` when the entry now matches `enabled`.
        result: Result<(), String>,
    },
    /// Capture the guest screen into the host clipboard (tray item).
    TrayScreenshot,
    /// Result of a tray screenshot capture-and-copy run.
    TrayScreenshotFinished(Result<(), String>),
    /// Pick the data-folder migration destination with a native
    /// folder dialog (the Settings card's Browse button).
    PickDataDest,
    /// Data-folder destination text as typed (the picker's fallback).
    DataDestEdited(String),
    /// Switch "delete the old folder's data after the move": turning
    /// it on only opens the confirmation; turning it off clears both.
    ToggleDeleteOldData(bool),
    /// Ask to delete the old folder's data after the move (opens the
    /// inline confirmation in the Settings card).
    AskDeleteOldData,
    /// Confirm deleting the old folder's data after a verified move.
    ConfirmDeleteOldData,
    /// Dismiss the delete-old confirmation, keeping the old folder.
    CancelDeleteOldData,
    /// Start copying the data folder to the drafted destination.
    StartDataMigration,
    /// Cancel the running data-folder copy at the next chunk.
    CancelDataMigration,
    /// Result of a data-folder migration on a worker: the
    /// destination it targeted, whether the cancel flag stopped it,
    /// and the report or the failure message.
    DataMigrationFinished {
        /// Destination folder the migration targeted.
        dst: PathBuf,
        /// Whether the copy stopped on the cancel flag.
        cancelled: bool,
        /// Migration report on success, failure message otherwise.
        result: Result<crate::datamigrate::MigrationReport, String>,
    },
    /// Refresh the Settings host-integration card's cleanup plan.
    RefreshHostIntegration,
    /// Result of the host-integration cleanup-plan refresh.
    HostIntegrationLoaded(Result<reims_platform::host_mutations::CleanupPlan, String>),
    /// Ask to confirm the host-integration cleanup (opens the inline
    /// confirmation in the Settings card).
    AskHostIntegrationCleanup,
    /// Dismiss the host-integration cleanup confirmation.
    CancelHostIntegrationCleanup,
    /// Run the host-integration cleanup after confirmation.
    ConfirmHostIntegrationCleanup,
    /// Result of a host-integration cleanup run: the cleanup report and
    /// the refreshed plan, each or its failure message.
    HostIntegrationCleaned {
        /// Cleanup outcome.
        cleanup: Result<reims_platform::host_mutations::CleanupReport, String>,
        /// Refreshed plan after the cleanup attempt.
        plan: Result<reims_platform::host_mutations::CleanupPlan, String>,
    },
    /// The window was resized; carries the new size for responsive layouts.
    WindowResized(iced::Size),
    /// Open an app for a VM (`--launch-app` flag or the `launch_app` pipe
    /// request): `vm: None` targets the active VM.
    LaunchApp(crate::launch_app::LaunchIntent),
    /// The one-shot Stream VM start worker of a launch-app flow finished.
    LaunchAppVmStarted {
        /// Target VM folder name.
        vm: String,
        /// Worker outcome (the attach runs in the handler).
        result: Result<(), String>,
    },
    /// Install a host installer into a VM (`--install-app` flag or the
    /// `install_app` pipe request): `vm: None` targets the active VM.
    InstallApp(crate::launch_app::InstallIntent),
    /// Refresh the Settings "Shortcuts and file types" card summary.
    RefreshShortcuts,
    /// Result of loading the shortcut/association summary.
    ShortcutsLoaded(Result<crate::app_integration::ShortcutSummary, String>),
    /// Enable or disable per-app host shortcuts (enable applies all, disable
    /// removes every owned app shortcut; file associations are untouched).
    ShortcutsSetShortcuts(bool),
    /// Create (`create = true`) or remove one app's shortcut.
    ShortcutsSetAppShortcut {
        /// App bundle identifier.
        bundle: String,
        /// Whether to create (true) or remove (false) the shortcut.
        create: bool,
    },
    /// Apply or remove installer file associations.
    ShortcutsSetAssociations(bool),
    /// Ask to confirm removing every manifest-owned shortcut and association.
    ShortcutsAskRemoveAll,
    /// Dismiss the remove-all confirmation.
    ShortcutsRemoveAllCancel,
    /// Remove every manifest-owned shortcut and association after confirming.
    ShortcutsRemoveAllConfirm,
    /// Re-apply recorded entries with the current launcher and icons.
    ShortcutsRepair,
    /// Result of a shortcut/association action.
    ShortcutsActionDone {
        /// Which action ran (drives the success notice).
        action: crate::state::ShortcutAction,
        /// Batch result or a fatal error message.
        result: crate::state::ShortcutActionOutcome,
    },
    /// Owned shortcut cleanup after an app uninstall finished.
    AppsShortcutRetired {
        /// Whether a record was removed, or the cleanup failure.
        result: Result<bool, String>,
    },
}
