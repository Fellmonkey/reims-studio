//! Moving an existing VM's large files between storage folders.
//!
//! The Configure step (and `vm create`/`vm import --storage-dir`) chooses a
//! storage base when a VM is created; this module brings the same placement
//! to an existing VM. Only the launcher-owned heavy files move:
//! `disk.qcow2` and `installer.img`. The VM contract, OpenCore, firmware,
//! tokens and the provision image stay in `vms/<name>/`, and the shared
//! installer download cache stays per storage base.
//!
//! The move is copy-verify-commit: files stream to `*.reims-move.part`,
//! verify by size, then `vm.toml` gains the new `storage_dir` and the
//! `reims-ctl` registration's `disk`/`installer` paths are rewritten. The
//! old copies are removed only after both writes succeeded; a failure or
//! cancel before that leaves the original files and config untouched. A
//! running, suspended, raw-passthrough, or backing-parent VM refuses before
//! anything is written.

use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use reims_core::contracts::is_safe_name;
use reims_core::prelude::{DiskKind, Validate, VmConfig};
use reims_engine_mgr::Tool;

use crate::qimg::Qcow2Info;
use crate::ui::theme::{Notice, NoticeArg, Tone};
use crate::vm_inventory::{VmEntry, VmStatus};
use crate::{AppError, Studio};

/// Streaming copy chunk (8 MiB), matching the data-folder migration.
const CHUNK_BYTES: usize = 8 * 1024 * 1024;

/// Free space demanded on top of the copied bytes. Large enough for
/// filesystem metadata and qcow2 growth while the copy runs, small enough
/// that a destination drive holding only the VM still qualifies.
const SPACE_HEADROOM_BYTES: u64 = 256 * 1024 * 1024;

/// Suffix of the staging file beside a destination image.
const PART_SUFFIX: &str = "reims-move.part";

/// What one successful storage move did.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VmStorageMoveReport {
    /// Folder name of the VM that moved.
    pub name: String,
    /// Storage folder the files came from.
    pub from: PathBuf,
    /// Storage folder the files now live in.
    pub to: PathBuf,
    /// New `storage_dir` value (`None` means the default VM folder).
    pub new_base: Option<String>,
    /// The persisted VM contract with its new `storage_dir`.
    pub config: VmConfig,
    /// File names copied (`disk.qcow2`, `installer.img`).
    pub moved_files: Vec<String>,
    /// Source bytes copied.
    pub moved_bytes: u64,
    /// Whether the old custom storage folder was removed after its files
    /// moved (always false for the default `vms/<name>` folder, which keeps
    /// the contract and firmware).
    pub old_storage_removed: bool,
    /// Non-fatal leftovers (normally old copies that could not be removed).
    pub warnings: Vec<String>,
}

/// Why a storage move refused or failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VmStorageMoveError {
    /// A precondition refused before anything was written.
    Refused(String),
    /// The destination volume cannot hold the copy plus headroom.
    NoSpace {
        /// Bytes needed.
        needed: u64,
        /// Bytes free on the destination volume.
        available: u64,
    },
    /// The caller cancelled before commit; originals remain in place.
    Cancelled,
    /// An I/O or metadata write failed (originals remain unless the
    /// message says otherwise).
    Failed(String),
}

impl fmt::Display for VmStorageMoveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(message) | Self::Failed(message) => formatter.write_str(message),
            Self::NoSpace { needed, available } => write!(
                formatter,
                "destination has {available} free bytes but the storage move needs {needed}"
            ),
            Self::Cancelled => formatter.write_str("storage move cancelled"),
        }
    }
}

impl std::error::Error for VmStorageMoveError {}

/// Why the Machines page cannot start a storage move for a VM right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StorageMoveBlock {
    /// The VM is running, launching, being deleted, or a suspend operation
    /// is in flight.
    Running,
    /// A suspended snapshot exists; resume or discard it first.
    Suspended,
    /// Raw-passthrough VMs have no launcher-owned disk image to move.
    RawPassthrough,
    /// Another VM shares the process (the inventory's conflict state).
    Conflict {
        /// Folder name of the VM.
        name: String,
    },
    /// The VM contract is missing or invalid.
    Broken {
        /// Folder name of the VM.
        name: String,
        /// Why the contract could not be used.
        reason: String,
    },
}

