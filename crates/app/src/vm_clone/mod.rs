//! VM cloning as a copy-on-write (CoW) overlay.
//!
//! A clone gets a fresh `vms/<clone>` folder whose `disk.qcow2` is a qcow2
//! overlay backed by the source VM's disk (see [`crate::disk::create_overlay`]),
//! so cloning costs almost no host space. The price is that the source disk
//! becomes read-only in practice while any clone exists: every operation
//! that would rewrite, grow, roll back or delete it — start/resume, delete,
//! compaction, resize, snapshot restore — is refused while a clone still
//! backs onto it ([`ensure_not_backing_parent`]).
//!
//! Backing spelling, spike-probed on the bundled `qemu-img` build
//! (`engines/win64-master-20261203T114355Z/bin/qemu-img.exe`): both an
//! absolute backing path and `../<source>/disk.qcow2` are recorded verbatim
//! in `backing-filename`, and a relative one resolves against the overlay's
//! own folder (never the process cwd) at create and at every later open.
//! The relative spelling is the one this module writes: it survives moving
//! the whole portable folder, which an absolute path would not. The spike
//! also showed `qemu-img create` silently overwrites an existing
//! destination, so [`crate::disk::create_overlay`] refuses an existing
//! destination itself.
//!
//! The clone's `vm.toml` is a copy of the source's with a new name, a fresh
//! locally-administered MAC and renumbered host forwards; USB devices,
//! shared folders, the auto guest setup and the installer attachment are
//! cleared (they name the source's devices, folders and one-shot install
//! flow, and the clone must boot the installed system). Provisioning
//! (`provision_vm` with `create_disk = false`) mints fresh OpenCore/firmware
//! and `engine.id`; the source's `smbios.toml` and OpenCore image are never
//! copied. The bridge token is copied from the source when present (the
//! guest agent inside the clone already knows it) and generated otherwise.
//! The source VM's folder is never written to.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use reims_core::contracts::is_safe_name;
use reims_core::prelude::{ForwardProtocol, GuestForward, Validate, VmConfig};
use reims_engine_mgr::Tool;

use crate::AppResult;
use crate::actions::CtlClient;
use crate::actions::ctl::ctl_vm_dir;
use crate::i18n::Locale;
use crate::qimg::Qcow2Info;

/// What one successful clone created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VmCloneOutcome {
    /// Name of the new VM (its folder under `vms/`).
    pub(crate) name: String,
    /// Name of the VM that was cloned.
    pub(crate) source: String,
    /// The fresh MAC address the clone was configured with.
    pub(crate) mac: String,
    /// Backing reference recorded in the overlay, as spelled by
    /// [`backing_reference`] (the absolute sibling disk path).
    pub(crate) backing_file: String,
    /// Guest-visible size of the clone disk, equal to the source disk's.
    pub(crate) virtual_bytes: u64,
}

/// Why a clone refused or failed. `Refused` covers the preconditions checked
/// before anything is created (running/suspended VM, attached installer,
/// missing or uncloneable disk, taken name, forward-port overflow), so a
/// refusal guarantees no folder was touched; `Failed` covers the creation
/// steps, after which the partial clone folder has been removed again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VmCloneError {
    /// A precondition refused the clone before anything was created.
    Refused(String),
    /// A creation step failed; the partial clone folder was removed.
    Failed(String),
}

