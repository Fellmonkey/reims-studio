//! The VM wizard form: the text fields parsed into a validated
//! `VmConfig` (`VmForm`, `vm_config`), shared by the creation
//! job and the inspector. Split out of `vm.rs` (now `vm/mod.rs`)
//! by concern.

use crate::AppError;
use crate::AppResult;
use crate::InstallerKind;
use crate::Studio;
use reims_core::prelude::{
    DiskBus, DiskCache, DiskKind, GraphicsMode, GuestForward, KeymapConfig, NetworkMode, Validate,
    VmConfig,
};

/// The VM text fields of the wizard, parsed into a validated [`VmConfig`].
///
/// `vm_config`, the background creation job and the inspector all read the
/// same four fields, so the parsing lives here once.
pub(crate) struct VmForm<'a> {
    pub(crate) name: &'a str,
    pub(crate) ram: &'a str,
    pub(crate) vcpus: &'a str,
    pub(crate) disk_size_gib: &'a str,
    pub(crate) resolution: &'a str,
    pub(crate) forwards: &'a [GuestForward],
    /// The guest-networking intent the form asks for (`[network]`;
    /// the NAT default stores no section). Bridge without an uplink
    /// GUID is refused in [`VmForm::config`] with the picker's own
    /// sentence, before the contract sees it.
    pub(crate) network: reims_core::contracts::NetworkConfig,
    /// The unattended-install intent the form asks for (`None` = off).
    /// An existing-disk form drops it in [`VmForm::config`]: there is no
    /// installer to boot Recovery from.
    pub(crate) autoinstall: Option<reims_core::contracts::AutoInstallConfig>,
    /// The offline-provisioning intent the form asks for (`None` = off).
    /// Carries no secret: the password rides only the creation job in
    /// memory and lands solely as a hash inside the generated image.
    pub(crate) provision: Option<reims_core::contracts::StoredProvision>,
    pub(crate) lock_aspect_ratio: bool,
    pub(crate) displays: u32,
    pub(crate) auto_resolution: bool,
    pub(crate) borderless: bool,
    pub(crate) drop_to_guest: bool,
    pub(crate) ime_bridge: bool,
    /// Serve and maintain the guest tools (default on; off leaves the
    /// guest's installed files alone and only stops the automation).
    pub(crate) guest_tools: bool,
    pub(crate) clipboard: reims_core::prelude::ClipboardPolicy,
    pub(crate) keymap: KeymapConfig,
    /// The wizard asked to import an existing disk: the config carries
    /// no installer attachment, whatever the fresh-VM default says.
    pub(crate) existing_disk: bool,
    /// Whether the VM gets sound devices.
    pub(crate) audio: bool,
    /// The graphics adapter mode.
    pub(crate) graphics: GraphicsMode,
    /// The system disk controller.
    pub(crate) disk_bus: DiskBus,
    /// Prefer extended L2 entries on the fresh system disk.
    pub(crate) disk_extended_l2: bool,
    /// The system disk cache.
    pub(crate) disk_cache: DiskCache,
    /// Raw host-device passthrough instead of an image disk.
    pub(crate) disk_kind: DiskKind,
    /// The raw device path, when `disk_kind` is [`DiskKind::Raw`].
    pub(crate) raw_disk_path: Option<String>,
    /// Optional absolute base folder for the VM's large files.
    pub(crate) storage_dir: Option<String>,
    /// Locale for the validation sentences this parse can fail with.
    pub(crate) locale: crate::i18n::Locale,
}

/// Whether a macOS selector field is valid for the chosen installer source.
///
/// Online accepts the nine families the bundled `reims-util` lists, numeric
/// releases inside them (10.13 through 26), and `latest`; an online build
/// id is refused (they are offline-only). Offline accepts one exact release
/// of macOS 11 through 26 and build ids, refusing the online-only 10.13 to
/// 10.15 line, marketing names and `latest`. Custom accepts any parsed
/// selector, and an existing disk asks for none. The engine's advertised
/// range is advisory and does not narrow this check, so `sequoia` or `15.2`
/// stays selectable below a `26.4+` engine.
pub(crate) fn macos_version_supported(kind: InstallerKind, value: &str) -> bool {
    if kind == InstallerKind::ExistingDisk {
        return true;
    }
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    match kind {
        InstallerKind::ExistingDisk => true,
        InstallerKind::Custom => crate::macos_version::MacOsVersion::parse(trimmed).is_ok(),
        InstallerKind::Online => crate::macos_version::installable_online(trimmed),
        InstallerKind::Offline => crate::macos_version::installable_offline(trimmed),
    }
}