impl StorageMoveBlock {
    /// The localized error notice for a refused action.
    pub(crate) fn notice(&self) -> Notice {
        match self {
            Self::Running => Notice::key(Tone::Error, "vms-storage-move-blocked-run"),
            Self::Suspended => Notice::key(Tone::Error, "vms-storage-move-blocked-suspend"),
            Self::RawPassthrough => Notice::key(Tone::Error, "vms-storage-move-blocked-raw"),
            Self::Conflict { name } => Notice::key_args(
                Tone::Error,
                "vms-conflict",
                [("name", NoticeArg::text(name.clone()))],
            ),
            Self::Broken { name, reason } => Notice::key_args(
                Tone::Error,
                "vms-start-broken",
                [
                    ("name", NoticeArg::text(name.clone())),
                    ("reason", NoticeArg::text(reason.clone())),
                ],
            ),
        }
    }
}

/// Why `entry` cannot start a storage move right now, or `None` when it
/// can (busy slots are checked separately by the caller). The checks read
/// only the scanned entry plus the active VM's runtime flags.
pub(crate) fn move_block_reason(studio: &Studio, entry: &VmEntry) -> Option<StorageMoveBlock> {
    if entry.is_active {
        if studio.vm.launched
            || studio.vm.deleting
            || studio.suspend.busy
            || studio.pending_action.as_ref().is_some_and(|job| {
                matches!(
                    job.kind,
                    crate::ActionKind::Launch | crate::ActionKind::Restart
                )
            })
        {
            return Some(StorageMoveBlock::Running);
        }
        if studio.suspend.info.is_some() {
            return Some(StorageMoveBlock::Suspended);
        }
    } else {
        match &entry.status {
            VmStatus::Running { .. } => return Some(StorageMoveBlock::Running),
            VmStatus::Conflict => {
                return Some(StorageMoveBlock::Conflict {
                    name: entry.name.clone(),
                });
            }
            VmStatus::Suspended => return Some(StorageMoveBlock::Suspended),
            VmStatus::Stopped | VmStatus::Broken { .. } => {}
        }
    }
    let Some(config) = entry.usable_config() else {
        return Some(StorageMoveBlock::Broken {
            name: entry.name.clone(),
            reason: entry.broken_reason().unwrap_or_default(),
        });
    };
    if config.disk_kind == DiskKind::Raw {
        return Some(StorageMoveBlock::RawPassthrough);
    }
    None
}

/// Whether the active VM's settings card may open the storage-move modal.
pub(crate) fn active_move_available(studio: &Studio, config: &VmConfig) -> bool {
    config.disk_kind != DiskKind::Raw
        && !studio.vm.launched
        && !studio.vm.deleting
        && !studio.suspend.busy
        && studio.suspend.info.is_none()
        && !studio.pending_action.as_ref().is_some_and(|job| {
            matches!(
                job.kind,
                crate::ActionKind::Launch | crate::ActionKind::Restart
            )
        })
        && !studio.vms.busy.contains_key(&studio.vm.name)
}

/// Injectable host/tool probes for storage moves, so guards and limits are
/// unit-testable without a real QEMU, qemu-img, or filled volume.
pub(crate) struct VmStorageMoveProbes<'a> {
    /// Whether a pidfile pid names a live QEMU process.
    pub qemu_alive: &'a dyn Fn(u32) -> bool,
    /// Free bytes on the volume holding a path, `None` when unmeasured.
    pub free_bytes: &'a dyn Fn(&Path) -> Option<u64>,
    /// Filesystem label of a path (`NTFS`, `FAT32`, …), `None` when unknown.
    pub fs_name: &'a dyn Fn(&Path) -> Option<String>,
    /// Whether this host runs Linux (the exFAT gate reads it).
    pub is_linux: bool,
    /// `qemu-img info` for one disk image, `None` when unavailable.
    pub disk_info: &'a dyn Fn(&Path) -> Option<Qcow2Info>,
}

