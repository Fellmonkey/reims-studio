//! VM settings savers: apply an update to the saved `vm.toml`,
//! validate it, persist it and refresh the in-memory copy.
//! Split out of `vm.rs` (now `vm/mod.rs`) by concern; the
//! `set_vm_*` savers and the headless `apply_vm_update` twin
//! share the `update_saved_config` tail here.
//!
//! Every `vm.toml` read-modify-write runs under [`with_config_lock`]: an
//! in-process mutex per VM plus an OS file lock, so the iced update thread
//! and blocking workers (autoinstall, lifecycle, CLI) no longer overwrite
//! each other's fields with a stale read.

use super::create::{read_vm_config, vm_toml};
use super::network::{enable_bridge_mac, sibling_macs};
use crate::AppError;
use crate::AppResult;
use crate::Studio;
use crate::constants;
use crate::fsutil;
use reims_core::contracts::Resolution;
use reims_core::prelude::{
    DefaultViewMode, DiskBus, DiskCache, DiskKind, GraphicsMode, GuestForward, KeymapConfig,
    NetworkMode, Validate, VmConfig, effective_network_config,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

/// Lock file beside `vm.toml` serializing its read-modify-write across
/// processes. Never deleted: the OS lock lives on the open file (see
/// [`fsutil::FileLock`]).
const CONFIG_LOCK_FILE: &str = "vm.toml.lock";

/// How long one update waits for another process's short critical
/// section (a read, a validate and one atomic write) before refusing.
const CONFIG_LOCK_WAIT: Duration = Duration::from_secs(2);

/// Process-wide mutexes, one per canonical VM directory: the in-process
/// half of the `vm.toml` lock. Entries live for the process lifetime (one
/// small `Arc` per VM ever touched).
static CONFIG_MUTEXES: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The process-wide mutex of one VM's `vm.toml`, keyed by the canonical VM
/// directory so path spellings (relative/absolute, symlinked root) fold to
/// the same lock.
fn config_mutex(vm_dir: &Path) -> Arc<Mutex<()>> {
    let key = fsutil::canonical_or_self(vm_dir);
    let mut mutexes = CONFIG_MUTEXES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Arc::clone(mutexes.entry(key).or_default())
}

/// How long one caller may wait for the `vm.toml` file lock.
#[derive(Debug, Clone, Copy)]
enum LockWait {
    /// Try exactly once and refuse: the iced update thread runs the
    /// `set_vm_*` savers, and a two-second sleep there drops the user's
    /// change for a lock another process will release anyway.
    TryOnce,
    /// Poll up to the duration: worker threads (autoinstall, lifecycle,
    /// CLI) may wait for another process's short critical section.
    UpTo(Duration),
}

/// Runs `update` holding both `vm.toml` locks, so a read-modify-write never
/// loses a concurrent writer's fields.
///
/// Lock order, fixed for every caller: the in-process mutex first, then the
/// OS file lock. Nothing else is acquired between them, and an update
/// closure must not take another VM lock (`autoinstall.lock`,
/// `runtime.lock`): the autoinstall worker holds its guard for the whole run
/// and then updates `vm.toml`, so these two locks are the innermost ones.
/// Both are released on every outcome, including an error from `update`, and
/// a poisoned mutex is recovered because the config file is written
/// atomically.
///
/// `wait` decides how long a contended lock is waited for: the UI path
/// refuses at once ("retry") for both the in-process mutex and the OS file
/// lock; workers wait.
fn with_config_lock<T>(
    root: &Path,
    name: &str,
    wait: LockWait,
    update: impl FnOnce() -> AppResult<T>,
) -> AppResult<T> {
    let vm_dir = root.join("vms").join(name);
    let mutex = config_mutex(&vm_dir);
    // The in-process mutex serializes threads in this process. The UI path
    // must never block the iced update thread on it, so `TryOnce` try-locks
    // exactly like the file lock; workers wait.
    let _guard = match wait {
        // The in-process mutex serializes threads in this process. The UI
        // path must never block the iced update thread on it, so `TryOnce`
        // try-locks exactly like the file lock: a poisoned mutex is recovered
        // (the config file is written atomically), a held one refuses with
        // the retry message; workers wait.
        LockWait::TryOnce => match mutex.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return Err(lock_retry_error(name)),
        },
        LockWait::UpTo(_) => mutex
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    };
    if !vm_dir.is_dir() {
        // No VM directory to lock: the in-process mutex already excludes
        // this process's writers, and creating the lock file would leave an
        // empty `vms/<name>` behind. The update's own read reports the
        // missing config; VM creation writes `vm.toml` outside this lock
        // anyway.
        return update();
    }
    let lock_path = vm_dir.join(CONFIG_LOCK_FILE);
    let _file_lock = match wait {
        LockWait::TryOnce => fsutil::FileLock::try_acquire(&lock_path)
            .map_err(|error| AppError::io_at(&lock_path, error))?
            .ok_or_else(|| lock_retry_error(name))?,
        LockWait::UpTo(wait) => fsutil::FileLock::acquire(&lock_path, wait)
            .map_err(|error| AppError::io_at(&lock_path, error))?
            .ok_or_else(|| {
                AppError::Task(format!(
                    "{name}'s vm.toml is locked by another process; refusing an unlocked update"
                ))
            })?,
    };
    update()
}