impl fmt::Display for VmCloneError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(message) | Self::Failed(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for VmCloneError {}

/// The recorded backing reference for a clone of `source`: the absolute
/// path of the source disk under the current portable root.
///
/// Absolute, not `../<source>/disk.qcow2`: `reims-ctl` canonicalizes
/// the disk path to a verbatim (`\\?\`) spelling when it builds the
/// QEMU command, and Windows rejects `..` segments inside verbatim
/// paths ("filename syntax is incorrect" when QEMU opens the backing
/// file) — a relative backing therefore cannot start on Windows.
/// Folder moves (and legacy relative-backed clones) are healed at
/// start time by rebasing onto the sibling disk under the then-current
/// root (see [`clone_backing_heal_target`]).
#[must_use]
pub(crate) fn backing_reference(root: &Path, source: &str, config: &VmConfig) -> PathBuf {
    crate::vm_paths::disk_path(root, source, config)
}

/// The default clone name for `source`: `<source>-clone`, then `-2`, `-3`,
/// … while the candidate is already taken. The taken check is
/// case-insensitive (folder names compare case-insensitively on Windows).
#[must_use]
pub(crate) fn default_clone_name(source: &str, taken: &[String]) -> String {
    let is_taken = |candidate: &str| {
        taken
            .iter()
            .any(|name| name.eq_ignore_ascii_case(candidate))
    };
    let first = format!("{source}-clone");
    if !is_taken(&first) {
        return first;
    }
    let mut suffix = 2_u32;
    loop {
        let candidate = format!("{source}-clone-{suffix}");
        if !is_taken(&candidate) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}

/// A fresh locally-administered unicast MAC (`52:54:00:XX:XX:XX`) that is
/// not in `taken` (compared case-insensitively), drawing three bytes per
/// attempt from `next_byte` for up to 64 attempts. `None` when every draw
/// collided.
#[must_use]
pub(crate) fn generate_unique_mac(
    taken: &[String],
    next_byte: &mut dyn FnMut() -> u8,
) -> Option<String> {
    let taken_upper: Vec<String> = taken
        .iter()
        .map(|mac| mac.trim().to_ascii_uppercase())
        .collect();
    for _attempt in 0..64 {
        let mac = format!(
            "52:54:00:{:02X}:{:02X}:{:02X}",
            next_byte(),
            next_byte(),
            next_byte()
        );
        if !taken_upper.iter().any(|seen| seen == &mac) {
            return Some(mac);
        }
    }
    None
}

/// Renumbers `forwards` onto free host ports for the clone: each forward's
/// host port moves to the next port at or after `source + 1` that is
/// neither in `reserved` (host ports other VMs' configs already forward,
/// `(port, protocol)` pairs), nor already assigned to this clone, nor
/// reported occupied on this host by `port_free`. Guest port, bind address,
/// guest address and protocol are unchanged.
///
/// # Errors
///
/// Returns a refusal when a forward would need a port past 65535. Callers
/// run this before creating any file, so an overflow leaves nothing behind.
pub(crate) fn remap_forwards(
    forwards: &[GuestForward],
    reserved: &[(u16, ForwardProtocol)],
    port_free: &dyn Fn(&GuestForward) -> bool,
) -> Result<Vec<GuestForward>, String> {
    let mut assigned: Vec<(u16, ForwardProtocol)> = Vec::new();
    let mut remapped = Vec::with_capacity(forwards.len());
    for forward in forwards {
        let mut candidate = u32::from(forward.host_port) + 1;
        let chosen = loop {
            if candidate > u32::from(u16::MAX) {
                return Err(format!(
                    "no free host port for the forward to guest port {} \
                     (every port from {} to 65535 is reserved or in use)",
                    forward.guest_port,
                    u32::from(forward.host_port) + 1,
                ));
            }
            #[expect(
                clippy::cast_possible_truncation,
                reason = "candidate is bounds-checked against u16::MAX above"
            )]
            let host_port = candidate as u16;
            let key = (host_port, forward.protocol);
            let blocked = reserved.contains(&key) || assigned.contains(&key);
            if !blocked {
                let mut trial = forward.clone();
                trial.host_port = host_port;
                if port_free(&trial) {
                    break trial;
                }
            }
            candidate += 1;
        };
        assigned.push((chosen.host_port, chosen.protocol));
        remapped.push(chosen);
    }
    Ok(remapped)
}

/// Lexically cleans `path`: drops `.` components and folds `..` onto the
/// previous normal component (a leading `..` of a relative path is kept).
fn lexical_clean(path: &Path) -> PathBuf {
    let mut cleaned = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let last_is_normal =
                    matches!(cleaned.components().next_back(), Some(Component::Normal(_)));
                if last_is_normal {
                    cleaned.pop();
                } else if !cleaned.is_absolute() {
                    cleaned.push("..");
                }
            }
            other => cleaned.push(other.as_os_str()),
        }
    }
    cleaned
}

