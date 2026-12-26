//! Wizard/setup-related types: catalog origin, VM creation inputs, host diagnosis,
//! installer source/state and the editable settings-form fields.

use crate::gpu_probe;
use crate::host_setup;
use reims_core::prelude::{
    ClipboardPolicy, DiskBus, DiskCache, DiskKind, GraphicsMode, KeymapConfig,
};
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
///
/// The `Debug` impl is manual: `provision_password` must never render
/// (a formatted job in a log would leak the guest password), so it is
/// shown only as a redacted presence marker.
#[derive(Clone)]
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
    /// The guest-networking intent chosen in the wizard (`[network]`
    /// in `vm.toml`); the NAT default writes no section at all.
    pub(crate) network: reims_core::contracts::NetworkConfig,
    /// The unattended-install intent chosen in the wizard
    /// (`[autoinstall]` in `vm.toml`); `None` — the default and every
    /// CLI-created VM — leaves the feature off and writes nothing.
    pub(crate) autoinstall: Option<reims_core::contracts::AutoInstallConfig>,
    /// The offline-provisioning intent chosen in the wizard
    /// (`[provision]` in `vm.toml`); `None` leaves the feature off.
    /// Carries no secret — see `provision_password`.
    pub(crate) provision: Option<reims_core::contracts::StoredProvision>,
    /// Plaintext guest password for the provisioning image, in memory
    /// only: used to derive the shadow hash inside the generated
    /// image, then dropped with the job. Never persisted, never
    /// logged (the manual `Debug` below redacts it), never put in
    /// argv. `Some` exactly when `provision` is `Some` on wizard jobs.
    pub(crate) provision_password: Option<String>,
    pub(crate) lock_aspect_ratio: bool,
    /// How many displays the guest has (1 to 4).
    pub(crate) displays: u32,
    pub(crate) auto_resolution: bool,
    pub(crate) borderless: bool,
    /// Files dropped onto the engine window go to the guest.
    pub(crate) drop_to_guest: bool,
    /// Windows IME bridge chosen in the wizard/settings form.
    pub(crate) ime_bridge: bool,
    /// Serve and maintain the guest tools (default on; the wizard's
    /// checkbox and `--no-guest-tools` are the only switches).
    pub(crate) guest_tools: bool,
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
    /// Prefer extended L2 entries on the fresh system disk.
    pub(crate) disk_extended_l2: bool,
    /// The system disk cache chosen for the VM.
    pub(crate) disk_cache: DiskCache,
    /// Raw host-device passthrough instead of an image disk: creation
    /// then runs no import and provisions no `disk.qcow2`.
    pub(crate) disk_kind: DiskKind,
    /// The raw device path, when `disk_kind` is [`DiskKind::Raw`].
    pub(crate) raw_disk_path: Option<String>,
    /// Optional absolute base folder for this VM's large files (system
    /// disk, installer image and installer download cache).
    pub(crate) storage_dir: Option<String>,
    pub(crate) engine_id: String,
    /// Locale captured at job creation, for worker-thread error wording.
    pub(crate) locale: crate::i18n::Locale,
}

impl std::fmt::Debug for VmCreateJob {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VmCreateJob")
            .field("root", &self.root)
            .field("name", &self.name)
            .field("ram", &self.ram)
            .field("vcpus", &self.vcpus)
            .field("disk_size_gib", &self.disk_size_gib)
            .field("resolution", &self.resolution)
            .field("token", &self.token)
            .field("bridge_port", &self.bridge_port)
            .field("forwards", &self.forwards)
            .field("network", &self.network)
            .field("autoinstall", &self.autoinstall)
            .field("provision", &self.provision)
            .field(
                "provision_password",
                &self.provision_password.as_ref().map(|_| "<redacted>"),
            )
            .field("lock_aspect_ratio", &self.lock_aspect_ratio)
            .field("displays", &self.displays)
            .field("auto_resolution", &self.auto_resolution)
            .field("borderless", &self.borderless)
            .field("drop_to_guest", &self.drop_to_guest)
            .field("ime_bridge", &self.ime_bridge)
            .field("guest_tools", &self.guest_tools)
            .field("clipboard", &self.clipboard)
            .field("keymap", &self.keymap)
            .field("disk_import", &self.disk_import)
            .field("audio", &self.audio)
            .field("graphics", &self.graphics)
            .field("disk_bus", &self.disk_bus)
            .field("disk_extended_l2", &self.disk_extended_l2)
            .field("disk_cache", &self.disk_cache)
            .field("disk_kind", &self.disk_kind)
            .field("raw_disk_path", &self.raw_disk_path)
            .field("storage_dir", &self.storage_dir)
            .field("engine_id", &self.engine_id)
            .field("locale", &self.locale)
            .finish()
    }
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
    /// Physical network adapters the packetbridge enumerated on this
    /// host (the uplink pickers' source; empty until a Doctor run or
    /// on hosts where enumeration cannot run).
    pub(crate) network_adapters: Vec<crate::host_facts::NetworkAdapterFact>,
    /// Whether a capture driver (Npcap or TAP-Windows) is installed (bridge mode
    /// needs it; Windows only — `false` elsewhere by construction).
    pub(crate) capture_available: bool,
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
    /// Raw device path typed in the wizard's passthrough branch.
    RawDiskPath,
    /// Per-VM storage folder typed in the wizard (empty = default).
    StorageDir,
    /// Guest language tag for the unattended install (wizard field;
    /// blank means the contract default `en-US`).
    AutoInstallGuestLang,
    /// Full name for the offline-provisioned guest account (wizard).
    ProvisionFullName,
    /// Account name for the offline-provisioned guest account (wizard).
    ProvisionAccountName,
    /// Guest password for offline provisioning (wizard; masked input,
    /// in-memory only, never persisted).
    ProvisionPassword,
    /// Appearance token (`auto`/`light`/`dark`) for offline
    /// provisioning (wizard tabs ride the generic edit channel).
    ProvisionAppearance,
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