/// The `TryOnce` refusal shared by the in-process mutex and the OS file
/// lock: it asks the user to retry instead of blocking the UI thread.
fn lock_retry_error(name: &str) -> AppError {
    AppError::Task(format!(
        "{name}'s vm.toml is locked by another process; retry the save"
    ))
}

/// Applies `update` to the saved VM config, validates and persists it, and
/// refreshes the in-memory copy — the shared tail of every `set_vm_*` saver.
fn update_saved_config(studio: &mut Studio, update: impl FnOnce(&mut VmConfig)) -> AppResult<()> {
    try_update_saved_config(studio, |config| {
        update(config);
        Ok(())
    })
}

/// [`update_saved_config`] for an update that can refuse: `update` runs on
/// the locked fresh read, so a decision it makes (like refusing while the
/// installer is attached) sees the current file, and its error leaves the
/// file untouched and the in-memory copy unrefreshed.
fn try_update_saved_config(
    studio: &mut Studio,
    update: impl FnOnce(&mut VmConfig) -> AppResult<()>,
) -> AppResult<()> {
    // Cloned because the update closure borrows `studio` mutably while the
    // lock needs the path for its whole critical section.
    let root = studio.portable_root.clone();
    let name = studio.vm.name.clone();
    with_config_lock(&root, &name, LockWait::TryOnce, || {
        let path = vm_toml(&root, &name);
        let mut config = read_vm_config(&root, &name)?;
        update(&mut config)?;
        config.validate()?;
        fsutil::write_toml(&path, &config)?;
        studio.vm_config = Some(config);
        Ok(())
    })
}

/// Locked read-modify-write of one VM's `vm.toml`: `update` runs on a fresh
/// read inside the lock and returns `Some(value)` when the config changed
/// (it is then validated and persisted, and `value` comes back) or `None`
/// when there is nothing to write (the file stays untouched). Returns the
/// config as read or written, plus `update`'s value.
///
/// Callers that pre-read only to decide *what* to change must re-make that
/// decision inside `update`: the pre-read is stale by the time the lock is
/// held.
pub(crate) fn update_vm_config<T>(
    root: &Path,
    name: &str,
    update: impl FnOnce(&mut VmConfig) -> AppResult<Option<T>>,
) -> AppResult<(VmConfig, Option<T>)> {
    update_vm_config_wait(root, name, LockWait::UpTo(CONFIG_LOCK_WAIT), update)
}