/// The localized sentence for a well-formed selector the chosen installer
/// source cannot install, naming the newest supported family.
///
/// A release newer than every listed family (`27`, `27.0`, `27.5`) is real
/// macOS (27 is Golden Gate) that the bundled installer does not know yet,
/// so it gets wording saying the bundled installer does not support it yet,
/// never that the release does not exist. `None` when the value is
/// acceptable or when it is blank/malformed (the generic form reason covers
/// those, matching [`macos_version_supported`]).
pub(crate) fn macos_version_error(
    kind: InstallerKind,
    value: &str,
    locale: crate::i18n::Locale,
) -> Option<String> {
    let trimmed = value.trim();
    let parsed = crate::macos_version::MacOsVersion::parse(trimmed).ok()?;
    if macos_version_supported(kind, trimmed) {
        return None;
    }
    let tr = crate::i18n::Translator::new(locale);
    let newest = crate::macos_version::newest_supported_family();
    let args = crate::i18n::make_args([
        ("version", crate::i18n::str_arg(trimmed)),
        ("newest", crate::i18n::str_arg(&newest)),
    ]);
    let key = if kind == InstallerKind::Online
        && matches!(parsed, crate::macos_version::MacOsVersion::Build(_))
    {
        "continue-macos-build-online"
    } else if matches!(kind, InstallerKind::Online | InstallerKind::Offline)
        && crate::macos_version::newer_than_bundled_supports(trimmed)
    {
        "continue-macos-too-new"
    } else {
        "continue-macos-unsupported"
    };
    Some(tr.format_args(key, Some(&args)))
}

/// The forwards the wizard's three network toggles ask for, in a fixed order:
/// SSH on this host alone, then file sharing and Screen Sharing on the host's
/// network. All off is the empty list, and the command line is unchanged.
pub(crate) fn preset_forwards(ssh: bool, smb: bool, screen_sharing: bool) -> Vec<GuestForward> {
    let mut forwards = Vec::new();
    if ssh {
        forwards.push(GuestForward::ssh_loopback());
    }
    if smb {
        forwards.push(GuestForward::smb_lan());
    }
    if screen_sharing {
        forwards.push(GuestForward::screen_sharing_lan());
    }
    forwards
}

impl VmForm<'_> {
    /// Parses and validates the form without touching the disk.
    pub(crate) fn config(&self) -> AppResult<VmConfig> {
        let tr = crate::i18n::Translator::new(self.locale);
        let ram = self
            .ram
            .parse::<u64>()
            .map_err(|error| AppError::Invalid(tr.format_error("vm-invalid-ram", error)))?;
        let vcpus = self
            .vcpus
            .parse::<u32>()
            .map_err(|error| AppError::Invalid(tr.format_error("vm-invalid-vcpus", error)))?;
        let disk_size_gib = self
            .disk_size_gib
            .parse::<u64>()
            .map_err(|error| AppError::Invalid(tr.format_error("vm-invalid-disk-size", error)))?;
        let (width, height) = self
            .resolution
            .split_once('x')
            .ok_or_else(|| AppError::Invalid(tr.format("vm-resolution-format")))?;
        // Bridge mode cannot start without an uplink: refuse it here
        // with the localized picker sentence instead of the contract's
        // field error (the wizard shows the same line beside the tab).
        if self.network.needs_uplink() {
            return Err(AppError::Invalid(tr.format("net-uplink-required")));
        }
        let mut config = VmConfig::new(self.name.to_owned());
        // Forwards are a NAT-only feature (hostfwd has no listener in
        // bridge/off modes): a non-NAT intent stores none, whatever
        // the toggles still say — the wizard disables them with the
        // same explanation.
        config.forwards = if matches!(self.network.mode, NetworkMode::Nat) {
            self.forwards.to_vec()
        } else {
            Vec::new()
        };
        config.set_network_config(self.network.clone());
        config.autoinstall = if self.existing_disk {
            None
        } else {
            self.autoinstall.clone()
        };
        config.provision = self.provision.clone();
        config.lock_aspect_ratio = self.lock_aspect_ratio;
        config.displays = self.displays;
        config.auto_resolution = self.auto_resolution;
        config.borderless = self.borderless;
        config.drop_to_guest = self.drop_to_guest;
        config.ime_bridge = self.ime_bridge;
        config.guest_tools = self.guest_tools;
        config.set_clipboard_policy(self.clipboard);
        config.keymap = self.keymap.clone();
        config.audio = self.audio;
        config.graphics = self.graphics;
        config.disk_bus = self.disk_bus;
        config.disk_extended_l2 = self.disk_extended_l2;
        config.disk_cache = self.disk_cache;
        config.disk_kind = self.disk_kind;
        config.raw_disk_path = self.raw_disk_path.clone();
        config.storage_dir = self.storage_dir.clone();
        // An imported existing disk is the system disk: nothing is
        // attached as an installer, so the registration must not drag a
        // `--installer` path that does not exist.
        if self.existing_disk {
            config.installer_attached = false;
        }
        config.ram_mib = ram;
        config.vcpus = vcpus;
        config.disk_size_gib = disk_size_gib;
        config.resolution.width = width
            .parse()
            .map_err(|_| AppError::Invalid(tr.format("vm-invalid-width")))?;
        config.resolution.height = height
            .parse()
            .map_err(|_| AppError::Invalid(tr.format("vm-invalid-height")))?;
        config.validate()?;
        Ok(config)
    }
}