/// Normalizes `path` for backing-parent comparison: lexically cleaned,
/// canonicalized when it exists (folding symlinks and `\\?\` spellings),
/// and lowercased on Windows, where paths compare case-insensitively.
#[must_use]
pub(crate) fn normalize_path_for_compare(path: &Path) -> PathBuf {
    let cleaned = lexical_clean(path);
    let resolved = std::fs::canonicalize(&cleaned).unwrap_or(cleaned);
    #[cfg(windows)]
    {
        PathBuf::from(resolved.to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    {
        resolved
    }
}

/// Resolves a recorded `backing-filename` against the disk that records it,
/// as qemu-img does when opening the overlay.
#[must_use]
pub(crate) fn resolve_backing(disk: &Path, backing: &str) -> PathBuf {
    let backing_path = Path::new(backing);
    if backing_path.is_absolute() {
        backing_path.to_path_buf()
    } else {
        disk.parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(
                || backing_path.to_path_buf(),
                |parent| parent.join(backing_path),
            )
    }
}

/// Where a clone overlay's recorded backing should point under the
/// current portable `root`, when it does not already: the sibling
/// source VM's disk (`vms/<source>/disk.qcow2`, source name taken from
/// the recorded backing's parent folder). `None` when the recorded
/// backing already resolves to that path (the post-heal spelling) or
/// no source name can be derived. Legacy relative spellings
/// (`../<source>/disk.qcow2`) and absolute spellings under a previous
/// root both map to the current-root sibling; the caller rebases the
/// overlay onto the returned path before starting the clone (see the
/// verbatim-path rationale on [`backing_reference`]).
#[must_use]
pub(crate) fn clone_backing_heal_target(
    root: &Path,
    disk: &Path,
    recorded: &str,
) -> Option<PathBuf> {
    let resolved = resolve_backing(disk, recorded);
    let source_name = resolved.parent()?.file_name()?.to_string_lossy();
    if source_name.is_empty() || source_name == "." || source_name == ".." {
        return None;
    }
    let expected = crate::load_vm_config(root, &source_name).map_or_else(
        || reims_engine_mgr::vm_dir(root, &source_name).join("disk.qcow2"),
        |config| backing_reference(root, &source_name, &config),
    );
    // A self-backing recording (filename only) names no source VM.
    if normalize_path_for_compare(&expected) == normalize_path_for_compare(disk) {
        return None;
    }
    // The criterion is the recorded *spelling*, not the resolved file:
    // a relative spelling resolves to the right sibling disk yet still
    // cannot be opened through the verbatim paths reims-ctl builds.
    let recorded_path = Path::new(recorded);
    if recorded_path.is_absolute()
        && normalize_path_for_compare(recorded_path) == normalize_path_for_compare(&expected)
    {
        None
    } else {
        Some(expected)
    }
}

/// The pure core of overlay-child detection: given `(vm name, disk path,
/// recorded backing)` per inventoried VM, the names whose disk's backing
/// resolves to `parent_disk`. The parent VM itself (its disk is the parent
/// disk) is never its own child. Sorted and deduplicated.
#[must_use]
pub(crate) fn backing_parent_children(
    entries: &[(String, PathBuf, Option<String>)],
    parent_disk: &Path,
) -> Vec<String> {
    let parent = normalize_path_for_compare(parent_disk);
    let mut children: Vec<String> = Vec::new();
    for (name, disk, backing) in entries {
        if normalize_path_for_compare(disk) == parent {
            continue;
        }
        let Some(backing) = backing else {
            continue;
        };
        if normalize_path_for_compare(&resolve_backing(disk, backing)) == parent {
            children.push(name.clone());
        }
    }
    children.sort();
    children.dedup();
    children
}

/// The names of the VMs whose system disk is a direct CoW child of
/// `parent_disk`, reading each inventoried VM's disk through `info_of`
/// (`qemu-img info`; a read failure counts as "not a child", so a missing
/// tool degrades the guard to a no-op rather than blocking everything).
#[must_use]
pub(crate) fn cow_children_with(
    root: &Path,
    parent_disk: &Path,
    info_of: &dyn Fn(&Path) -> Option<Qcow2Info>,
) -> Vec<String> {
    let entries = crate::vm_inventory::scan_with(root, "", &[], None, &|_| false);
    let mut inventoried: Vec<(String, PathBuf, Option<String>)> = Vec::new();
    for entry in &entries {
        if entry.images.system_disk.is_none() {
            continue;
        }
        let disk = entry.usable_config().map_or_else(
            || root.join(&entry.dir_rel).join("disk.qcow2"),
            |config| crate::vm_paths::disk_path(root, &entry.name, config),
        );
        let backing = info_of(&disk).and_then(|info| info.backing_file);
        inventoried.push((entry.name.clone(), disk, backing));
    }
    backing_parent_children(&inventoried, parent_disk)
}

/// [`cow_children_with`] reading disk info through the `qemu-img` at `img`.
#[must_use]
pub(crate) fn cow_children(root: &Path, parent_disk: &Path, img: &Path) -> Vec<String> {
    cow_children_with(root, parent_disk, &|disk| {
        let tr = crate::i18n::Translator::new(Locale::ENGLISH);
        crate::qimg::info(img, disk, &tr).ok()
    })
}

/// Refuses when `parent_disk` is the backing disk of any clone: rewriting,
/// growing, rolling back or deleting it would corrupt or strand those
/// clones.
///
/// # Errors
///
/// Returns a refusal naming the child VMs when at least one inventoried
/// VM's disk backs onto `parent_disk`.
pub(crate) fn ensure_not_backing_parent(
    root: &Path,
    parent_disk: &Path,
    img: &Path,
) -> Result<(), String> {
    let children = cow_children(root, parent_disk, img);
    if children.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} is the backing disk for cloned VM(s) {}; stop, delete or re-clone \
         those VMs before modifying or deleting the source disk",
        parent_disk.display(),
        children.join(", "),
    ))
}

