//! VM form/runtime state, plus snapshot, suspend, preview, installer and
//! engine-install sub-states.

use super::Modal;
use super::job::Load;
use super::setup::{InstallerKind, InstallerState};
use crate::screen;
use crate::snapshot;
use crate::suspend;
use reims_core::prelude::{
    ClipboardPolicy, DiskBus, DiskCache, GraphicsMode, KeymapConfig, NetworkMode,
};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;

/// VM form values being edited in the wizard and Settings.
pub(crate) struct VmFormState {
    pub(crate) macos_version: String,
    pub(crate) ram: String,
    pub(crate) vcpus: String,
    pub(crate) disk_size_gib: String,
    /// Per-VM storage folder typed or picked in Configure; empty uses
    /// the default inside the portable root.
    pub(crate) storage_dir_draft: String,
    pub(crate) resolution: String,
    pub(crate) bridge_port: String,
    pub(crate) qmp_port: String,
    /// Forward the guest's SSH port on this host alone (127.0.0.1:2222).
    pub(crate) forward_ssh: bool,
    /// Forward the guest's file sharing on every host interface (0.0.0.0:1445).
    pub(crate) forward_smb: bool,
    /// Forward the guest's Screen Sharing on every host interface (0.0.0.0:5900).
    pub(crate) forward_screen_sharing: bool,
    /// How the guest reaches the host network (NAT, bridged via a
    /// physical uplink, or off), seeded from the saved VM's effective
    /// network config; the wizard tabs and the dashboard network card
    /// both choose it.
    pub(crate) network_mode: NetworkMode,
    /// The picked bridge uplink adapter GUID (`{...}` form), when one
    /// was picked (or seeded from the saved config as the last pick).
    pub(crate) network_uplink_guid: Option<String>,
    /// User-visible name of the picked uplink, kept beside the GUID so
    /// the pickers can show the choice even when the adapter list no
    /// longer contains it.
    pub(crate) network_uplink_name: Option<String>,
    /// Run the recovery-only unattended install (`[autoinstall]` in
    /// `vm.toml`): erase the disk in Recovery and start `startosinstall`,
    /// then hand over at Setup Assistant. Off by default.
    pub(crate) autoinstall_enabled: bool,
    /// Guest language tag picked in Recovery (default `en-US`); typing
    /// uses the US layout regardless, so this only chooses the screen.
    pub(crate) autoinstall_guest_lang: String,
    /// Apple's license terms accepted for the unattended install. The
    /// contract refuses an `[autoinstall]` table without it, and the
    /// runner's Preflight pauses without it too.
    pub(crate) autoinstall_sla_accepted: bool,
    /// Create the guest account offline from a REIMSPROV image at
    /// creation (`[provision]` in `vm.toml`). Off by default.
    pub(crate) provision_enabled: bool,
    /// Full name for the provisioned guest account, as typed.
    pub(crate) provision_full_name: String,
    /// Account name for the provisioned guest account, as typed
    /// (normalized to lowercase when the intent is built).
    pub(crate) provision_account_name: String,
    /// Guest password for offline provisioning, as typed in the
    /// masked wizard field. In-memory only: it rides the creation job
    /// to derive the image's shadow hash and is never persisted.
    pub(crate) provision_password: String,
    /// Appearance preference applied by the provision script.
    pub(crate) provision_appearance: reims_core::contracts::ProvisionAppearance,
    /// Apple's license terms accepted for offline provisioning. The
    /// contract refuses a `[provision]` table without it. Never
    /// pre-checked.
    pub(crate) provision_sla_accepted: bool,
    /// Keep the guest window at the guest resolution's aspect ratio.
    pub(crate) lock_aspect_ratio: bool,
    /// How many displays the guest has (1 to 4); every display uses the
    /// one stored resolution for now.
    pub(crate) displays: u32,
    /// Resolve the guest resolution from the target display at every start.
    pub(crate) auto_resolution: bool,
    /// Start with the guest window borderless.
    pub(crate) borderless: bool,
    /// Forward files dropped onto the engine window into the guest
    /// (seeded from the saved config; the engine sees the report env
    /// at start only on a `host-drop`-capable bundle).
    pub(crate) drop_to_guest: bool,
    /// Bridge Windows IME text into the guest (Windows host only;
    /// default off — see `VmConfig::ime_bridge`).
    pub(crate) ime_bridge: bool,
    /// Serve and maintain the guest tools for this VM (default on, see
    /// `VmConfig::guest_tools`). Off stops the automation without
    /// uninstalling anything already in the guest.
    pub(crate) guest_tools: bool,
    /// Clipboard sync policy (enabled, direction, per-kind toggles),
    /// seeded from the saved VM's effective policy at boot — the whole
    /// policy rides the form like the keymap does.
    pub(crate) clipboard: ClipboardPolicy,
    /// Clipboard size-limit drafts in MiB, as typed in the Settings
    /// clipboard card; the Save button converts them to bytes and
    /// persists them into the policy (the contract ranges validate).
    pub(crate) clipboard_limit_text_mib: String,
    pub(crate) clipboard_limit_image_mib: String,
    pub(crate) clipboard_limit_files_mib: String,
    /// Whether verbose boot (`-v`) is enabled (seeded from the saved
    /// config; the Settings machine card toggles it).
    pub(crate) verbose: bool,
    /// Guest MAC address as typed in the Settings machine card
    /// (seeded from the saved config; the Save button persists it).
    pub(crate) mac: String,
    /// Additional USB passthrough draft (`VID:PID`) as typed in the
    /// Settings machine card; the saved list itself lives in the VM
    /// config, like the forwards list does.
    pub(crate) usb_draft: String,
    /// Target display name as typed in the Settings display card
    /// (empty = follow the primary display; seeded from the saved
    /// config, persisted by the display-settings saver).
    pub(crate) target_display: String,
    /// New-shared-folder draft as typed: id, portable-relative path
    /// and guest writability; the saved list lives in the VM config.
    pub(crate) shared_folder_id_draft: String,
    pub(crate) shared_folder_path_draft: String,
    pub(crate) shared_folder_writable_draft: bool,
    /// Whether the VM gets sound devices (seeded from the saved config;
    /// the Settings card toggles it, the wizard keeps the default).
    pub(crate) audio: bool,
    /// The graphics adapter mode (seeded from the saved config; the
    /// Settings card chooses Reims/Safe Mode, never Lavapipe).
    pub(crate) graphics: GraphicsMode,
    /// The system disk controller (seeded from the saved config; the
    /// Settings card chooses NVMe/SATA).
    pub(crate) disk_bus: DiskBus,
    /// Prefer extended L2 entries at disk creation (the wizard checkbox
    /// under the disk slider; seeded from the saved config).
    pub(crate) disk_extended_l2: bool,
    /// The system disk cache (seeded from the saved config; the
    /// Settings card chooses it, the wizard keeps the default).
    pub(crate) disk_cache: DiskCache,
    /// Pass a raw host disk through instead of importing an image file
    /// (the wizard's ExistingDisk branch toggle; the Settings VM card
    /// edits the saved backing with the same switch).
    pub(crate) raw_disk_passthrough: bool,
    /// Raw device path as typed or picked (the manual fallback beside
    /// the probed candidate list); seeded from the saved config and
    /// saved by the Settings card's Save action.
    pub(crate) raw_disk_path_draft: String,
    /// Candidates from the last raw-disk probe, for the select.
    pub(crate) raw_disk_candidates: Vec<reims_platform::RawDiskCandidate>,
    /// A raw-disk probe is running on a worker thread.
    pub(crate) raw_disks_probing: bool,
    /// Per-modifier mapping for host key chords sent to the guest, as
    /// chosen in the wizard (preset) or Settings (per-modifier rows).
    pub(crate) keymap: KeymapConfig,
    /// Session-only: the user picked the Custom preset tab, so it stays
    /// selected (and the bindings editors stay the focus) even while the
    /// keymap still equals a preset. Never persisted — the saved config
    /// is only modifiers + bindings. cleared by a Raw/Mac preset click.
    pub(crate) keymap_custom_forced: bool,
    /// Per-VM binding editor rows `(host, guest)` as typed, including
    /// not-yet-valid rows; persisted bindings derive from the valid
    /// rows. Seeded from the saved VM's keymap at boot.
    pub(crate) keymap_binding_drafts: Vec<(String, String)>,
    pub(crate) post_install_applied: bool,
    /// The VM exists; the user still has to perform the Recovery steps.
    pub(crate) vm_created: bool,
    /// At most one blocking overlay, so its precedence is never implicit.
    pub(crate) modal: Option<Modal>,
}

