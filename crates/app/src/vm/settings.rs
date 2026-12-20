//! VM settings savers: apply an update to the saved `vm.toml`,
//! validate it, persist it and refresh the in-memory copy.
//! Split out of `vm.rs` (now `vm/mod.rs`) by concern; the
//! `set_vm_*` savers and the headless `apply_vm_update` twin
//! share the `update_saved_config` tail here.

use super::create::{load_vm_config, read_vm_config, vm_toml};
use super::network::enable_bridge_mac;
use crate::AppError;
use crate::AppResult;
use crate::Studio;
use crate::constants;
use crate::fsutil;
use reims_core::contracts::Resolution;
use reims_core::prelude::{
    DiskBus, DiskCache, DiskKind, GraphicsMode, GuestForward, KeymapConfig, NetworkMode, Validate,
    VmConfig, effective_network_config,
};
use std::path::Path;

/// Applies `update` to the saved VM config, validates and persists it, and
/// refreshes the in-memory copy — the shared tail of every `set_vm_*` saver.
fn update_saved_config(studio: &mut Studio, update: impl FnOnce(&mut VmConfig)) -> AppResult<()> {
    let path = vm_toml(&studio.portable_root, &studio.vm.name);
    let mut config = read_vm_config(&studio.portable_root, &studio.vm.name)?;
    update(&mut config);
    config.validate()?;
    fsutil::write_toml(&path, &config)?;
    studio.vm_config = Some(config);
    Ok(())
}

/// Headless twin of [`update_saved_config`]: reads `vms/<name>/vm.toml`,
/// applies `update`, validates the whole config and writes it back,
/// returning the persisted config. Validation runs before any write, so a
/// refused update leaves the file byte-for-byte untouched. Errors come
/// back as text for the CLI's structured outcome.
pub(crate) fn apply_vm_update(
    root: &Path,
    name: &str,
    update: impl FnOnce(&mut VmConfig),
) -> Result<VmConfig, String> {
    let mut config = read_vm_config(root, name).map_err(|error| error.to_string())?;
    update(&mut config);
    config.validate().map_err(|error| error.to_string())?;
    fsutil::write_toml(&vm_toml(root, name), &config).map_err(|error| error.to_string())?;
    Ok(config)
}

pub(crate) fn set_vm_settings(
    studio: &mut Studio,
    installer_attached: Option<bool>,
) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.scan_policy = constants::SCAN_POLICY;
        if let Some(value) = installer_attached {
            config.installer_attached = value;
        }
    })
}

/// Replaces the VM's forwarded host ports and saves them as [`set_vm_settings`]
/// saves the other settings. The change applies at the next start: on the next
/// start the saved forwards no longer match the registration, which is then
/// recreated through the usual stale check.
pub(crate) fn set_vm_forwards(studio: &mut Studio, forwards: Vec<GuestForward>) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.forwards = forwards;
    })
}

/// Replaces the VM's keymap and saves it as [`set_vm_forwards`] saves the
/// forwards. It applies to the next CLI `key` command — the keymap is read
/// from `vm.toml` per invocation, so no restart is needed.
pub(crate) fn set_vm_keymap(studio: &mut Studio, keymap: KeymapConfig) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.keymap = keymap;
    })
}

/// Persists a grown system disk size into the saved VM config, so the
/// creation-time `disk_size_gib` stays the ground truth after a host resize
/// (the qcow2 image itself remains authoritative for the actual size).
pub(crate) fn set_vm_disk_size(studio: &mut Studio, disk_size_gib: u64) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.disk_size_gib = disk_size_gib;
    })
}

/// Persists the display form toggles into the saved VM config and
/// refreshes the in-memory copy, so ticks and the next start see them
/// without a reload. Aspect lock, auto-resolution and host-drop apply
/// at the next start (the drop env is a start-time switch); borderless
/// takes effect on the running VM. (The clipboard policy has its own
/// saver, [`set_vm_clipboard_policy`].)
pub(crate) fn set_vm_display_settings(studio: &mut Studio) -> AppResult<()> {
    let lock_aspect_ratio = studio.form.lock_aspect_ratio;
    let displays = studio.form.displays;
    let auto_resolution = studio.form.auto_resolution;
    let borderless = studio.form.borderless;
    let drop_to_guest = studio.form.drop_to_guest;
    let ime_bridge = studio.form.ime_bridge;
    // An empty (or whitespace-only) target means "follow the primary
    // display": stored as unset, never as an empty name the contract
    // would refuse. The trimmed spelling is what the start-time
    // monitor pick compares against.
    let target_display = studio.form.target_display.trim();
    let target_display = (!target_display.is_empty()).then(|| target_display.to_owned());
    update_saved_config(studio, |config| {
        config.lock_aspect_ratio = lock_aspect_ratio;
        config.displays = displays;
        config.auto_resolution = auto_resolution;
        config.borderless = borderless;
        config.drop_to_guest = drop_to_guest;
        config.ime_bridge = ime_bridge;
        config.target_display = target_display.clone();
    })
}