/// Every folder name already present under `vms/` or `reims-ctl/vms/`,
/// inventoried or not: a clone target must be absent from both trees.
fn existing_dir_names(root: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for parent in [root.join("vms"), ctl_vm_dir(root, "").with_file_name("vms")] {
        let Ok(entries) = std::fs::read_dir(&parent) else {
            continue;
        };
        for entry in entries.flatten() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    names
}

/// The injectable tool/project probes [`clone_vm_sync_impl`] drives, so the
/// orchestration is testable without a real `qemu-img` (a script shim
/// cannot stand in for the `.exe` on Windows).
/// `qemu-img info` probe: (tool, disk) -> parsed info.
type DiskInfoFn<'a> = dyn Fn(&Path, &Path) -> AppResult<Qcow2Info> + 'a;
/// Overlay creation probe: (tool, backing, destination, locale) -> info.
type CreateOverlayFn<'a> = dyn Fn(&Path, &Path, &Path, Locale) -> AppResult<Qcow2Info> + 'a;
/// Host-port probe for one candidate forward.
type PortFreeFn<'a> = dyn Fn(&GuestForward) -> bool + 'a;

struct CloneIo<'a> {
    /// `qemu-img info` for one disk image.
    info: Box<DiskInfoFn<'a>>,
    /// Overlay creation (see [`crate::disk::create_overlay`]).
    create_overlay: Box<CreateOverlayFn<'a>>,
    /// Whether a forward's host port can be bound on this host right now.
    port_free: Box<PortFreeFn<'a>>,
}

/// Clones `source_name` under `root` as a CoW overlay of its system disk.
///
/// `clone_name` is the new VM's folder name, or generated by
/// [`default_clone_name`] when `None`. `gpu_select` is the host GPU-select
/// setting registration is made with. See the module docs for what the
/// clone's configuration carries and clears.
///
/// # Errors
///
/// Returns [`VmCloneError::Refused`] for a precondition failure (nothing
/// created) and [`VmCloneError::Failed`] for a creation-step failure (the
/// partial clone folder removed again; the source is never touched).
pub(crate) fn clone_vm_sync(
    root: &Path,
    source_name: &str,
    clone_name: Option<&str>,
    gpu_select: &str,
    locale: Locale,
) -> Result<VmCloneOutcome, VmCloneError> {
    clone_vm_sync_inner(
        root,
        source_name,
        clone_name,
        gpu_select,
        locale,
        &|pid| reims_platform::qemu_process_is_alive(pid),
        true,
    )
}