/// Moves one existing VM's large files to the storage base in `draft`
/// (`""` means the default folder inside the portable root).
///
/// `engine_id` is the VM's installed engine, when present; its `qemu-img`
/// powers the clone-backing-parent guard. `progress(done, total)` is called
/// per copied chunk and cancel is honoured between chunks. The source is
/// untouched until the config and registration commit point.
///
/// # Errors
///
/// Returns [`VmStorageMoveError::Refused`] for running/suspended/raw/
/// backing-parent VMs and unusable or conflicting destinations,
/// [`VmStorageMoveError::NoSpace`] for a full destination,
/// [`VmStorageMoveError::Cancelled`] before commit, and
/// [`VmStorageMoveError::Failed`] for I/O or metadata write failures.
pub(crate) fn move_vm_storage_sync(
    root: &Path,
    name: &str,
    engine_id: Option<&str>,
    draft: &str,
    progress: &dyn Fn(u64, u64),
    cancel: &AtomicBool,
) -> Result<VmStorageMoveReport, VmStorageMoveError> {
    let info_of = |disk: &Path| {
        let engine_id = engine_id?;
        let img = reims_engine_mgr::tool(root, engine_id, Tool::QemuImg);
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        crate::qimg::info(&img, disk, &tr).ok()
    };
    let probes = VmStorageMoveProbes {
        qemu_alive: &|pid| reims_platform::qemu_process_is_alive(pid),
        free_bytes: &|path| reims_platform::free_bytes_at(path),
        fs_name: &probe_fs_name,
        is_linux: cfg!(target_os = "linux"),
        disk_info: &info_of,
    };
    move_vm_storage_sync_with_probes(root, name, draft, progress, cancel, &probes)
}

/// Best-effort destination filesystem label; unknown on hosts without a
/// live mount/volume source (macOS).
fn probe_fs_name(path: &Path) -> Option<String> {
    #[cfg(any(target_os = "linux", windows))]
    {
        reims_platform::mounts::filesystem_at(path)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = path;
        None
    }
}

/// A resolved destination for one storage move.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StorageDestination {
    /// New `storage_dir` value (`None` = default).
    pub new_base: Option<String>,
    /// Current storage folder.
    pub old_storage: PathBuf,
    /// Destination storage folder.
    pub new_storage: PathBuf,
}

/// Resolves and validates the destination draft against the current
/// contract: absolute path rules, reserved launcher folders, and no
/// overlap with the current storage folder. Pure enough to drive the
/// modal's enable state and error hint.
///
/// # Errors
///
/// Returns a human-readable refusal.
pub(crate) fn resolve_destination(
    root: &Path,
    current: &VmConfig,
    draft: &str,
) -> Result<StorageDestination, String> {
    let trimmed = draft.trim();
    let new_base = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    let mut next = current.clone();
    next.storage_dir.clone_from(&new_base);
    next.validate().map_err(|error| error.to_string())?;
    if let Some(reason) = crate::vm_paths::storage_location_error(root, &current.name, &next) {
        return Err(reason);
    }
    let old_storage = crate::vm_paths::storage_dir(root, &current.name, current);
    let new_storage = crate::vm_paths::storage_dir(root, &current.name, &next);
    if same_path(&old_storage, &new_storage) {
        return Err(String::from("the VM already uses this storage folder"));
    }
    if path_overlaps(&old_storage, &new_storage) {
        return Err(format!(
            "storage folder {} overlaps the current folder {}",
            new_storage.display(),
            old_storage.display()
        ));
    }
    Ok(StorageDestination {
        new_base,
        old_storage,
        new_storage,
    })
}