/// Replaces the VM's clipboard policy and saves it as
/// [`set_vm_display_settings`] saves the display settings: the first
/// write migrates the file off the legacy `clipboard_files` bool (the
/// config setter clears it). The new policy also lands in the running
/// bridge's shared handle at once, so a policy change mid-run gates the
/// very next clipboard request; a failed save touches neither.
pub(crate) fn set_vm_clipboard_policy(
    studio: &mut Studio,
    policy: reims_core::prelude::ClipboardPolicy,
) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.set_clipboard_policy(policy);
    })?;
    if let Some(handle) = &studio.bridge.clipboard_policy_handle {
        *handle
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy;
    }
    Ok(())
}

/// Replaces the VM's host-DNS config and saves it as
/// [`set_vm_clipboard_policy`] saves the clipboard policy: the whole
/// config validates before any write, so a bad DoH endpoint is refused
/// with the file untouched. The new config also lands in the running
/// bridge's shared DNS-policy handle at once, so the very next guest
/// `/dns-query` is answered under it; a failed save touches neither.
pub(crate) fn set_vm_dns_config(
    studio: &mut Studio,
    dns: reims_core::contracts::DnsConfig,
) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.set_dns_config(dns.clone());
    })?;
    if let Some(handle) = &studio.bridge.dns_policy_handle {
        *handle
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = dns;
    }
    Ok(())
}

/// Replaces the VM's RAM/vCPU sizing and saves it (validated as a whole
/// config, so an out-of-range pair is refused without writing anything).
/// The change applies at the next start, where the stale-registration
/// check re-registers the new sizing.
pub(crate) fn set_vm_sizing(studio: &mut Studio, ram_mib: u64, vcpus: u32) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.ram_mib = ram_mib;
        config.vcpus = vcpus;
    })
}

/// Replaces the VM's system disk controller and saves it. Refused while
/// the installer is attached: the running boot chain presents the
/// installer as that disk, so the controller may only move once the
/// installer is ejected (upstream's `set` guidance says the same). The
/// change applies at the next start.
pub(crate) fn set_vm_disk_bus(studio: &mut Studio, bus: DiskBus) -> AppResult<()> {
    let config = read_vm_config(&studio.portable_root, &studio.vm.name)?;
    if config.installer_attached {
        return Err(AppError::Invalid(
            studio.locale.tr("act-vm-disk-bus-installer"),
        ));
    }
    update_saved_config(studio, |config| {
        config.disk_bus = bus;
    })
}

/// Applies `update` to one VM's stored network config (`[network]` in
/// `vms/<name>/vm.toml`), validates the whole config and writes it
/// back — the headless twin of the `set_vm_*` Studio savers (see
/// [`apply_vm_update`]), returning the persisted config so the form
/// handler can refresh its in-memory copy.
///
/// Two mode rules ride along, both refused or repaired before any
/// write: bridge mode without an uplink GUID is refused with a plain
/// sentence (the contract would refuse it too, but only as a field
/// error), and leaving NAT drops the stored forwards (hostfwd exists
/// only behind the NAT listener, and the contract refuses the pair).
/// Switching into bridge/off mints the management MAC at once
/// ([`enable_bridge_mac`], unique against every sibling VM's MACs),
/// so the saved config is start-ready; an existing management MAC is
/// kept stable. The change applies at the next start, where the
/// stale-registration check re-registers the new mode. Errors come
/// back as text for the caller's status line.
pub(crate) fn set_vm_network(
    root: &Path,
    name: &str,
    update: impl FnOnce(&mut reims_core::contracts::NetworkConfig),
) -> Result<VmConfig, String> {
    // Sibling MACs the minted management MAC must avoid: every
    // sibling's main and management addresses, best-effort (the same
    // list the start path passes to `enable_bridge_mac`).
    let mut taken: Vec<String> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root.join("vms")) {
        for entry in entries.flatten() {
            let Some(sibling) = load_vm_config(root, &entry.file_name().to_string_lossy()) else {
                continue;
            };
            let sibling_mgmt = effective_network_config(&sibling).mgmt_mac;
            taken.push(sibling.mac);
            if let Some(mac) = sibling_mgmt {
                taken.push(mac);
            }
        }
    }
    // The bridge/uplink pair is judged first (on a pre-read) so its
    // refusal reads as one plain sentence instead of the contract's
    // field error; nothing is written on any refusal. The remaining
    // read → mutate → validate → write tail is `apply_vm_update`'s,
    // with the judged network intent, the forwards reset (hostfwd
    // exists only behind NAT) and the management-MAC mint folded
    // into its update closure, in the original order.
    let config = read_vm_config(root, name).map_err(|error| error.to_string())?;
    taken.push(config.mac.clone());
    let mut network = effective_network_config(&config);
    update(&mut network);
    if network.needs_uplink() {
        return Err(String::from(
            "bridge mode needs an uplink adapter: pick one first (network.uplink_guid is empty)",
        ));
    }
    apply_vm_update(root, name, move |config| {
        let non_nat = !matches!(network.mode, NetworkMode::Nat);
        config.set_network_config(network);
        if non_nat {
            config.forwards.clear();
        }
        enable_bridge_mac(config, &taken);
    })
}