/// [`update_vm_config`] with an explicit wait policy: the UI network setter
/// passes [`LockWait::TryOnce`] so the update thread never sleeps on a lock;
/// workers keep the bounded wait.
fn update_vm_config_wait<T>(
    root: &Path,
    name: &str,
    wait: LockWait,
    update: impl FnOnce(&mut VmConfig) -> AppResult<Option<T>>,
) -> AppResult<(VmConfig, Option<T>)> {
    with_config_lock(root, name, wait, || {
        let mut config = read_vm_config(root, name)?;
        let value = update(&mut config)?;
        if value.is_some() {
            config.validate()?;
            fsutil::write_toml(&vm_toml(root, name), &config)?;
        }
        Ok((config, value))
    })
}

/// Headless twin of [`update_saved_config`]: reads `vms/<name>/vm.toml`,
/// applies `update`, validates the whole config and writes it back,
/// returning the persisted config. Validation runs before any write, so a
/// refused update leaves the file byte-for-byte untouched. The whole
/// read-modify-write runs under [`with_config_lock`]. Errors come back as
/// text for the CLI's structured outcome.
pub(crate) fn apply_vm_update(
    root: &Path,
    name: &str,
    update: impl FnOnce(&mut VmConfig),
) -> Result<VmConfig, String> {
    update_vm_config(root, name, |config| {
        update(config);
        Ok(Some(()))
    })
    .map(|(config, _)| config)
    .map_err(|error| error.to_string())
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
/// without a reload. Aspect lock, auto-resolution and host drag-in apply
/// at the next start (the drag env is a start-time switch); borderless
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
/// attached check runs on the locked fresh read, not on a pre-read. The
/// change applies at the next start.
pub(crate) fn set_vm_disk_bus(studio: &mut Studio, bus: DiskBus) -> AppResult<()> {
    let refusal = studio.locale.tr("act-vm-disk-bus-installer");
    try_update_saved_config(studio, move |config| {
        if config.installer_attached {
            return Err(AppError::Invalid(refusal));
        }
        config.disk_bus = bus;
        Ok(())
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
    // Every decision reads the config inside the lock: the uplink check,
    // the forwards reset and the management-MAC mint (unique against
    // every sibling VM's MACs) all judge the fresh file, not a pre-read
    // another writer may already have replaced.
    let mut update = Some(update);
    update_vm_config_wait(root, name, LockWait::TryOnce, move |config| {
        let mut taken = sibling_macs(root);
        taken.push(config.mac.clone());
        let mut network = effective_network_config(config);
        if let Some(update) = update.take() {
            update(&mut network);
        }
        if network.needs_uplink() {
            return Err(AppError::Invalid(String::from(
                "bridge mode needs an uplink adapter: pick one first (network.uplink_guid is empty)",
            )));
        }
        let non_nat = !matches!(network.mode, NetworkMode::Nat);
        config.set_network_config(network);
        if non_nat {
            config.forwards.clear();
        }
        enable_bridge_mac(config, &taken);
        Ok(Some(()))
    })
    .map(|(config, _)| config)
    .map_err(|error| error.to_string())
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

/// Replaces the VM's guest-tools switch and saves it. When the bridge is
/// running, the live switch is flipped immediately and the staged payload is
/// refreshed (so `/bootstrap` and `/tools` answer 403 right away when off and
/// serve the current payload when on); otherwise it applies at the next
/// bridge start. Files already installed in the guest are never removed.
pub(crate) fn set_vm_guest_tools(studio: &mut Studio, enabled: bool) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.guest_tools = enabled;
    })?;
    if let Some(handle) = &studio.bridge.guest_tools_handle {
        *handle
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = enabled;
        refresh_live_guest_tools_payload(studio);
    }
    Ok(())
}

/// Replaces the VM's package-helper opt-in (`pkg_helper`) and saves it.
/// The host rewrites the served root conf (`guest-tools-daemon.conf`) when
/// a bridge is live, so the root daemon reconciles `pkg_helper=1|0` from the
/// `/tools` manifest; `.dmg`/`.app` installs stay unaffected either way.
pub(crate) fn set_vm_pkg_helper(studio: &mut Studio, enabled: bool) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.pkg_helper = enabled;
    })?;
    if studio.bridge.served_port.is_some() || studio.bridge.served_token.is_some() {
        refresh_live_guest_tools_payload(studio);
    }
    Ok(())
}