/// [`move_vm_storage_sync`] with its host and qemu-img probes injected.
pub(crate) fn move_vm_storage_sync_with_probes(
    root: &Path,
    name: &str,
    draft: &str,
    progress: &dyn Fn(u64, u64),
    cancel: &AtomicBool,
    probes: &VmStorageMoveProbes<'_>,
) -> Result<VmStorageMoveReport, VmStorageMoveError> {
    if !is_safe_name(name) {
        return Err(VmStorageMoveError::Refused(format!(
            "unsafe VM name '{name}'"
        )));
    }
    let config = crate::load_vm_config(root, name).ok_or_else(|| {
        VmStorageMoveError::Refused(format!("VM {name} has no usable configuration"))
    })?;
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, name);
    if let Some(pid) = crate::vm_inventory::pidfile_pid(&ctl_dir)
        && (probes.qemu_alive)(pid)
    {
        return Err(VmStorageMoveError::Refused(format!(
            "VM {name} is running; stop it before moving its storage"
        )));
    }
    if has_suspend_trace(&ctl_dir) {
        return Err(VmStorageMoveError::Refused(format!(
            "VM {name} is suspended or has an unresolved suspend; \
             resume or discard the saved state before moving its storage"
        )));
    }
    if config.disk_kind == DiskKind::Raw {
        return Err(VmStorageMoveError::Refused(format!(
            "VM {name} uses a raw-passthrough disk; there is no launcher disk image to move"
        )));
    }
    let destination =
        resolve_destination(root, &config, draft).map_err(VmStorageMoveError::Refused)?;
    let old_storage = destination.old_storage;
    let new_storage = destination.new_storage;
    let old_base = config.storage_dir.clone();
    let new_base = destination.new_base;
    let old_disk = old_storage.join("disk.qcow2");
    let old_installer = old_storage.join("installer.img");
    let new_disk = new_storage.join("disk.qcow2");
    let new_installer = new_storage.join("installer.img");

    let mut files: Vec<MoveFile> = Vec::new();
    if old_disk.is_file() {
        files.push(MoveFile::new(&old_disk, &new_disk, "disk.qcow2")?);
    }
    if old_installer.is_file() {
        files.push(MoveFile::new(
            &old_installer,
            &new_installer,
            "installer.img",
        )?);
    }
    if files.is_empty() {
        return Err(VmStorageMoveError::Refused(format!(
            "VM {name} has no disk or installer image to move"
        )));
    }

    if old_disk.is_file() {
        let children = crate::vm_clone::cow_children_with(root, &old_disk, probes.disk_info);
        if !children.is_empty() {
            return Err(VmStorageMoveError::Refused(format!(
                "{} is the backing disk for cloned VM(s) {}; \
                 delete those clones before moving the VM's storage",
                old_disk.display(),
                children.join(", ")
            )));
        }
    }
    for file in &files {
        if file.dst.exists() {
            return Err(VmStorageMoveError::Refused(format!(
                "destination {} already contains {}; choose another storage folder",
                new_storage.display(),
                file.name
            )));
        }
    }

    let total = files
        .iter()
        .fold(0_u64, |sum, file| sum.saturating_add(file.size));
    let probe_path = probe_path_for(&new_storage);
    let needed = total.saturating_add(SPACE_HEADROOM_BYTES);
    if let Some(available) = (probes.free_bytes)(&probe_path)
        && available < needed
    {
        return Err(VmStorageMoveError::NoSpace { needed, available });
    }
    let has_file_over_4gib = files.iter().any(|file| file.size > u64::from(u32::MAX));
    if let Some(fs_name) = (probes.fs_name)(&probe_path)
        && let crate::datamigrate::FsVerdict::Blocker(reason) =
            crate::datamigrate::classify_fs(&fs_name, has_file_over_4gib, probes.is_linux)
    {
        return Err(VmStorageMoveError::Refused(reason));
    }
    if cancel.load(Ordering::SeqCst) {
        return Err(VmStorageMoveError::Cancelled);
    }

    let storage_existed = new_storage.exists();
    std::fs::create_dir_all(&new_storage)
        .map_err(|error| copy_error("create", &new_storage, &error))?;
    let mut created: Vec<PathBuf> = Vec::new();
    let mut moved_files: Vec<String> = Vec::new();
    let mut done = 0_u64;
    let copy_result = (|| -> Result<(), VmStorageMoveError> {
        for file in &files {
            copy_file(file, total, &mut done, progress, cancel)?;
            created.push(file.dst.clone());
            moved_files.push(file.name.to_owned());
        }
        progress(done, total);
        Ok(())
    })();
    if let Err(error) = copy_result {
        cleanup_created(&created, &new_storage, storage_existed);
        return Err(error);
    }

    let old_storage_for_cfg = old_storage.clone();
    let new_base_for_cfg = new_base.clone();
    let updated_config = match crate::vm::update_vm_config(root, name, |current| {
        let current_storage = crate::vm_paths::storage_dir(root, name, current);
        if !same_path(&current_storage, &old_storage_for_cfg) {
            return Err(AppError::Invalid(String::from(
                "the VM's storage folder changed while files were being copied",
            )));
        }
        if current.disk_kind == DiskKind::Raw {
            return Err(AppError::Invalid(String::from(
                "the VM's disk changed to raw passthrough while files were being copied",
            )));
        }
        current.storage_dir.clone_from(&new_base_for_cfg);
        Ok(Some(()))
    }) {
        Ok((config, _)) => config,
        Err(error) => {
            cleanup_created(&created, &new_storage, storage_existed);
            return Err(VmStorageMoveError::Failed(format!(
                "cannot update vm.toml: {error}"
            )));
        }
    };

    let new_disk_path = crate::vm_paths::disk_path(root, name, &updated_config);
    let new_installer_path = crate::vm_paths::installer_path(root, name, &updated_config);
    if let Err(error) = rewrite_ctl_storage_paths(
        root,
        name,
        &new_disk_path,
        &new_installer_path,
        updated_config.installer_attached,
    ) {
        let rollback_base = old_base.clone();
        let rollback = crate::vm::update_vm_config(root, name, |current| {
            if current.storage_dir == new_base {
                current.storage_dir.clone_from(&rollback_base);
            }
            Ok(Some(()))
        });
        return match rollback {
            Ok(_) => {
                cleanup_created(&created, &new_storage, storage_existed);
                Err(VmStorageMoveError::Failed(format!(
                    "cannot update the reims-ctl registration: {error}"
                )))
            }
            Err(rollback_error) => Err(VmStorageMoveError::Failed(format!(
                "cannot update the reims-ctl registration: {error}; \
                 rolling back vm.toml also failed: {rollback_error}; \
                 copied files remain at {}",
                new_storage.display()
            ))),
        };
    }

    let mut warnings: Vec<String> = Vec::new();
    let mut moved_bytes = 0_u64;
    for file in &files {
        moved_bytes = moved_bytes.saturating_add(file.size);
        match std::fs::remove_file(&file.src) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => warnings.push(format!(
                "old copy {} was left behind: {error}",
                file.src.display()
            )),
        }
    }
    let vm_dir = reims_engine_mgr::vm_dir(root, name);
    let mut old_storage_removed = false;
    if !same_path(&old_storage, &vm_dir) && old_storage.is_dir() {
        match std::fs::remove_dir(&old_storage) {
            Ok(()) => old_storage_removed = true,
            Err(error) => warnings.push(format!(
                "old storage folder {} was kept: {error}",
                old_storage.display()
            )),
        }
    }

    Ok(VmStorageMoveReport {
        name: name.to_owned(),
        from: old_storage,
        to: new_storage,
        new_base,
        config: updated_config,
        moved_files,
        moved_bytes,
        old_storage_removed,
        warnings,
    })
}