/// Runtime state of the configured VM process.
pub(crate) struct VmRuntimeState {
    /// Name of the active VM: its `vms/<name>` directory and the identity
    /// every config, ctl and bridge call addresses it by.
    pub(crate) name: String,
    pub(crate) launched: bool,
    pub(crate) launch_error: Option<String>,
    /// Last QMP status reply for the running VM.
    pub(crate) status: Option<String>,
    /// Wall-clock time of the last successful VM start, for the uptime label.
    pub(crate) started_at: Option<std::time::Instant>,
    /// Consecutive liveness checks that found no QEMU process. A single missed
    /// probe must never flip the badge while the guest is actually running.
    pub(crate) liveness_misses: u8,
    /// QEMU pid cached for guest-window work; cleared when the VM stops.
    pub(crate) window_pid: Option<u32>,
    /// Engine guest window found for `window_pid`, when it has appeared.
    pub(crate) guest_window: Option<reims_platform::GuestWindowHandle>,
    /// Whether the borderless style was applied to `guest_window`.
    pub(crate) borderless_applied: bool,
    /// Whether `guest_window` was verified borderless-fullscreen. The
    /// tick derives this from the platform fact check every tick while
    /// fullscreen is desired, so a fullscreen set by another actor (the
    /// engine, a headless CLI) is adopted instead of fought.
    pub(crate) fullscreen_applied: bool,
    /// Desired fullscreen state (dashboard/tray/hotkey toggle). The
    /// tick applies it idempotently; survives a VM stop so a restart
    /// re-enters fullscreen, like the borderless config.
    pub(crate) fullscreen_on: bool,
    /// Last observed guest-window client size, for aspect-lock settling.
    pub(crate) aspect_size: Option<(u32, u32)>,
    /// Ticks the client size has been unchanged; aspect snaps only once
    /// the resize has settled, never mid-drag.
    pub(crate) aspect_stable: u8,
    /// Generation of the current boot, bumped exactly once per stop
    /// transition by [`VmRuntimeState::mark_stopped`] so a discovery
    /// probe launched for the previous boot cannot store its (now
    /// stale) pid/window into the next one. Probes carry the generation
    /// they were launched under; only a matching generation may land
    /// (see the tick handler). The tick's not-launched branch only
    /// clears state idempotently and never bumps.
    pub(crate) window_generation: u64,
    /// A blocking guest-window discovery probe is in flight (pid/window
    /// lookup runs off the UI thread; see `Message::GuestWindowDiscovered`).
    pub(crate) window_discovery_pending: bool,
    /// Earliest tick at which the next discovery probe may start.
    pub(crate) window_next_probe_tick: u64,
    /// Test seam: forces the liveness probe without spawning a real guest.
    #[cfg(test)]
    pub(crate) liveness_override: Option<bool>,
    /// A VM restart / force-stop / delete confirmation is waiting in the
    /// dashboard dialog, if any.
    pub(crate) vm_confirm: Option<VmConfirm>,
    /// Keep the VM's files (`vms/<name>`) when deleting it; the registration
    /// and saved state go away either way. Bound to the dashboard switch.
    pub(crate) delete_keep_files: bool,
    /// A VM deletion is running on a worker thread.
    pub(crate) deleting: bool,
}

