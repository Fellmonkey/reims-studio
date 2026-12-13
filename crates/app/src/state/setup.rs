//! Wizard/setup-related types: catalog origin, VM creation inputs, host diagnosis,
//! installer source/state and the editable settings-form fields.

use crate::gpu_probe;
use crate::host_setup;
use reims_core::prelude::{ClipboardPolicy, DiskBus, GraphicsMode, KeymapConfig};
use reims_platform::PreflightReport;
use std::path::PathBuf;

/// Where the current catalog came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CatalogState {
    /// Not loaded yet.
    Empty,
    /// Loaded from the portable folder.
    Cached,
    /// Downloaded from the GitHub release.
    Remote,
}

/// Inputs needed to create a VM on a background task.
#[derive(Debug, Clone)]
pub(crate) struct VmCreateJob {
    pub(crate) root: PathBuf,
    pub(crate) name: String,
    pub(crate) ram: String,
    pub(crate) vcpus: String,
    pub(crate) disk_size_gib: String,
    pub(crate) resolution: String,
    pub(crate) token: String,
    pub(crate) bridge_port: String,
    /// The forwarded host ports the creation form asked for.
    pub(crate) forwards: Vec<reims_core::prelude::GuestForward>,
    /// Type the guest-tools bootstrap automatically at the installed
    /// system's first start.
    pub(crate) auto_guest_setup: bool,
    pub(crate) lock_aspect_ratio: bool,
    /// How many displays the guest has (1 to 4).
    pub(crate) displays: u32,
    pub(crate) auto_resolution: bool,
    pub(crate) borderless: bool,
    /// Files dropped onto the engine window go to the guest.
    pub(crate) drop_to_guest: bool,
    /// Windows IME bridge chosen in the wizard/settings form.
    pub(crate) ime_bridge: bool,
    /// Clipboard sync policy chosen in the wizard.
    pub(crate) clipboard: ClipboardPolicy,
    /// Per-modifier mapping for host key chords sent to the guest.
    pub(crate) keymap: KeymapConfig,
    /// Import this existing disk image (the wizard's ExistingDisk
    /// source) instead of creating a fresh system disk: the import runs
    /// after creation, before the first start, and the provision step
    /// skips fresh-disk creation so no placeholder disk exists yet.
    pub(crate) disk_import: Option<PathBuf>,
    /// Whether the VM gets sound devices at registration.
    pub(crate) audio: bool,
    /// The graphics adapter mode chosen for the VM.
    pub(crate) graphics: GraphicsMode,
    /// The system disk controller chosen for the VM.
    pub(crate) disk_bus: DiskBus,
    pub(crate) engine_id: String,
    /// Locale captured at job creation, for worker-thread error wording.
    pub(crate) locale: crate::i18n::Locale,
}

/// Everything the background Doctor run learned about this host.
#[derive(Debug, Clone)]
pub(crate) struct Diagnosis {
    pub(crate) report: PreflightReport,
    pub(crate) gpus: Vec<gpu_probe::Gpu>,
    pub(crate) auto_gpu: Option<gpu_probe::GpuChoice>,
    pub(crate) gpu_probe_ok: bool,
    pub(crate) fixes: Vec<host_setup::HostFix>,
    pub(crate) whpx_pending_reboot: bool,
    pub(crate) available_memory_mib: u64,
    pub(crate) logical_cpus: usize,
    pub(crate) physical_cpus: usize,
    pub(crate) screen_resolution: Option<(u32, u32)>,
}

/// Where the macOS installer image comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstallerKind {
    /// Apple's recovery image, which downloads the newest macOS (~1 GB).
    Online,
    /// An exact release, fully offline (13-20 GB).
    Offline,
    /// An image the user already has.
    Custom,
    /// An already-installed system disk image the user already has
    /// (qcow2, raw or VMDK): imported (converted) into the VM folder,
    /// never downloaded, and no macOS version is asked for.
    ExistingDisk,
}

/// Progress of the automatic macOS installer preparation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InstallerState {
    /// No installer has been requested.
    Idle,
    /// `reims-util` is downloading Apple's recovery image.
    Downloading(String),
    /// `installer.img` is attached to the VM.
    Ready,
    /// The download or DMG conversion failed.
    Failed(String),
}

impl InstallerState {
    pub(crate) const fn ready(&self) -> bool {
        matches!(self, Self::Ready)
    }
}

/// One editable field of the settings form.
///
/// Every text widget reports `Message::Edit(field, value)`, so validation and
/// persistence never need to know which widget produced the edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    /// Target macOS version.
    MacVersion,
    /// VM name.
    VmName,
    /// Guest RAM in MiB.
    Ram,
    /// vCPU count.
    Vcpus,
    /// System disk size in GiB.
    DiskSize,
    /// Guest resolution as `WIDTHxHEIGHT`.
    Resolution,
    /// Guest bridge port.
    BridgePort,
    /// Local QMP port.
    QmpPort,
    /// Vulkan GPU selection passed to QEMU.
    GpuSelect,
    /// Path of a user-supplied installer image.
    InstallerSource,
    /// Optional name for the next disk snapshot.
    SnapshotName,
    /// Target size in the disk-resize dialog (`256G` or `+64G`).
    ResizeSize,
    /// Clipboard text size limit in MiB (Settings clipboard card).
    ClipboardLimitText,
    /// Clipboard image size limit in MiB (Settings clipboard card).
    ClipboardLimitImage,
    /// Clipboard files size limit in MiB (Settings clipboard card).
    ClipboardLimitFiles,
    /// Guest MAC address (Settings machine card).
    Mac,
    /// New USB passthrough draft (`VID:PID`, Settings machine card).
    UsbDraft,
    /// Target display name (Settings display card; empty = unset).
    TargetDisplay,
    /// New shared folder's id (Settings display card).
    SharedFolderId,
    /// New shared folder's portable-relative path (display card).
    SharedFolderPath,
}

/// One host modifier row of the keymap settings: which physical key group
/// a [`Message::SetKeymapMod`] edit controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyMod {
    /// The Ctrl key group.
    Ctrl,
    /// The Alt/Option key group.
    Alt,
    /// The Windows/Super key group (also spelled Cmd on the host side).
    Super,
    /// The Shift key group.
    Shift,
}