/// [`clone_vm_sync`] with the QEMU-liveness probe and the registration step
/// injected, so the refusal paths and the creation flow are testable
/// without a real QEMU or `reims-ctl` (the creation probes themselves are
/// injected one level deeper, in [`clone_vm_sync_impl`]).
pub(crate) fn clone_vm_sync_inner(
    root: &Path,
    source_name: &str,
    clone_name: Option<&str>,
    gpu_select: &str,
    locale: Locale,
    qemu_is_alive: &dyn Fn(u32) -> bool,
    do_register: bool,
) -> Result<VmCloneOutcome, VmCloneError> {
    let io = CloneIo {
        info: Box::new(move |img, disk| {
            let tr = crate::i18n::Translator::new(locale);
            crate::qimg::info(img, disk, &tr)
        }),
        create_overlay: Box::new(|img, backing, dst, locale| {
            crate::disk::create_overlay(img, backing, dst, locale)
        }),
        port_free: Box::new(|forward| {
            crate::actions::ctl::check_forward_port_free(forward).is_ok()
        }),
    };
    clone_vm_sync_impl(
        root,
        source_name,
        clone_name,
        gpu_select,
        locale,
        qemu_is_alive,
        do_register,
        &io,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "the injected probes ride alongside the public inputs; bundling them would hide the test seam"
)]
fn clone_vm_sync_impl(
    root: &Path,
    source_name: &str,
    clone_name: Option<&str>,
    gpu_select: &str,
    locale: Locale,
    qemu_is_alive: &dyn Fn(u32) -> bool,
    do_register: bool,
    io: &CloneIo<'_>,
) -> Result<VmCloneOutcome, VmCloneError> {
    let refused = |message: String| Err(VmCloneError::Refused(message));
    if !is_safe_name(source_name) {
        return refused(format!("unsafe VM name '{source_name}'"));
    }
    let entries = crate::vm_inventory::scan_with(root, "", &[], None, qemu_is_alive);
    let Some(entry) = entries.iter().find(|entry| entry.name == source_name) else {
        return refused(format!("no VM named {source_name} (see vm list)"));
    };
    let Some(source_config) = entry.usable_config().cloned() else {
        return refused(format!(
            "VM {source_name} has no usable configuration: {}",
            entry.broken_reason().unwrap_or_default()
        ));
    };

    let source_dir = reims_engine_mgr::vm_dir(root, source_name);
    let ctl_dir = ctl_vm_dir(root, source_name);
    if crate::vm_inventory::pidfile_pid(&ctl_dir).is_some_and(qemu_is_alive) {
        return refused(format!(
            "VM {source_name} is running; stop it before cloning"
        ));
    }
    if matches!(entry.status, crate::vm_inventory::VmStatus::Conflict) {
        return refused(format!(
            "VM {source_name} shares a process with another VM; refusing to clone it"
        ));
    }
    if crate::suspend::has_suspend_state(&ctl_dir)
        || crate::suspend::read_suspend_info(&ctl_dir).is_some()
    {
        return refused(format!(
            "VM {source_name} is suspended; resume it or discard the saved state before cloning"
        ));
    }
    if source_config.installer_attached {
        return refused(format!(
            "VM {source_name} has the installer attached; eject the installer before cloning"
        ));
    }
    let source_disk = crate::disk::vm_disk_path(root, source_name, &source_config);
    if !source_disk.is_file() {
        return refused(format!(
            "VM {source_name} has no system disk ({} missing)",
            source_disk.display()
        ));
    }
    let Some(engine_id) = entry.engine.installed_id().map(ToOwned::to_owned) else {
        return refused(format!(
            "VM {source_name}'s engine bundle is not installed; cannot clone its disk"
        ));
    };
    let img = reims_engine_mgr::tool(root, &engine_id, Tool::QemuImg);
    let base_info =
        (io.info)(&img, &source_disk).map_err(|error| VmCloneError::Refused(error.to_string()))?;
    crate::disk::ensure_cloneable(&base_info).map_err(VmCloneError::Refused)?;

    // Taken names cover the inventory and both on-disk trees, so a target
    // that exists only as a stray folder still blocks the clone.
    let mut taken_names: Vec<String> = entries.iter().map(|entry| entry.name.clone()).collect();
    for name in existing_dir_names(root) {
        if !taken_names.contains(&name) {
            taken_names.push(name);
        }
    }
    let name = match clone_name {
        Some(raw) => {
            let name = raw.trim();
            if !is_safe_name(name) {
                return refused(format!("unsafe clone name '{raw}'"));
            }
            if name.eq_ignore_ascii_case(source_name) {
                return refused(format!(
                    "clone name '{name}' must differ from the source VM name"
                ));
            }
            if taken_names
                .iter()
                .any(|taken| taken.eq_ignore_ascii_case(name))
            {
                return refused(format!("a VM named '{name}' already exists"));
            }
            name.to_owned()
        }
        None => default_clone_name(source_name, &taken_names),
    };

    let taken_macs: Vec<String> = entries
        .iter()
        .filter_map(|entry| entry.config.config())
        .map(|config| config.mac.clone())
        .collect();
    let Some(mac) = generate_unique_mac(&taken_macs, &mut || rand::random::<u8>()) else {
        return Err(VmCloneError::Failed(String::from(
            "could not generate a unique MAC address for the clone",
        )));
    };

    let reserved: Vec<(u16, ForwardProtocol)> = entries
        .iter()
        .filter(|entry| entry.name != source_name)
        .filter_map(|entry| entry.config.config())
        .flat_map(|config| config.forwards.iter().map(|f| (f.host_port, f.protocol)))
        .collect();
    let forwards = remap_forwards(&source_config.forwards, &reserved, &*io.port_free)
        .map_err(VmCloneError::Refused)?;

    // The clone config is the source's with a new identity: name, MAC and
    // renumbered forwards change; USB devices, shared folders and the
    // installer attachment are cleared. Everything else (sizing, graphics,
    // audio, displays, disk bus, hidpi, keymap, clipboard, verbose,
    // borderless, IME, scan policy, …) rides along unchanged.
    let mut clone_config = source_config.clone();
    clone_config.name.clone_from(&name);
    clone_config.mac.clone_from(&mac);
    clone_config.forwards = forwards;
    clone_config.usb_devices = Vec::new();
    clone_config.shared_folders = Vec::new();
    clone_config.installer_attached = false;
    clone_config
        .validate()
        .map_err(|error| VmCloneError::Refused(error.to_string()))?;

    let backing = backing_reference(root, source_name, &source_config);
    let clone_dir = reims_engine_mgr::vm_dir(root, &name);
    let clone_ctl_dir = ctl_vm_dir(root, &name);
    let clone_storage = crate::vm_paths::storage_dir(root, &name, &clone_config);
    let custom_storage = clone_storage != clone_dir;
    // Ensure the parent tree (the `vms` container) exists, then claim
    // the clone folder atomically with `create_dir` (which fails when
    // the name already exists). Two concurrent clones racing for the
    // same name resolve here - and only the clone that actually created
    // the folder may remove it on failure, so a loser never
    // `remove_dir_all`'s the winner's VM. `create_dir_all` would have
    // let both "succeed" and then race the cleanup below.
    if let Some(parent) = clone_dir.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::create_dir(&clone_dir).map_err(|error| {
        VmCloneError::Failed(format!("cannot create {}: {error}", clone_dir.display()))
    })?;
    if custom_storage {
        if let Some(parent) = clone_storage.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = std::fs::create_dir(&clone_storage) {
            let _ = std::fs::remove_dir_all(&clone_dir);
            let _ = std::fs::remove_dir_all(&clone_ctl_dir);
            return Err(VmCloneError::Failed(format!(
                "cannot create {}: {error}",
                clone_storage.display()
            )));
        }
    }

    // From here on the clone folder(s) exist: any failure removes them
    // again (best-effort) so a failed clone leaves no half-made VM behind.
    let outcome = (|| -> Result<VmCloneOutcome, VmCloneError> {
        let clone_disk = crate::vm_paths::disk_path(root, &name, &clone_config);
        let overlay_info = (io.create_overlay)(&img, &backing, &clone_disk, locale)
            .map_err(|error| VmCloneError::Failed(error.to_string()))?;
        crate::fsutil::write_toml(&clone_dir.join("vm.toml"), &clone_config)
            .map_err(|error| VmCloneError::Failed(error.to_string()))?;
        // Fresh OpenCore/firmware and engine.id for the clone's own engine;
        // no disk is created here (the overlay above is the system disk).
        crate::provision_vm(root, &engine_id, &clone_config, locale, false)
            .map_err(|error| VmCloneError::Failed(error.to_string()))?;
        // The clone gets a fresh bearer token AND a fresh per-VM bridge port:
        // sharing either with the source would let one VM's guest authenticate
        // into the other's bridge (a cross-VM data leak). Owner-only: the
        // token is a bearer credential.
        let fresh_token = format!("{:032x}", rand::random::<u128>());
        crate::fsutil::write_atomic_private(
            &clone_dir.join("bridge.token"),
            fresh_token.as_bytes(),
        )
        .map_err(|error| VmCloneError::Failed(error.to_string()))?;
        let clone_port = crate::bridge_port_for(root, &name);
        crate::settings::persist_bridge_port(root, &name, clone_port);
        // A source without a bridge.token gets a fresh token here; record its
        // last served token (if any) as a previous token so the cloned guest
        // tools can reach the clone's bridge and reconcile to the new token.
        if std::fs::read(source_dir.join("bridge.token")).is_err() {
            if let Ok(last) = std::fs::read_to_string(source_dir.join("bridge.last-token")) {
                crate::bridge::remember_previous_bridge_token(&clone_dir, last.trim());
            }
            if let Ok(previous) = std::fs::read_to_string(source_dir.join("bridge.previous-tokens"))
            {
                for token in previous.lines() {
                    crate::bridge::remember_previous_bridge_token(&clone_dir, token.trim());
                }
            }
        }
        // Stage the clone's own guest-tools payload (fresh token and port)
        // before registration so its guestfwd points at the clone's listener.
        if crate::vm::missing_guest_binaries().is_empty() {
            crate::vm::prepare_guest_agent(
                root,
                &name,
                &fresh_token,
                &clone_port.to_string(),
                reims_core::contracts::effective_clipboard_policy(&clone_config)
                    .limits
                    .max_text_bytes,
                reims_core::contracts::effective_network_config(&clone_config).mode,
                clone_config.guest_tools,
                clone_config.pkg_helper,
            )
            .map_err(|error| VmCloneError::Failed(error.to_string()))?;
        }
        if do_register {
            let client = CtlClient::at(root.to_path_buf(), engine_id.clone());
            client
                .register(&clone_config, false, gpu_select)
                .map_err(|error| VmCloneError::Failed(error.to_string()))?;
            // Sanity: the freshly registered VM must answer a show query
            // before the clone is reported as ready.
            client
                .show(&name)
                .map_err(|error| VmCloneError::Failed(error.to_string()))?;
        }
        Ok(VmCloneOutcome {
            name: name.clone(),
            source: source_name.to_owned(),
            mac,
            backing_file: backing.to_string_lossy().into_owned(),
            virtual_bytes: overlay_info.virtual_bytes,
        })
    })();
    if outcome.is_err() {
        let _ = std::fs::remove_dir_all(&clone_dir);
        let _ = std::fs::remove_dir_all(&clone_ctl_dir);
        if custom_storage {
            let _ = std::fs::remove_dir_all(&clone_storage);
        }
    }
    outcome
}