/// A VM lifecycle operation waiting for confirmation in the dashboard dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VmConfirm {
    /// Delete the VM (with or without its files, per `delete_keep_files`).
    Delete,
    /// Power the running VM off at once, without a graceful shutdown.
    ForceStop,
    /// Save the unsafe disk cache, which skips host-side flushing.
    DiskCacheUnsafe,
}

impl VmRuntimeState {
    /// Clears the cached guest-window state (pid, window, borderless,
    /// fullscreen and aspect tracking) for a runtime reset.
    ///
    /// Deliberately does *not* bump `window_generation`: bumping is the
    /// stop transition's job ([`VmRuntimeState::mark_stopped`]), because
    /// a generation bump invalidates every in-flight probe. The dead-pid
    /// reset inside the apply path uses this helper while the VM is
    /// still launched, and a legitimately in-flight probe for the
    /// current boot must still be allowed to land afterwards.
    ///
    /// The platform-side style saved for the cached window is forgotten
    /// first (capture before clearing), so no saved entry leaks for a
    /// window this launcher no longer tracks. The dead-pid branch in
    /// the apply path reaches the same forget through this helper.
    pub(crate) fn clear_guest_window_state(&mut self) {
        if let Some(handle) = self.guest_window {
            // Restore an applied fullscreen BEFORE forgetting: the
            // platform forget drops the saved placement the restore
            // needs. The fact check guards the toggle (which flips):
            // a window already exited externally must not be
            // re-entered here. Best effort — a dead window just fails.
            if self.fullscreen_applied && reims_platform::is_fullscreen(&handle) {
                let _ = reims_platform::toggle_fullscreen(&handle);
            }
            reims_platform::forget_saved_window_style(&handle);
        }
        self.window_pid = None;
        self.guest_window = None;
        self.borderless_applied = false;
        self.fullscreen_applied = false;
        self.aspect_size = None;
        self.aspect_stable = 0;
    }