/// One source file and its destination.
struct MoveFile {
    src: PathBuf,
    dst: PathBuf,
    name: &'static str,
    size: u64,
}

impl MoveFile {
    fn new(src: &Path, dst: &Path, name: &'static str) -> Result<Self, VmStorageMoveError> {
        let size = std::fs::metadata(src)
            .map_err(|error| copy_error("read metadata of", src, &error))?
            .len();
        Ok(Self {
            src: src.to_path_buf(),
            dst: dst.to_path_buf(),
            name,
            size,
        })
    }
}

/// Streams one file to a `.part` sibling, fixing its size and mtime before
/// renaming it into place. Cancellation removes the partial file.
fn copy_file(
    file: &MoveFile,
    total: u64,
    done: &mut u64,
    progress: &dyn Fn(u64, u64),
    cancel: &AtomicBool,
) -> Result<(), VmStorageMoveError> {
    let metadata = std::fs::metadata(&file.src)
        .map_err(|error| copy_error("read metadata of", &file.src, &error))?;
    if metadata.len() != file.size {
        return Err(VmStorageMoveError::Failed(format!(
            "{} changed size while preparing to move it",
            file.src.display()
        )));
    }
    let modified = metadata.modified().ok();
    let part = crate::fsutil::sibling_path(&file.dst, PART_SUFFIX);
    let result = (|| -> Result<(), VmStorageMoveError> {
        let mut reader = std::fs::File::open(&file.src)
            .map_err(|error| copy_error("open", &file.src, &error))?;
        let mut writer =
            std::fs::File::create(&part).map_err(|error| copy_error("create", &part, &error))?;
        let mut buffer = vec![0_u8; CHUNK_BYTES];
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(VmStorageMoveError::Cancelled);
            }
            let read = reader
                .read(&mut buffer)
                .map_err(|error| copy_error("read", &file.src, &error))?;
            if read == 0 {
                break;
            }
            writer
                .write_all(&buffer[..read])
                .map_err(|error| copy_error("write", &part, &error))?;
            let read = u64::try_from(read).unwrap_or(u64::MAX);
            *done = done.saturating_add(read);
            progress(*done, total);
            if cancel.load(Ordering::SeqCst) {
                return Err(VmStorageMoveError::Cancelled);
            }
        }
        writer
            .flush()
            .map_err(|error| copy_error("flush", &part, &error))?;
        writer
            .sync_all()
            .map_err(|error| copy_error("sync", &part, &error))?;
        if let Some(modified) = modified {
            writer
                .set_modified(modified)
                .map_err(|error| copy_error("set mtime on", &part, &error))?;
        }
        drop(writer);
        let copied = std::fs::metadata(&part)
            .map_err(|error| copy_error("read metadata of", &part, &error))?;
        if copied.len() != file.size {
            return Err(VmStorageMoveError::Failed(format!(
                "copied {} has {} bytes, expected {}",
                file.name,
                copied.len(),
                file.size
            )));
        }
        std::fs::rename(&part, &file.dst).map_err(|error| {
            VmStorageMoveError::Failed(format!(
                "cannot move {} into place at {}: {error}",
                file.name,
                file.dst.display()
            ))
        })
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

/// Removes destination files created before a failure; the directory is
/// removed too when this call was the one that created it.
fn cleanup_created(created: &[PathBuf], new_storage: &Path, storage_existed: bool) {
    for path in created {
        let _ = std::fs::remove_file(path);
    }
    if !storage_existed {
        let _ = std::fs::remove_dir(new_storage);
    }
}

/// Formats a copy-step I/O failure consistently.
fn copy_error(action: &str, path: &Path, error: &std::io::Error) -> VmStorageMoveError {
    VmStorageMoveError::Failed(format!("cannot {action} {}: {error}", path.display()))
}

/// Existing path to ask the space/filesystem probes about: the deepest
/// existing ancestor of `path`.
fn probe_path_for(path: &Path) -> PathBuf {
    path.ancestors()
        .find(|ancestor| !ancestor.as_os_str().is_empty() && ancestor.exists())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// Whether any suspend state or pending journal sits in the ctl folder.
fn has_suspend_trace(ctl_dir: &Path) -> bool {
    crate::suspend::has_suspend_state(ctl_dir)
        || crate::suspend::read_suspend_info(ctl_dir).is_some()
        || [
            "suspend.vmstate",
            "suspend.vmstate.tmp",
            "suspend.json",
            "suspend.json.tmp",
            "suspend.pending.json",
            "suspend.pending.json.tmp",
        ]
        .iter()
        .any(|name| ctl_dir.join(name).exists())
}

/// Rewrites the `reims-ctl` registration's top-level `disk` and `installer`
/// paths after a storage move. The tool owns this file, so only the values
/// of those two keys change: formatting, tables and unknown keys survive
/// byte-for-byte. Registrations with an older installer spelling elsewhere
/// (or missing one of the two keys) are left alone so the next start's
/// stale-registration check re-registers them cleanly with the new config.
///
/// Returns whether the file changed.
fn rewrite_ctl_storage_paths(
    root: &Path,
    name: &str,
    new_disk: &Path,
    new_installer: &Path,
    installer_attached: bool,
) -> Result<bool, String> {
    let path = crate::actions::ctl::ctl_vm_dir(root, name).join("vm.toml");
    if !path.is_file() {
        return Ok(false);
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    // An unparsable registration already re-registers on the next start;
    // leave it alone rather than turning a broken file into a move failure.
    if toml::from_str::<toml::Value>(&text).is_err() {
        return Ok(false);
    }
    let Some(updated) = rewrite_ctl_text(&text, new_disk, new_installer, installer_attached) else {
        return Ok(false);
    };
    toml::from_str::<toml::Value>(&updated).map_err(|error| {
        format!(
            "rewritten registration {} would not parse: {error}",
            path.display()
        )
    })?;
    crate::fsutil::write_atomic(&path, updated.as_bytes())
        .map_err(|error| format!("cannot rewrite {}: {error}", path.display()))?;
    Ok(true)
}

/// Pure line rewrite behind [`rewrite_ctl_storage_paths`]. Returns `None`
/// when the file should be left to the stale-registration check or does
/// not need changing.
fn rewrite_ctl_text(
    text: &str,
    new_disk: &Path,
    new_installer: &Path,
    installer_attached: bool,
) -> Option<String> {
    let disk_literal = format!("disk = {}", toml_path_literal(new_disk));
    let installer_literal = format!("installer = {}", toml_path_literal(new_installer));
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_owned).collect();
    let mut in_tables = false;
    let mut disk_index: Option<usize> = None;
    let mut installer_index: Option<usize> = None;
    let mut other_installer_mention = false;
    for (index, raw) in lines.iter().enumerate() {
        let body = raw.strip_suffix('\n').unwrap_or(raw);
        let body = body.strip_suffix('\r').unwrap_or(body);
        let trimmed = body.trim_start();
        if trimmed.starts_with('[') {
            in_tables = true;
        }
        let key = if in_tables {
            None
        } else {
            trimmed.split_once('=').map(|(key, _)| key.trim())
        };
        match key {
            Some("disk") if disk_index.is_none() => disk_index = Some(index),
            Some("installer") if installer_index.is_none() => installer_index = Some(index),
            _ => {
                if trimmed.to_ascii_lowercase().contains("installer.img") {
                    other_installer_mention = true;
                }
            }
        }
    }
    let disk_index = disk_index?;
    if other_installer_mention {
        // An older registration kept the installer inside extra_args; a
        // full re-register is the safe way to replace that spelling.
        return None;
    }
    if installer_attached && installer_index.is_none() {
        return None;
    }
    let replace_line = |raw: &str, replacement: &str| -> String {
        let (body, ending) = match raw.strip_suffix('\n') {
            Some(body) => (
                body.strip_suffix('\r').unwrap_or(body),
                if body.ends_with('\r') { "\r\n" } else { "\n" },
            ),
            None => (raw, ""),
        };
        let trimmed = body.trim_start();
        let leading = &body[..body.len() - trimmed.len()];
        format!("{leading}{replacement}{ending}")
    };
    lines[disk_index] = replace_line(&lines[disk_index], &disk_literal);
    if let Some(index) = installer_index {
        if installer_attached {
            lines[index] = replace_line(&lines[index], &installer_literal);
        } else {
            lines.remove(index);
        }
    }
    let updated = lines.concat();
    (updated != text).then_some(updated)
}

/// Renders a path as a TOML basic string using forward slashes (the
/// spelling the launcher's own registration argv uses on Windows).
fn toml_path_literal(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => {
                out.push_str(&format!("\\u{:04X}", u32::from(ch)));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// Whether two paths name the same place after normalizing their existing
/// ancestors; case-folded on Windows.
fn same_path(left: &Path, right: &Path) -> bool {
    let left = normalized_path_text(left);
    let right = normalized_path_text(right);
    if cfg!(windows) {
        left.eq_ignore_ascii_case(&right)
    } else {
        left == right
    }
}

/// Whether either path is the other or lies inside it.
fn path_overlaps(left: &Path, right: &Path) -> bool {
    let left = normalized_path_text(left);
    let right = normalized_path_text(right);
    let (left, right) = if cfg!(windows) {
        (left.to_lowercase(), right.to_lowercase())
    } else {
        (left, right)
    };
    is_prefix_path(&left, &right) || is_prefix_path(&right, &left)
}

/// String prefix check at separator boundaries (`C:/vms` is not a prefix
/// of `C:/vms2`).
fn is_prefix_path(prefix: &str, full: &str) -> bool {
    let prefix = prefix.trim_end_matches('/');
    if prefix.is_empty() {
        return true;
    }
    full == prefix
        || full
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// One normalized path spelling used by [`same_path`] and [`path_overlaps`].
fn normalized_path_text(path: &Path) -> String {
    let normalized = reims_platform::paths::normalize_existing_ancestor(path);
    normalized
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned()
}
