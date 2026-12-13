//! VM form/runtime state, plus snapshot, suspend, preview, installer and
//! engine-install sub-states.

use super::Modal;
use super::job::Load;
use super::setup::{InstallerKind, InstallerState};
use crate::screen;
use crate::snapshot;
use crate::suspend;
use reims_core::prelude::{ClipboardPolicy, DiskBus, GraphicsMode, KeymapConfig};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;

/// VM form values being edited in the wizard and Settings.
pub(crate) struct VmFormState {
    pub(crate) macos_version: String,
    pub(crate) ram: String,
    pub(crate) vcpus: String,
    pub(crate) disk_size_gib: String,
    pub(crate) resolution: String,
    pub(crate) bridge_port: String,
    pub(crate) qmp_port: String,
    /// Forward the guest's SSH port on this host alone (127.0.0.1:2222).
    pub(crate) forward_ssh: bool,
    /// Forward the guest's file sharing on every host interface (0.0.0.0:1445).
    pub(crate) forward_smb: bool,
    /// Forward the guest's Screen Sharing on every host interface (0.0.0.0:5900).
    pub(crate) forward_screen_sharing: bool,
    /// Type the guest-tools bootstrap automatically at the first start of the
    /// installed system, instead of leaving it to a manual copy-paste.
    pub(crate) auto_guest_setup: bool,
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
    /// Create one disk snapshot.
    SnapshotCreate,
    /// Roll the disk back to one snapshot.
    SnapshotRestore,
    /// Delete one snapshot.
    SnapshotDelete,
    /// Download/prepare the macOS installer image.
    PrepareInstaller,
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