    /// Marks the VM stopped: the one stop transition every
    /// `launched = false` site funnels through. Bumps the window
    /// generation exactly once (invalidating any in-flight discovery
    /// probe from this boot), clears the cached guest-window state
    /// (forgetting its saved platform style), and resets discovery
    /// scheduling. Callers keep their own stopped-state fields
    /// (`started_at`, status, liveness) as they already do.
    pub(crate) fn mark_stopped(&mut self) {
        self.launched = false;
        self.window_generation = self.window_generation.wrapping_add(1);
        self.clear_guest_window_state();
        self.window_discovery_pending = false;
        self.window_next_probe_tick = 0;
    }
}

/// Internal disk snapshots and compaction of the stopped VM.
pub(crate) struct SnapshotUiState {
    /// Internal disk snapshots, newest first once loaded.
    pub(crate) list: Load<snapshot::SnapshotList>,
    /// Optional user-chosen name for the next snapshot.
    pub(crate) name: String,
    /// Restore/delete awaiting confirmation in the dashboard dialog.
    pub(crate) confirm: Option<SnapshotConfirm>,
    /// Starting would boot the attached installer over an installed system;
    /// the dashboard dialog is waiting for the user's choice.
    pub(crate) start_confirm_installer: bool,
    /// A create/restore/delete operation is running.
    pub(crate) busy: bool,
    /// A disk compaction is running.
    pub(crate) compacting: bool,
    /// Compaction progress in permille, polled into the busy toast by ticks.
    pub(crate) compact_progress: Arc<AtomicU64>,
    /// The resize dialog is waiting in the dashboard, if any.
    pub(crate) resize_open: bool,
    /// The resize dialog's size draft as typed (`256G`, `+64G`, ...).
    pub(crate) resize_draft: String,
    /// A disk resize is running.
    pub(crate) resizing: bool,
    /// The host-grown disk whose guest APFS expansion is still pending.
    pub(crate) pending_resize: Option<PendingResizeView>,
    /// Enable extended L2 entries on the next compaction (the checkbox
    /// beside Compact; seeded from the loaded image's own setting or
    /// the saved preference whenever the snapshot list reloads).
    pub(crate) extended_l2: bool,
    /// Compress clusters with zstd on the next compaction (per-run checkbox,
    /// never persisted in `vm.toml`).
    pub(crate) compress: bool,
    /// A guest trim (`shrink_preflight`/`shrink`) is running.
    pub(crate) trim_busy: bool,
    /// Last guest trim outcome for the active VM, shown on the card.
    pub(crate) trim_last: Option<(String, crate::disk::TrimOutcome)>,
}

/// A pending guest APFS expansion as the dashboard shows it: the marker
/// beside the disk plus the size the disk currently reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingResizeView {
    /// Guest-visible disk size when the marker was loaded.
    pub current_bytes: u64,
    /// The marker itself (`old_virtual_bytes` -> `new_virtual_bytes`).
    pub marker: crate::disk::PendingResize,
}

/// A snapshot operation waiting for confirmation in the dashboard dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SnapshotConfirm {
    /// Roll the disk back to this snapshot.
    Restore(String),
    /// Delete this snapshot.
    Delete(String),
}