#[cfg(test)]
mod tests;

/// The real-`qemu-img` overlay/backing guard stays inline rather than in
/// `tests.rs`: it spawns the tool and prints skip reasons, which as a
/// sibling test file would need new spawn and print allowlist entries in
/// the architecture ratchet.
#[cfg(test)]
mod qemu_img_guard {
    use crate::i18n::Locale;
    use reims_core::prelude::VmConfig;
    use std::path::{Path, PathBuf};

    /// The bundled `qemu-img` of any engine bundle present in this
    /// checkout for the running host OS: the bundle folder prefix and
    /// the tool file name both follow the host (`win64-…` +
    /// `qemu-img.exe` on Windows, `linux64-…` + `qemu-img` elsewhere),
    /// instead of one pinned Windows bundle directory. Failing a
    /// bundle, a `qemu-img` on `PATH` counts too (the Linux nightly
    /// installs `qemu-utils` so its ignored run really exercises
    /// this test instead of skipping it). `None` (no bundle and no
    /// tool on `PATH` — the usual bare-CI case on Windows, where
    /// `engines/` is gitignored) skips the test.
    fn bundled_qemu_img() -> Option<PathBuf> {
        use reims_core::prelude::HostOs;
        let windows = matches!(HostOs::current(), HostOs::Windows);
        let prefix = if windows { "win64-" } else { "linux64-" };
        let tool = reims_engine_mgr::Tool::QemuImg.file_name_for(windows);
        let engines = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../engines");
        let mut bundles: Vec<PathBuf> = std::fs::read_dir(&engines)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|path| {
                path.is_dir()
                    && path
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with(prefix))
            })
            .collect();
        bundles.sort();
        // Newest bundle first (the folder names carry UTC timestamps,
        // so reverse lexical order is reverse chronological order).
        let bundled = bundles
            .iter()
            .rev()
            .map(|bundle| bundle.join("bin").join(tool))
            .find(|candidate| candidate.is_file());
        bundled.or_else(|| {
            // No bundle in this checkout: a system `qemu-img` on
            // `PATH` (Linux nightly's `qemu-utils`) still exercises
            // the real tool. Bare Windows dev checkouts usually
            // have neither, and the test skips as before.
            let path_var = std::env::var_os("PATH")?;
            std::env::split_paths(&path_var)
                .map(|dir| dir.join(tool))
                .find(|candidate| candidate.is_file())
        })
    }

    /// End-to-end overlay + backing-parent guards against the real bundled
    /// `qemu-img` when an engine bundle for this host OS is present in
    /// this checkout (it is gitignored, so a bare CI checkout skips
    /// rather than fails). Ignored by default: it needs a real
    /// `qemu-img` (the bundled one, or one on `PATH` — the Linux
    /// nightly installs `qemu-utils` for it); run explicitly with
    /// `--ignored`.
    #[test]
    #[ignore = "needs bundled qemu-img; run with --ignored"]
    fn real_qemu_img_overlay_and_backing_guards() {
        let Some(img) = bundled_qemu_img() else {
            eprintln!("skipping real qemu-img guard test: no bundled qemu-img for this host OS");
            return;
        };
        if !img.is_file() {
            eprintln!(
                "skipping real qemu-img guard test: {} not present",
                img.display()
            );
            return;
        }
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        // Two inventoried VMs (toml + real images) so the scans see them.
        for name in ["basevm", "kidvm"] {
            let vm_dir = root.join("vms").join(name);
            std::fs::create_dir_all(&vm_dir).expect("vm dir");
            let config = VmConfig::new(name);
            std::fs::write(
                vm_dir.join("vm.toml"),
                toml::to_string(&config).expect("serialize"),
            )
            .expect("vm.toml");
        }
        let base_disk = root.join("vms/basevm/disk.qcow2");
        let created = std::process::Command::new(&img)
            .args(["create", "-f", "qcow2"])
            .arg(&base_disk)
            .arg("64M")
            .output()
            .expect("create base");
        assert!(created.status.success(), "base create failed");

        let kid_disk = root.join("vms/kidvm/disk.qcow2");
        let overlay = crate::disk::create_overlay(
            &img,
            Path::new("../basevm/disk.qcow2"),
            &kid_disk,
            Locale::ENGLISH,
        )
        .expect("create overlay");
        assert_eq!(overlay.format, "qcow2");
        assert_eq!(overlay.virtual_bytes, 64 * 1024 * 1024);
        assert_eq!(
            overlay.backing_file.as_deref(),
            Some("../basevm/disk.qcow2"),
            "relative spelling recorded verbatim"
        );

        // The tool overwrites silently: our create refuses an existing dst.
        let refused = crate::disk::create_overlay(
            &img,
            Path::new("../basevm/disk.qcow2"),
            &kid_disk,
            Locale::ENGLISH,
        );
        assert!(refused.is_err(), "existing destination must be refused");

        // Child detection finds kidvm over basevm, and only that direction.
        assert_eq!(
            super::cow_children(root, &base_disk, &img),
            vec![String::from("kidvm")]
        );
        assert!(super::cow_children(root, &kid_disk, &img).is_empty());

        // Compact/resize/restore on the base refuse; snapshot create is fine.
        let progress = std::sync::atomic::AtomicU64::new(0);
        let compact = crate::disk::compact_disk(&img, &base_disk, &progress, Locale::ENGLISH);
        assert!(compact.is_err(), "compact on a backing parent must refuse");
        let resize = crate::disk::resize_disk(&img, &base_disk, "+64G", Locale::ENGLISH);
        assert!(resize.is_err(), "resize on a backing parent must refuse");
        let restore = crate::snapshot::run_snapshot_op(
            &img,
            &base_disk,
            crate::snapshot::SnapshotOp::Restore,
            "studio-1",
            Locale::ENGLISH,
        );
        assert!(restore.is_err(), "restore on a backing parent must refuse");
        let created_snap = crate::snapshot::run_snapshot_op(
            &img,
            &base_disk,
            crate::snapshot::SnapshotOp::Create,
            "studio-1",
            Locale::ENGLISH,
        );
        assert!(
            created_snap.is_ok(),
            "snapshot create on a backing parent stays allowed: {created_snap:?}"
        );
    }
}