/// Replaces the VM's system disk cache and saves it. Applies at the
/// next start, where the stale-registration check re-registers the
/// changed cache (and registration refuses a tool that cannot take it).
pub(crate) fn set_vm_disk_cache(studio: &mut Studio, cache: DiskCache) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.disk_cache = cache;
    })
}

/// Replaces what backs the VM's system disk and saves it: the
/// launcher-owned image, or a raw host device with its path (the
/// Settings card's raw-disk editor; `raw_disk_path` is kept only for a
/// raw kind). Validated with the whole config, so a raw kind without a
/// device path (or a stray path on an image disk) is refused without
/// writing anything. Applies at the next start, where the registration
/// names the new disk and the stale check re-registers it.
pub(crate) fn set_vm_raw_disk(
    studio: &mut Studio,
    passthrough: bool,
    raw_disk_path: Option<String>,
) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.disk_kind = if passthrough {
            DiskKind::Raw
        } else {
            DiskKind::Image
        };
        config.raw_disk_path = if passthrough { raw_disk_path } else { None };
    })
}

/// Persists the extended-L2 preference a successful compaction just
/// applied, so the next creation/compaction starts from it. Applies to
/// future rewrites; the running disk image already carries the result.
pub(crate) fn set_vm_disk_extended_l2(studio: &mut Studio, enabled: bool) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.disk_extended_l2 = enabled;
    })
}

/// Replaces the VM's graphics adapter mode and saves it (validated: Safe
/// Mode over a saved resolution above 1080p, or with several displays,
/// is refused without writing). Applies at the next start.
pub(crate) fn set_vm_graphics(studio: &mut Studio, graphics: GraphicsMode) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.graphics = graphics;
    })
}

/// Replaces the VM's audio choice and saves it. Applies at the next
/// start, where registration passes `--audio` from the saved config.
pub(crate) fn set_vm_audio(studio: &mut Studio, audio: bool) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.audio = audio;
    })
}

/// Persists the unattended-install intent into the saved VM config
/// (`None` removes the `[autoinstall]` table). Validated as a whole
/// config, so an enabled intent without the accepted SLA is refused
/// without writing anything. Applies at the next worker start; a
/// running worker keeps the config it was spawned with.
pub(crate) fn set_vm_autoinstall(
    studio: &mut Studio,
    autoinstall: Option<reims_core::contracts::AutoInstallConfig>,
) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.autoinstall = autoinstall.clone();
    })
}

/// Replaces the VM's stored guest resolution and saves it (validated
/// with the whole config). Applies at the next start, where the stale
/// check re-registers the new resolution spelling.
pub(crate) fn set_vm_resolution(studio: &mut Studio, resolution: Resolution) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.resolution = resolution;
    })
}

/// Replaces the VM's verbose-boot (`-v`) choice and saves it. Applies
/// at the next start: the flag is a start-time guest-kernel argument.
pub(crate) fn set_vm_verbose(studio: &mut Studio, verbose: bool) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.verbose = verbose;
    })
}

/// Replaces the VM's guest MAC address and saves it (validated with
/// the whole config: six hex byte pairs, or nothing is written).
/// Applies at the next start, where registration passes `--mac` from
/// the saved config to a fresh registration.
pub(crate) fn set_vm_mac(studio: &mut Studio, mac: String) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.mac = mac;
    })
}

/// Replaces the VM's additional shared folders and saves them
/// (validated with the whole config: safe ids other than the reserved
/// `share`, portable-relative paths, unique ids). Applies at the next
/// start, where the bridge is rebuilt with the folder mounts and the
/// `.reims-folders` manifest the guest agent mounts from.
pub(crate) fn set_vm_shared_folders(
    studio: &mut Studio,
    folders: Vec<reims_core::prelude::SharedFolder>,
) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.shared_folders = folders;
    })
}

/// Replaces the VM's USB passthrough devices and saves them
/// (validated with the whole config: four hex digits per id). Applies
/// at the next start, where the devices are attached at registration.
pub(crate) fn set_vm_usb_devices(
    studio: &mut Studio,
    devices: Vec<reims_core::contracts::UsbDevice>,
) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.usb_devices = devices;
    })
}