/// Sealed live state of a suspended VM and its migration progress.
pub(crate) struct SuspendUiState {
    pub(crate) info: Option<suspend::SuspendInfo>,
    /// A suspend or resume migration is running.
    pub(crate) busy: bool,
    /// Migration progress in permille, polled into the busy toast by ticks.
    pub(crate) progress: Arc<AtomicU64>,
    /// Whether the selected engine advertises live migration (`vm-suspend`).
    pub(crate) supported: bool,
}

impl VmFormState {
    /// The `[network]` intent these form fields ask for: NAT is exactly
    /// the contract default (stored as "absent", so a default VM's file
    /// stays byte-for-byte what it was before the field existed);
    /// bridge/off carry the mode with the picked uplink's GUID and
    /// name snapshot. The management MAC is deliberately absent: it is
    /// minted at the first bridge/off start (or by the settings
    /// setter), never invented by the form. Contract validation judges
    /// the intent (bridge without a GUID is refused, never stored).
    pub(crate) fn network_config(&self) -> reims_core::contracts::NetworkConfig {
        match self.network_mode {
            NetworkMode::Nat => reims_core::contracts::NetworkConfig::nat(),
            mode => reims_core::contracts::NetworkConfig {
                mode,
                uplink_guid: self.network_uplink_guid.clone(),
                uplink_name: self.network_uplink_name.clone(),
                mgmt_mac: None,
            },
        }
    }

    /// The `[autoinstall]` intent these form fields ask for: present only
    /// while the toggle is on, in recovery-only mode, with the typed
    /// guest language (the contract default when blank) and the SLA
    /// checkbox as accepted or not. Contract validation judges the pair
    /// (an enabled install without the SLA is refused, never stored).
    pub(crate) fn autoinstall_config(&self) -> Option<reims_core::contracts::AutoInstallConfig> {
        if !self.autoinstall_enabled {
            return None;
        }
        let guest_lang = self.autoinstall_guest_lang.trim();
        let guest_lang = if guest_lang.is_empty() {
            reims_core::contracts::DEFAULT_GUEST_LANG.to_owned()
        } else {
            guest_lang.to_owned()
        };
        Some(reims_core::contracts::AutoInstallConfig {
            mode: reims_core::contracts::AutoInstallMode::RecoveryOnly,
            guest_lang,
            sla_accepted: self.autoinstall_sla_accepted,
        })
    }

    /// The `[provision]` intent these form fields ask for: present only
    /// while the toggle is on, with the full name trimmed and the
    /// account name trimmed + lowercased (the generator's
    /// normalization), the picked appearance, the SLA checkbox as
    /// accepted or not, and state `Staged` (a freshly generated image
    /// awaits its first boot). The password is deliberately absent —
    /// it rides the creation job separately, in memory only.
    /// Contract validation judges the intent (an enabled provisioning
    /// without the SLA, or with a malformed account, is refused).
    pub(crate) fn provision_config(&self) -> Option<reims_core::contracts::StoredProvision> {
        if !self.provision_enabled {
            return None;
        }
        Some(reims_core::contracts::StoredProvision {
            full_name: self.provision_full_name.trim().to_owned(),
            account_name: self.provision_account_name.trim().to_ascii_lowercase(),
            appearance: self.provision_appearance,
            sla_accepted: self.provision_sla_accepted,
            state: reims_core::contracts::ProvisionState::Staged,
        })
    }
}

/// Dashboard state of the unattended (recovery-only) install: the last
/// worker snapshot the tick adopted, the VM it belongs to and whether a
/// worker may still be driving (running, or parked at the runner's gate).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AutoinstallUiState {
    /// Last adopted worker status; `None` before the first poll/seed.
    pub(crate) snapshot: Option<crate::autoinstall::StatusView>,
    /// Folder name of the VM the snapshot belongs to.
    pub(crate) vm_name: String,
    /// A worker is running or gate-paused, so the tick keeps polling it
    /// and the fast tick stays on; cleared at every resting stage.
    pub(crate) busy: bool,
}

impl AutoinstallUiState {
    pub(crate) fn new(vm_name: impl Into<String>) -> Self {
        Self {
            snapshot: None,
            vm_name: vm_name.into(),
            busy: false,
        }
    }