/// Re-stages the active VM's guest-tools payload with the current config
/// (guest-tools switch and package-helper opt-in), when live credentials
/// exist. Failures are logged, never fatal to the settings save.
fn refresh_live_guest_tools_payload(studio: &mut Studio) {
    let (guest_tools, pkg_helper) = studio.vm_config.as_ref().map_or((true, false), |config| {
        (config.guest_tools, config.pkg_helper)
    });
    let Some((port, token)) = crate::bridge::live_bridge_credentials(studio) else {
        return;
    };
    if let Err(error) = crate::vm::prepare_guest_agent(
        &studio.portable_root,
        &studio.vm.name,
        &token,
        &port.to_string(),
        crate::current_clipboard_policy(studio)
            .limits
            .max_text_bytes,
        studio.form.network_mode,
        guest_tools,
        pkg_helper,
    ) {
        studio.push_log(error.to_string());
    }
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

/// Replaces the VM's preferred view at start and saves it (validated with the
/// whole config; scheduler/start code re-reads it from `vm.toml`). Applies at
/// the next start, or live when the caller also switches the active Stream
/// session.
pub(crate) fn set_vm_default_view_mode(
    studio: &mut Studio,
    mode: DefaultViewMode,
) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.default_view_mode = mode;
    })
}

/// Replaces the maximum headless display resolution for Stream and saves it
/// (validated with the whole config: width 640..=5120, height 360..=2160).
/// Applies at the next start.
pub(crate) fn set_vm_headless_max_res(
    studio: &mut Studio,
    resolution: Resolution,
) -> AppResult<()> {
    update_saved_config(studio, |config| {
        config.headless_max_res = Some(resolution);
    })
}

/// Toggles idle auto-pause in the VM's stored power policy, keeping the other
/// power fields, and saves the validated config. Applies when the Stream
/// session starts.
pub(crate) fn set_vm_idle_pause(studio: &mut Studio, enabled: bool) -> AppResult<()> {
    update_saved_config(studio, |config| {
        let mut power = config.power.clone().unwrap_or_default();
        power.idle_pause = enabled;
        config.power = Some(power);
    })
}