/// The disk kind and device path the wizard form currently asks for:
/// raw passthrough only inside the ExistingDisk branch with its toggle
/// on (the typed or probed device path rides along, trimmed; the
/// contract validation refuses a raw kind with no path).
pub(super) fn studio_disk_kind(studio: &Studio) -> (DiskKind, Option<String>) {
    if studio.installer.kind == InstallerKind::ExistingDisk && studio.form.raw_disk_passthrough {
        let path = studio.form.raw_disk_path_draft.trim();
        let path = (!path.is_empty()).then(|| path.to_owned());
        (DiskKind::Raw, path)
    } else {
        (DiskKind::Image, None)
    }
}

/// Builds a validated VM config without writing anything to disk.
pub(crate) fn vm_config(studio: &Studio) -> AppResult<VmConfig> {
    let forwards = preset_forwards(
        studio.form.forward_ssh,
        studio.form.forward_smb,
        studio.form.forward_screen_sharing,
    );
    let (disk_kind, raw_disk_path) = studio_disk_kind(studio);
    let storage_dir = studio.form.storage_dir_draft.trim();
    let storage_dir = (!storage_dir.is_empty()).then(|| storage_dir.to_owned());
    let config = VmForm {
        name: &studio.vm.name,
        ram: &studio.form.ram,
        vcpus: &studio.form.vcpus,
        disk_size_gib: &studio.form.disk_size_gib,
        resolution: &studio.form.resolution,
        forwards: &forwards,
        network: studio.form.network_config(),
        autoinstall: studio.form.autoinstall_config(),
        provision: studio.form.provision_config(),
        lock_aspect_ratio: studio.form.lock_aspect_ratio,
        displays: studio.form.displays,
        auto_resolution: studio.form.auto_resolution,
        borderless: studio.form.borderless,
        drop_to_guest: studio.form.drop_to_guest,
        ime_bridge: studio.form.ime_bridge,
        guest_tools: studio.form.guest_tools,
        clipboard: studio.form.clipboard,
        keymap: studio.form.keymap.clone(),
        existing_disk: studio.installer.kind == InstallerKind::ExistingDisk,
        audio: studio.form.audio,
        graphics: studio.form.graphics,
        disk_bus: studio.form.disk_bus,
        disk_extended_l2: studio.form.disk_extended_l2,
        disk_cache: studio.form.disk_cache,
        disk_kind,
        raw_disk_path,
        storage_dir,
        locale: studio.locale.active,
    }
    .config()?;
    if let Some(error) =
        crate::vm_paths::storage_location_error(&studio.portable_root, &studio.vm.name, &config)
    {
        return Err(AppError::Invalid(error));
    }
    Ok(config)
}