    /// Whether the adopted snapshot is actively driving the guest.
    pub(crate) fn is_running(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|view| view.status == crate::autoinstall::RunStatus::Running)
    }

    /// Adopts one worker snapshot (tick poll / progress message). Busy
    /// follows the view alone: running views and gate-paused views (a
    /// runnable stage parked by the pause flag) stay busy, while the
    /// resting stages — Setup Assistant, paused-for-user, terminal
    /// states — are done until the user acts again.
    pub(crate) fn apply_view(
        &mut self,
        vm_name: impl Into<String>,
        view: crate::autoinstall::StatusView,
    ) {
        use crate::autoinstall::{RunStatus, Stage};

        self.busy = match view.status {
            RunStatus::Running => true,
            RunStatus::Paused => matches!(
                view.stage,
                Stage::Preflight
                    | Stage::BootRecovery
                    | Stage::OfflineTerminal
                    | Stage::InstallWait
                    | Stage::FinishInstall
            ),
            RunStatus::Idle | RunStatus::Completed | RunStatus::Failed | RunStatus::Stopped => {
                false
            }
        };
        self.vm_name = vm_name.into();
        self.snapshot = Some(view);
    }
}

/// Last QMP screen dump backing the dashboard preview.
pub(crate) struct PreviewState {
    /// Kept while stopped so the preview stays useful.
    pub(crate) frame: Option<screen::Frame>,
    /// Whether a screen capture is already running.
    pub(crate) busy: bool,
    /// Why the last screen capture failed, shown as a quiet hint.
    pub(crate) error: Option<String>,
    /// When the last screen capture was spawned; the tick gates the
    /// next screendump on a minimum interval from this stamp.
    pub(crate) last_capture: Option<std::time::Instant>,
}

/// Automatic macOS installer preparation (distinct from engine installs).
pub(crate) struct InstallerUiState {
    pub(crate) state: InstallerState,
    pub(crate) kind: InstallerKind,
    pub(crate) source: String,
    pub(crate) done: Arc<AtomicU64>,
    pub(crate) total: Arc<AtomicU64>,
    pub(crate) progress: u64,
    pub(crate) progress_total: u64,
}

/// Progress of importing an existing disk into a fresh VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DiskImportState {
    /// No import has been requested.
    Idle,
    /// `qemu-img convert` is copying the source into the VM folder.
    Running,
    /// `disk.qcow2` is in place and verified.
    Ready,
    /// The preflight or the conversion failed.
    Failed(String),
}

impl DiskImportState {
    pub(crate) const fn ready(&self) -> bool {
        matches!(self, Self::Ready)
    }
}

/// Existing-disk import of the wizard (distinct from installer prep):
/// progress and cancellation ride `Arc` atomics into the worker like the
/// engine install's cancel, so the buttons and the progress line never
/// need a second channel.
pub(crate) struct DiskImportUiState {
    pub(crate) state: DiskImportState,
    /// Convert progress in permille, written by the import worker.
    pub(crate) progress: Arc<AtomicU64>,
    /// Cancellation flag checked by the import worker between reads.
    pub(crate) cancel: Arc<AtomicBool>,
}

/// One lifecycle operation the Machines page runs against a VM by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VmOpKind {
    /// Register and start the VM.
    Start,
    /// Gracefully stop the VM.
    Stop,
    /// Rewrite the system disk without its freed clusters.
    Compact,
    /// Delete the VM folder and its registration.
    Delete,
    /// Clone the VM as a CoW overlay on its disk.
    Clone,
    /// Create one disk snapshot.
    SnapshotCreate,
    /// Roll the disk back to one snapshot.
    SnapshotRestore,
    /// Delete one snapshot.
    SnapshotDelete,
    /// Download/prepare the macOS installer image.
    PrepareInstaller,
    /// Copy the VM's large files to another storage folder.
    MoveStorage,
}

/// A snapshot restore/delete waiting for confirmation on the Machines page,
/// by VM name, operation and snapshot tag (the list-page counterpart of
/// [`SnapshotConfirm`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VmSnapshotConfirm {
    /// Folder name of the VM owning the snapshot.
    pub vm_name: String,
    /// Which snapshot operation awaits confirmation.
    pub op: crate::snapshot::SnapshotOp,
    /// Snapshot tag the operation names.
    pub tag: String,
}