/// Replaces the idle delay before auto-pause (seconds, validated by the
/// contract range) and saves the validated config. Applies when the Stream
/// session starts.
pub(crate) fn set_vm_idle_pause_delay(studio: &mut Studio, seconds: u32) -> AppResult<()> {
    update_saved_config(studio, |config| {
        let mut power = config.power.clone().unwrap_or_default();
        power.idle_pause_delay_secs = seconds;
        config.power = Some(power);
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
/// start, where that VM's bridge is rebuilt with its own folder mounts
/// and serves the matching `/dav/.reims-folders` list to its guest.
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

#[cfg(test)]
mod tests {
    use super::{CONFIG_LOCK_FILE, apply_vm_update};
    use reims_core::prelude::VmConfig;
    use std::path::PathBuf;
    use std::sync::{Arc, Barrier};
    use std::time::Duration;

    /// Seeds `vms/<name>/vm.toml` with the default config.
    fn seeded_vm() -> (tempfile::TempDir, PathBuf, String) {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().to_path_buf();
        let name = String::from("macos-tahoe");
        let vm_dir = root.join("vms").join(&name);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &VmConfig::new(name.clone()))
            .expect("saved vm");
        (directory, root, name)
    }

    /// Two writers racing on one `vm.toml` (an autoinstall worker finishing
    /// and a UI settings save) must both land: the guard covers the read,
    /// not just the write, so the second writer starts from the first's
    /// result instead of a stale base.
    #[test]
    fn concurrent_vm_toml_updates_lose_no_field() {
        let (_directory, root, name) = seeded_vm();
        let barrier = Arc::new(Barrier::new(2));
        let race = |update: fn(&mut VmConfig)| {
            let root = root.clone();
            let name = name.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                apply_vm_update(&root, &name, |config| {
                    // Hold the read-to-write window open so the two reads
                    // overlap: without the lock both writes start from the
                    // same base and the later one drops the other's field.
                    std::thread::sleep(Duration::from_millis(100));
                    update(config);
                })
                .expect("update");
            })
        };
        // Autoinstall worker style: the finish update.
        let autoinstall = race(|config| {
            config.installer_attached = false;
            config.scan_policy = crate::constants::SCAN_POLICY;
        });
        // UI style: the fields a display-settings save writes.
        let ui = race(|config| {
            config.borderless = true;
            config.displays = 2;
        });
        autoinstall.join().expect("autoinstall writer");
        ui.join().expect("ui writer");

        let on_disk = super::read_vm_config(&root, &name).expect("read back");
        assert!(
            !on_disk.installer_attached,
            "the autoinstall field survived"
        );
        assert_eq!(on_disk.scan_policy, crate::constants::SCAN_POLICY);
        assert!(on_disk.borderless, "the UI field survived");
        assert_eq!(on_disk.displays, 2);
    }

    /// A failed update must release both locks, so a second writer can run:
    /// while this test holds the OS file lock by hand, the next writer must
    /// block on it (a leaked lock from the failed update would block it
    /// forever), and releasing the lock must let it through.
    #[test]
    fn vm_toml_lock_is_released_after_an_error() {
        let (_directory, root, name) = seeded_vm();
        let error = apply_vm_update(&root, &name, |config| config.ram_mib = 1)
            .expect_err("1 MiB must not validate");
        assert!(!error.is_empty(), "the refusal carries its reason");

        let lock_path = root.join("vms").join(&name).join(CONFIG_LOCK_FILE);
        let held = crate::fsutil::FileLock::try_acquire(&lock_path)
            .expect("open the lock file")
            .expect("the failed update released the file lock");

        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker_root = root.clone();
        let worker_name = name.clone();
        std::thread::spawn(move || {
            started_tx.send(()).expect("started");
            let result = apply_vm_update(&worker_root, &worker_name, |config| config.vcpus = 2)
                .map(|config| config.vcpus);
            done_tx.send(result).expect("done");
        });
        started_rx.recv().expect("worker started");
        assert!(
            done_rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "a second writer must wait while the file lock is held"
        );
        drop(held);
        assert_eq!(
            done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("the released writer finishes"),
            Ok(2)
        );
    }

    /// The UI savers try the file lock exactly once: while another holder has
    /// it, the save refuses at once with a retry message instead of sleeping
    /// for the worker's two-second wait and then dropping the user's change.
    #[test]
    fn ui_savers_refuse_a_held_config_lock_without_waiting() {
        let (_directory, root, name) = seeded_vm();
        let lock_path = root.join("vms").join(&name).join(CONFIG_LOCK_FILE);
        let held = crate::fsutil::FileLock::try_acquire(&lock_path)
            .expect("open the lock file")
            .expect("the lock is free");

        let mut studio = crate::test_support::boot_with_root(&root);
        studio.vm.name = name.clone();
        studio.vm_config = Some(VmConfig::new(name.clone()));
        let started = std::time::Instant::now();
        let error = super::set_vm_sizing(&mut studio, 4096, 2).expect_err("a held lock refuses");
        let elapsed = started.elapsed();
        drop(held);

        assert!(
            elapsed < Duration::from_millis(500),
            "the UI path must not sleep on the lock (waited {elapsed:?})"
        );
        assert!(
            error.to_string().contains("retry"),
            "the refusal asks the user to retry: {error}"
        );
        let on_disk = super::read_vm_config(&root, &name).expect("read back");
        assert_eq!(
            on_disk.ram_mib,
            VmConfig::new(name).ram_mib,
            "a refused save writes nothing"
        );
    }

    /// A save for a VM whose folder is already gone must not recreate it:
    /// acquiring the lock file would leave an empty `vms/<name>` behind, and
    /// the update's own read reports the missing config instead.
    #[test]
    fn saving_a_deleted_vm_does_not_resurrect_its_directory() {
        let (_directory, root, name) = seeded_vm();
        std::fs::remove_dir_all(root.join("vms").join(&name)).expect("delete the VM");
        let mut studio = crate::test_support::boot_with_root(&root);
        studio.vm.name = name.clone();
        let error = super::set_vm_sizing(&mut studio, 4096, 2).expect_err("no VM to save");
        assert!(!error.to_string().is_empty(), "the failure has a reason");
        assert!(
            !root.join("vms").join(&name).exists(),
            "a save must not resurrect a deleted VM folder"
        );
    }

    /// Child-process half of [`vm_toml_file_lock_excludes_another_process`]:
    /// a no-op unless the parent sets the lock path; otherwise it takes the
    /// lock, announces itself and holds it until the parent asks it to stop.
    #[test]
    fn vm_toml_file_lock_child_helper() {
        let Some(lock_path) = std::env::var_os("REIMS_TEST_FILE_LOCK") else {
            return;
        };
        let lock_path = PathBuf::from(lock_path);
        let ready = lock_path.with_extension("ready");
        let release = lock_path.with_extension("release");
        let lock = crate::fsutil::FileLock::try_acquire(&lock_path)
            .expect("child opens the lock file")
            .expect("child takes the lock");
        std::fs::write(&ready, b"ready").expect("child signals ready");
        while !release.exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(lock);
    }

    /// The OS lock excludes another process, not just another thread: a
    /// second process's writer waits until the holder exits.
    #[test]
    fn vm_toml_file_lock_excludes_another_process() {
        let directory = tempfile::tempdir().expect("temp dir");
        let lock_path = directory.path().join(CONFIG_LOCK_FILE);
        let ready = lock_path.with_extension("ready");
        let release = lock_path.with_extension("release");
        let mut child =
            std::process::Command::new(std::env::current_exe().expect("the test executable"))
                .args([
                    "--exact",
                    "vm::settings::tests::vm_toml_file_lock_child_helper",
                    "--nocapture",
                ])
                .env("REIMS_TEST_FILE_LOCK", &lock_path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn the helper test process");
        // The helper is a spawned copy of this test binary; it takes the lock
        // within a second or two, so a 10 s deadline is ample and fails fast
        // on a wedged spawn instead of hanging near the old 60 s bound.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !ready.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the helper process never took the lock"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            crate::fsutil::FileLock::try_acquire(&lock_path)
                .expect("open the lock file")
                .is_none(),
            "another process holding the lock excludes this one"
        );
        std::fs::write(&release, b"release").expect("release the helper");
        let status = child.wait().expect("wait for the helper");
        assert!(status.success(), "helper exit status: {status}");
        assert!(
            crate::fsutil::FileLock::try_acquire(&lock_path)
                .expect("open the lock file")
                .is_some(),
            "the lock is free after the other process exits"
        );
    }

    /// The network setter re-makes its decisions inside the lock: a
    /// management MAC already present in the saved file (e.g. minted by an
    /// earlier writer) must survive the save instead of being replaced by a
    /// freshly minted one.
    #[test]
    fn set_vm_network_keeps_a_saved_mgmt_mac() {
        use reims_core::prelude::{NetworkConfig, NetworkMode};

        const CONCURRENT_MAC: &str = "52:54:00:11:22:33";

        let (_directory, root, name) = seeded_vm();
        let vm_dir = root.join("vms").join(&name);
        let mut saved = VmConfig::new(name.clone());
        let mut network = NetworkConfig::nat();
        network.mgmt_mac = Some(String::from(CONCURRENT_MAC));
        saved.set_network_config(network);
        crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &saved).expect("saved vm");

        let config = super::set_vm_network(&root, &name, |network| {
            network.mode = NetworkMode::Bridge;
            network.uplink_guid = Some(String::from("{12345678-9abc-def0-1122-334455667788}"));
            network.uplink_name = Some(String::from("Ethernet"));
        })
        .expect("bridge save");
        assert_eq!(
            reims_core::prelude::effective_network_config(&config)
                .mgmt_mac
                .as_deref(),
            Some(CONCURRENT_MAC),
            "an existing management MAC is kept by the locked read"
        );
    }

    /// The disk-bus setter checks `installer_attached` on the locked fresh
    /// read: an installer present in the saved file must refuse the change
    /// even when the in-memory copy is stale.
    #[test]
    fn set_vm_disk_bus_refuses_when_the_locked_file_shows_an_installer() {
        use reims_core::prelude::DiskBus;

        let (_directory, mut studio) = crate::test_support::test_studio();
        let root = studio.portable_root.clone();
        let name = studio.vm.name.clone();
        let vm_dir = root.join("vms").join(&name);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        let mut saved = VmConfig::new(name.clone());
        saved.installer_attached = true;
        crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &saved).expect("saved vm");
        // A stale in-memory copy that does not show the installer: the saver
        // must judge the fresh locked file, not this copy.
        studio.vm_config = Some(VmConfig::new(name.clone()));

        let error = super::set_vm_disk_bus(&mut studio, DiskBus::SataLegacy)
            .expect_err("an installer in the locked file must refuse");
        assert!(
            error.to_string().contains("installer"),
            "the refusal names the installer: {error}"
        );
        let on_disk = super::read_vm_config(&root, &name).expect("read back");
        assert!(on_disk.installer_attached, "the file is untouched");
        assert_eq!(on_disk.disk_bus, saved.disk_bus, "no disk-bus write");
    }

    /// A worker holding the config's in-process mutex must not block the UI
    /// path: like a held OS file lock, a held mutex makes the `TryOnce`
    /// saver refuse at once with the retry message.
    #[test]
    fn ui_savers_refuse_a_held_in_process_config_mutex() {
        let (_directory, root, name) = seeded_vm();
        let vm_dir = root.join("vms").join(&name);
        let mutex = super::config_mutex(&vm_dir);
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let held = mutex.lock().unwrap_or_else(|p| p.into_inner());
            locked_tx.send(()).expect("locked");
            release_rx.recv().expect("release");
            drop(held);
        });
        locked_rx.recv().expect("holder locked");

        let mut studio = crate::test_support::boot_with_root(&root);
        studio.vm.name = name.clone();
        studio.vm_config = Some(VmConfig::new(name.clone()));
        let started = std::time::Instant::now();
        let error = super::set_vm_sizing(&mut studio, 4096, 2)
            .expect_err("a held in-process mutex refuses");
        let elapsed = started.elapsed();
        release_tx.send(()).expect("release the holder");
        holder.join().expect("holder");

        assert!(
            elapsed < Duration::from_millis(500),
            "the UI path must not sleep on the in-process mutex (waited {elapsed:?})"
        );
        assert!(
            error.to_string().contains("retry"),
            "the refusal asks the user to retry: {error}"
        );
        let on_disk = super::read_vm_config(&root, &name).expect("read back");
        assert_eq!(
            on_disk.ram_mib,
            VmConfig::new(name).ram_mib,
            "a refused save writes nothing"
        );
    }
}