/// A clone waiting for its new name on the Machines page: the source VM
/// and the name draft as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VmCloneConfirm {
    /// Folder name of the VM being cloned.
    pub source: String,
    /// New VM name draft as typed (seeded with the default clone name).
    pub draft: String,
}

/// The Machines-page storage-move modal: destination draft, worker
/// progress/cancel atomics, and the last refusal/error kept beside it.
pub(crate) struct VmStorageMoveUiState {
    /// Folder name of the VM whose storage is moving.
    pub(crate) vm_name: String,
    /// Storage base draft as typed or picked (empty = default folder).
    pub(crate) draft: String,
    /// A copy worker is running; fields are locked while true.
    pub(crate) running: bool,
    /// Bytes copied so far, written by the worker's progress callback.
    pub(crate) copied: Arc<AtomicU64>,
    /// Total bytes planned, written by the same callback.
    pub(crate) total: Arc<AtomicU64>,
    /// Cancellation flag checked by the copy worker between chunks.
    pub(crate) cancel: Arc<AtomicBool>,
    /// Why the last attempt failed or was refused, shown in the modal.
    pub(crate) error: Option<String>,
}

/// Machines-page state: the scanned inventory plus per-VM operation,
/// expansion and lazily loaded image/snapshot details, all keyed by folder
/// name so several VMs' background work never collides.
pub(crate) struct VmManagerUiState {
    /// The scanned inventory, busy while a scan runs.
    pub(crate) list: Load<Vec<crate::vm_inventory::VmEntry>>,
    /// Cards whose Images section is expanded.
    pub(crate) expanded: std::collections::BTreeSet<String>,
    /// Cards whose VM settings section is expanded (active VM only).
    pub(crate) settings_expanded: std::collections::BTreeSet<String>,
    /// The operation running per VM name, while one is in flight.
    pub(crate) busy: std::collections::BTreeMap<String, VmOpKind>,
    /// Compaction progress (permille) per VM name.
    pub(crate) progress: std::collections::BTreeMap<String, Arc<AtomicU64>>,
    /// A VM deletion waiting for confirmation, if any.
    pub(crate) confirm_delete: Option<String>,
    /// A clone waiting for its new-name confirmation, if any.
    pub(crate) clone: Option<VmCloneConfirm>,
    /// The storage-move modal, if open.
    pub(crate) storage_move: Option<VmStorageMoveUiState>,
    /// A snapshot restore/delete waiting for confirmation, if any.
    pub(crate) snapshot_confirm: Option<VmSnapshotConfirm>,
    /// Lazily loaded `qemu-img info` per VM name.
    pub(crate) images: std::collections::BTreeMap<String, Load<crate::qimg::Qcow2Info>>,
    /// The stamp each loaded images entry was read under, for invalidation.
    pub(crate) image_stamps: std::collections::BTreeMap<String, crate::vm_inventory::ImageStamp>,
    /// Lazily loaded snapshot lists per VM name.
    pub(crate) snapshots: std::collections::BTreeMap<String, Load<snapshot::SnapshotList>>,
    /// The card whose overflow popover is open, if any.
    pub(crate) overflow: Option<String>,
}

impl Default for VmManagerUiState {
    fn default() -> Self {
        Self {
            list: Load::Idle,
            expanded: std::collections::BTreeSet::new(),
            settings_expanded: std::collections::BTreeSet::new(),
            busy: std::collections::BTreeMap::new(),
            progress: std::collections::BTreeMap::new(),
            confirm_delete: None,
            clone: None,
            storage_move: None,
            snapshot_confirm: None,
            images: std::collections::BTreeMap::new(),
            image_stamps: std::collections::BTreeMap::new(),
            snapshots: std::collections::BTreeMap::new(),
            overflow: None,
        }
    }
}

/// Download/unpack of the selected engine bundle.
pub(crate) struct EngineInstallState {
    pub(crate) installing: bool,
    pub(crate) failed: bool,
    pub(crate) cancel: Arc<AtomicBool>,
    pub(crate) counter: Arc<AtomicU64>,
    pub(crate) downloaded: u64,
    pub(crate) total: u64,
}
