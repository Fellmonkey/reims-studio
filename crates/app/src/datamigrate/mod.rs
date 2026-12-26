//! Phase-1 core of the portable data-folder migration: copy a whole
//! portable root to a new location, rewrite the generated absolute paths
//! it contains (`reims-ctl` registrations and suspend snapshots) at the
//! new prefix, verify the copy, and optionally clean the old root.
//!
//! The launcher's own configuration files (`settings.toml`,
//! `ui_settings.toml`, `vms/<name>/vm.toml`, `engine.id`, …) are
//! location-invariant except an optional per-VM `storage_dir` when it
//! points inside the root; that field is rewritten at the destination.
//! Absolute paths otherwise live in generated files: the
//! `reims-ctl/vms/<name>/vm.toml` registrations (`disk`, `opencore`,
//! `installer`, the `-L` firmware share in `extra_args`) and the sealed
//! suspend metadata (`media[]` plus its `config_hash`). Those are
//! repaired in place at the destination after the copy verifies. A
//! custom storage folder outside the root is not copied and keeps its
//! absolute path untouched.
//!
//! Commit protocol: the destination carries a
//! [`MARKER_FILE`] marker while the copy is in progress, and the marker
//! is removed only after verification and repair succeed. Nothing in the
//! source tree is touched before that commit point. If any step before
//! the commit fails, the destination is deliberately *not* deleted and
//! the marker stays behind: the caller (the `data migrate` CLI or the
//! GUI data-folder card, below) decides whether to resume into the
//! same destination, wipe it, or leave it for inspection. Resume is
//! safe — a file whose size and modification time already match the
//! source is skipped, and root configuration files copy last, so a
//! destination that still lacks
//! `settings.toml` reads as incomplete rather than as a live root.
//!
//! `delete_old` in this phase (no detached helper yet) removes the data
//! directories and root configs from the old root but keeps the
//! executable and its sidecars in place; whatever could not be removed
//! is listed in [`MigrationReport::warnings`].
//!
//! The CLI (`cli_cmd::datamigrate`) and GUI (Settings data-folder
//! card) callers drive [`migrate_data_sync`]; boot calls
//! [`repair_paths_at`] and Doctor reads [`stale_paths_at`].

mod copy;
mod plan;
mod repair;

#[cfg(test)]
mod storage_tests;
#[cfg(test)]
mod tests;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::actions::ctl::ctl_vm_dir;
use crate::suspend::META_FILE;
use crate::vm_inventory::{VmStatus, scan_with};

#[cfg(windows)]
pub(crate) use plan::long_path_warning;
pub(crate) use plan::{FsVerdict, classify_fs};
pub(crate) use repair::{repair_paths_at, stale_paths_at};

/// Marker file a destination carries from the first copy until the
/// commit point (verification + repair passed, marker removed).
pub(crate) const MARKER_FILE: &str = ".reims-migration-incomplete";

/// Options for one migration run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct MigrateOptions {
    /// Skip the downloadable engine archives under `cache/*.tar.zst`
    /// (top level of `cache/` only; everything else still copies).
    pub skip_cache: bool,
    /// After a successful commit, remove the data directories and root
    /// configs from the old root, keeping the executable and sidecars.
    pub delete_old: bool,
}

/// What one successful migration did.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct MigrationReport {
    /// Files actually copied by this run (resume-skipped files excluded).
    pub copied_files: u64,
    /// Bytes actually copied by this run (resume-skipped files excluded).
    pub copied_bytes: u64,
    /// `reims-ctl` registration files whose paths were rewritten.
    pub repaired_ctl: Vec<String>,
    /// Suspend metadata files whose media and hash were rewritten.
    pub repaired_suspend: Vec<String>,
    /// Non-fatal problems worth surfacing: broken VMs copied as-is,
    /// skipped symlinked directories, unknown free-space/filesystem
    /// probes, leftovers of the old root after `delete_old`.
    pub warnings: Vec<String>,
    /// Whether the old root was actually cleaned (only with
    /// `delete_old`; false when anything remains).
    pub old_root_cleaned: bool,
}

/// Why a migration refused or failed. The running/conflicting-VM and
/// destination guards are their own variants so the eventual CLI/GUI
/// surface can react (stop the VMs, pick another folder) instead of
/// guessing from message text.
#[derive(Debug)]
pub(crate) enum MigrationError {
    /// Any other refusal or failure, with its message.
    Failed(String),
    /// A refusal with no I/O failure behind it (suspended VM whose media
    /// escapes the source, a pending suspend marker, …).
    Refused(String),
    /// VMs that are running or in a pid conflict; nothing was touched.
    RunningVms(Vec<String>),
    /// The destination cannot be used (same as source, inside source,
    /// already a live root, its parent does not exist — or, for the
    /// boot-time [`repair_paths_at`] repair, the data root itself does
    /// not exist).
    BadDestination(String),
    /// The destination volume cannot hold the copy plus headroom.
    NoSpace {
        /// Bytes the copy needs, headroom included.
        needed: u64,
        /// Bytes free on the destination volume, when measured.
        available: u64,
    },
    /// The destination filesystem cannot hold this data set.
    FsBlocked(String),
    /// A file could not be copied.
    CopyFailed {
        /// Path that failed.
        path: PathBuf,
        /// Underlying I/O failure.
        source: std::io::Error,
    },
    /// The destination does not match the source after copying.
    VerificationFailed(String),
    /// The caller set the cancel flag; the marker stays in place.
    Cancelled,
}

impl fmt::Display for MigrationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed(message) => formatter.write_str(message),
            Self::Refused(message) => formatter.write_str(message),
            Self::RunningVms(names) => write!(
                formatter,
                "VM(s) {} are running or conflicted; stop them before migrating",
                names.join(", ")
            ),
            Self::BadDestination(message) => formatter.write_str(message),
            Self::NoSpace { needed, available } => write!(
                formatter,
                "destination has {available} free bytes but the migration needs {needed}"
            ),
            Self::FsBlocked(message) => formatter.write_str(message),
            Self::CopyFailed { path, source } => {
                write!(formatter, "cannot copy {}: {source}", path.display())
            }
            Self::VerificationFailed(message) => formatter.write_str(message),
            Self::Cancelled => formatter.write_str("migration cancelled"),
        }
    }
}

impl std::error::Error for MigrationError {}

/// Injectable host probes for the migration preflight, so the gates can
/// be unit-tested without a real QEMU, a full disk, or a FAT32 volume.
pub(crate) struct MigrationProbes<'a> {
    /// Whether a pidfile pid names a live QEMU process.
    pub qemu_alive: &'a dyn Fn(u32) -> bool,
    /// Free bytes on the volume holding a path, `None` when unmeasured.
    pub free_bytes: &'a dyn Fn(&Path) -> Option<u64>,
    /// Filesystem label of a path (`NTFS`, `FAT32`, …), `None` when unknown.
    pub fs_name: &'a dyn Fn(&Path) -> Option<String>,
    /// Whether this host runs Linux (the exFAT gate reads it).
    pub is_linux: bool,
}

/// Migrates the portable root at `src` to `dst` with the production
/// probes (real QEMU liveness and free-space reads).
///
/// `progress(done_bytes, total_bytes)` is called per copied chunk and
/// per resume-skipped file; `cancel` is honoured between chunks and
/// files. The source is never touched before the commit point, and on
/// any error before it the destination (with its marker) is left in
/// place for the caller to resume or discard — see the module docs.
///
/// # Errors
///
/// Returns [`MigrationError::RunningVms`] when a VM runs or conflicts,
/// [`MigrationError::BadDestination`] for an unusable destination,
/// [`MigrationError::Refused`] for a pending suspend or a suspended VM
/// whose media escapes the source, [`MigrationError::NoSpace`] /
/// [`MigrationError::FsBlocked`] for destination limits,
/// [`MigrationError::Cancelled`] when `cancel` is set, and
/// [`MigrationError::CopyFailed`] / [`MigrationError::VerificationFailed`]
/// / [`MigrationError::Failed`] for I/O and integrity failures.
pub(crate) fn migrate_data_sync(
    src: &Path,
    dst: &Path,
    opts: &MigrateOptions,
    progress: &dyn Fn(u64, u64),
    cancel: &AtomicBool,
) -> Result<MigrationReport, MigrationError> {
    let probes = production_probes();
    migrate_data_sync_with_probes(src, dst, opts, progress, cancel, &probes)
}

/// The host probes [`migrate_data_sync`] and [`plan_migration`] run
/// against (real QEMU liveness, free space and filesystem reads).
fn production_probes() -> MigrationProbes<'static> {
    MigrationProbes {
        qemu_alive: &|pid| reims_platform::qemu_process_is_alive(pid),
        free_bytes: &|path| reims_platform::free_bytes_at(path),
        fs_name: &|path| plan::probe_fs_name_at(path),
        is_linux: cfg!(target_os = "linux"),
    }
}

/// What a `--check` preflight measured, without copying anything.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MigrationPlanSummary {
    /// Canonical source root.
    pub src: PathBuf,
    /// Resolved destination root.
    pub dst: PathBuf,
    /// Whether the destination folder already exists (resume target).
    pub destination_exists: bool,
    /// Files the copy would transfer.
    pub files: u64,
    /// Source bytes across the plan.
    pub total_bytes: u64,
    /// `total_bytes` plus the space headroom the gate demands.
    pub needed_bytes: u64,
    /// Free bytes measured on the destination volume, when known.
    pub available_bytes: Option<u64>,
    /// Whether any planned file exceeds the FAT32 ceiling.
    pub has_file_over_4gib: bool,
    /// Non-fatal notes (unknown probes, long paths, broken VMs, …).
    pub warnings: Vec<String>,
}

/// Runs the migration preflight only — destination resolve, plan,
/// VM/suspend gates, space and filesystem gates, long-path notes —
/// and reports the measurements. Nothing is copied and the
/// destination is not created; the same refusals as
/// [`migrate_data_sync`] apply. For `data migrate --check`.
///
/// # Errors
///
/// The same [`MigrationError`] variants as [`migrate_data_sync`]'s
/// preflight.
pub(crate) fn plan_migration(
    src: &Path,
    dst: &Path,
    opts: &MigrateOptions,
) -> Result<MigrationPlanSummary, MigrationError> {
    let probes = production_probes();
    let preflight = preflight_migration(src, dst, opts, &probes)?;
    let destination_exists = preflight.dst_root.exists();
    Ok(MigrationPlanSummary {
        src: preflight.src_root,
        dst: preflight.dst_root,
        destination_exists,
        files: u64::try_from(preflight.plan.files.len()).unwrap_or(u64::MAX),
        total_bytes: preflight.plan.total_bytes,
        needed_bytes: preflight
            .plan
            .total_bytes
            .saturating_add(plan::SPACE_HEADROOM_BYTES),
        available_bytes: preflight.available_bytes,
        has_file_over_4gib: preflight.plan.has_file_over_4gib,
        warnings: preflight.warnings,
    })
}

/// One passed preflight: the resolved roots, the copy plan and the
/// accumulated warnings, ready for the copy stage.
struct MigrationPreflight {
    src_root: PathBuf,
    dst_root: PathBuf,
    plan: plan::MigrationPlan,
    warnings: Vec<String>,
    available_bytes: Option<u64>,
}

/// The shared preflight behind [`migrate_data_sync_with_probes`]
/// and [`plan_migration`]: source/destination resolve, the copy
/// plan, the VM and suspend gates, and the space/filesystem gates.
/// Writes nothing.
fn preflight_migration(
    src: &Path,
    dst: &Path,
    opts: &MigrateOptions,
    probes: &MigrationProbes<'_>,
) -> Result<MigrationPreflight, MigrationError> {
    if !src.is_dir() {
        return Err(MigrationError::Failed(format!(
            "source {} is not a data folder",
            src.display()
        )));
    }
    let src_root = canonical_clean(src).map_err(|source| MigrationError::CopyFailed {
        path: src.to_path_buf(),
        source,
    })?;
    let dst_root = resolve_destination(&src_root, dst)?;

    let plan = plan::build_plan(&src_root, &dst_root, opts)?;
    let mut warnings: Vec<String> = plan.warnings.clone();

    // VM gates, before anything is written: a live QEMU owns its files,
    // a pending suspend journal means an interrupted migration whose
    // outcome is unknown, and a suspended VM's metadata must be readable
    // so its media paths can be repaired (external media stays as is).
    let entries = scan_with(&src_root, "", &[], None, probes.qemu_alive);
    let running: Vec<String> = entries
        .iter()
        .filter(|entry| matches!(entry.status, VmStatus::Running { .. } | VmStatus::Conflict))
        .map(|entry| entry.name.clone())
        .collect();
    if !running.is_empty() {
        return Err(MigrationError::RunningVms(running));
    }
    if let Some(name) = pending_suspend_vms(&src_root).into_iter().next() {
        return Err(MigrationError::Refused(format!(
            "VM {name} has an unresolved suspend.pending.json; \
             resume or discard the suspend before migrating"
        )));
    }
    for entry in &entries {
        match &entry.status {
            VmStatus::Suspended => {
                let ctl_dir = ctl_vm_dir(&src_root, &entry.name);
                if crate::suspend::read_suspend_info(&ctl_dir).is_none() {
                    return Err(MigrationError::Refused(format!(
                        "VM {} is suspended but its suspend metadata cannot be read; \
                         discard the suspend before migrating",
                        entry.name
                    )));
                }
            }
            VmStatus::Broken { reason } => {
                warnings.push(format!(
                    "VM {} is broken and will be copied as-is: {reason}",
                    entry.name
                ));
            }
            VmStatus::Stopped | VmStatus::Running { .. } | VmStatus::Conflict => {}
        }
    }

    // Space and filesystem gates. An unmeasured free-space probe warns
    // instead of refusing (the copy itself will surface a real
    // ENOSPC); an unknown filesystem label skips the FS gate the same way.
    let needed = plan.total_bytes.saturating_add(plan::SPACE_HEADROOM_BYTES);
    let available_bytes = (probes.free_bytes)(dst_root.parent().unwrap_or(&dst_root));
    match available_bytes {
        Some(available) if available < needed => {
            return Err(MigrationError::NoSpace { needed, available });
        }
        Some(_) => {}
        None => warnings.push(String::from(
            "free space at the destination could not be measured; continuing without the space check",
        )),
    }
    match (probes.fs_name)(dst_root.parent().unwrap_or(&dst_root)) {
        Some(fs_name) => {
            if let FsVerdict::Blocker(reason) =
                classify_fs(&fs_name, plan.has_file_over_4gib, probes.is_linux)
            {
                return Err(MigrationError::FsBlocked(reason));
            }
        }
        None => warnings.push(String::from(
            "destination filesystem type is unknown; continuing without the filesystem check",
        )),
    }
    // The 259-character ceiling is a Windows path-semantics limit (the
    // message names Windows long-path support), so the warning is only
    // honest on Windows; Linux paths are not capped there.
    #[cfg(windows)]
    {
        let long_paths = plan
            .files
            .iter()
            .filter(|file| long_path_warning(&file.dst).is_some())
            .count();
        if long_paths > 0 {
            warnings.push(format!(
                "{long_paths} destination path(s) exceed 259 characters; \
                 Windows may need long-path support to open them"
            ));
        }
    }

    Ok(MigrationPreflight {
        src_root,
        dst_root,
        plan,
        warnings,
        available_bytes,
    })
}

/// [`migrate_data_sync`] with the preflight probes injected.
pub(crate) fn migrate_data_sync_with_probes(
    src: &Path,
    dst: &Path,
    opts: &MigrateOptions,
    progress: &dyn Fn(u64, u64),
    cancel: &AtomicBool,
    probes: &MigrationProbes<'_>,
) -> Result<MigrationReport, MigrationError> {
    let MigrationPreflight {
        src_root,
        dst_root,
        plan,
        mut warnings,
        ..
    } = preflight_migration(src, dst, opts, probes)?;

    // Copy, verify, repair, commit. The marker written by the copy
    // stays until every step below passed; a failure anywhere here
    // leaves the destination in place (module docs).
    let outcome = copy::copy_plan(&plan, &dst_root, progress, cancel)?;
    warnings.extend(copy::verify_plan(&plan, &dst_root)?);

    let mut repaired_ctl: Vec<String> = Vec::new();
    let mut repaired_suspend: Vec<String> = Vec::new();
    for vm_toml in vm_config_tomls(&dst_root) {
        match repair::repair_vm_storage_dir(&vm_toml, &src_root, &dst_root) {
            Ok(true) => validate_repaired(&vm_toml)?,
            Ok(false) => {}
            // A broken VM config is copied as-is (with the preflight
            // warning) rather than blocking the whole data migration.
            Err(error) => warnings.push(format!(
                "VM config {} was not repaired: {error}",
                vm_toml.display()
            )),
        }
    }
    for ctl_toml in ctl_vm_tomls(&dst_root) {
        let changed = repair::repair_ctl_vm_toml(&ctl_toml, &src_root, &dst_root)
            .map_err(MigrationError::Failed)?;
        validate_repaired(&ctl_toml)?;
        if changed {
            repaired_ctl.push(ctl_toml.display().to_string());
        }
    }
    for suspend_json in suspend_jsons(&dst_root) {
        // By the time the copy is repaired, failures are creation-step
        // failures like the ctl leg above (both `Failed`); the marker
        // stays for a resume, exactly as for a copy failure.
        let changed = repair::repair_suspend_json(&suspend_json, &src_root, &dst_root).map_err(
            |message| {
                MigrationError::Failed(format!(
                    "cannot repair suspend snapshot {}: {message}",
                    suspend_json.display()
                ))
            },
        )?;
        validate_repaired(&suspend_json)?;
        if changed {
            repaired_suspend.push(suspend_json.display().to_string());
        }
    }

    let marker = dst_root.join(MARKER_FILE);
    std::fs::remove_file(&marker).map_err(|source| MigrationError::CopyFailed {
        path: marker.clone(),
        source,
    })?;

    let mut old_root_cleaned = false;
    if opts.delete_old {
        let (cleaned, leftovers) = delete_old_root(&src_root);
        warnings.extend(leftovers);
        old_root_cleaned = cleaned;
    }

    Ok(MigrationReport {
        copied_files: outcome.copied_files,
        copied_bytes: outcome.copied_bytes,
        repaired_ctl,
        repaired_suspend,
        warnings,
        old_root_cleaned,
    })
}

/// Canonicalizes `path` and drops the Windows verbatim prefix
/// (`\\?\`, `\\?\UNC\`): stored paths in registrations and suspend
/// media never carry it, so roots kept in that spelling would never
/// match the strings being compared against them.
pub(super) fn canonical_clean(path: &Path) -> std::io::Result<PathBuf> {
    let canonical = std::fs::canonicalize(path)?;
    let text = canonical.display().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return Ok(PathBuf::from(format!(r"\\{rest}")));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return Ok(PathBuf::from(rest));
    }
    Ok(canonical)
}

/// Resolves and gates the destination: it must not be the source, must
/// not live inside it, must have an existing parent, and must not
/// already be a live root (a `settings.toml` means a completed folder
/// is sitting there — resume into an incomplete destination has none,
/// because root configs copy last).
fn resolve_destination(src_root: &Path, dst: &Path) -> Result<PathBuf, MigrationError> {
    let bad = |message: String| MigrationError::BadDestination(message);
    let Some(parent) = dst.parent() else {
        return Err(bad(format!(
            "destination {} has no parent folder",
            dst.display()
        )));
    };
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    if !parent.is_dir() {
        return Err(bad(format!(
            "destination parent {} does not exist",
            parent.display()
        )));
    }
    let Some(file_name) = dst.file_name() else {
        return Err(bad(format!(
            "destination {} has no folder name",
            dst.display()
        )));
    };
    let canonical_parent =
        canonical_clean(parent).map_err(|source| MigrationError::CopyFailed {
            path: parent.to_path_buf(),
            source,
        })?;
    let dst_root = canonical_parent.join(file_name);
    if dst_root == src_root {
        return Err(bad(format!(
            "destination {} is the source folder itself",
            dst.display()
        )));
    }
    if dst_root.starts_with(src_root) {
        return Err(bad(format!(
            "destination {} lies inside the source folder {}",
            dst.display(),
            src_root.display()
        )));
    }
    if dst_root.exists() && !dst_root.is_dir() {
        return Err(bad(format!(
            "destination {} exists and is not a folder",
            dst.display()
        )));
    }
    if dst_root.join("settings.toml").is_file() {
        return Err(bad(format!(
            "destination {} already contains settings.toml; \
             choose an empty or incomplete folder",
            dst.display()
        )));
    }
    Ok(dst_root)
}

/// VM names whose ctl folder holds a `suspend.pending.json`, found by
/// walking `reims-ctl/vms/` directly so even a folder the inventory
/// scan skipped (no contract, no disk) still hard-refuses the migration.
fn pending_suspend_vms(src_root: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let vms_root = src_root.join("reims-ctl").join("vms");
    let Ok(entries) = std::fs::read_dir(&vms_root) else {
        return names;
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    dirs.sort();
    for dir in dirs {
        if dir.join("suspend.pending.json").is_file()
            && let Some(name) = dir.file_name().and_then(|name| name.to_str())
        {
            names.push(name.to_owned());
        }
    }
    names
}

/// Every launcher VM contract under `root/vms/`, sorted.
fn vm_config_tomls(root: &Path) -> Vec<PathBuf> {
    let vms_root = root.join("vms");
    let Ok(entries) = std::fs::read_dir(&vms_root) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path().join("vm.toml"))
        .filter(|path| path.is_file())
        .collect();
    paths.sort();
    paths
}

/// Every ctl registration file under the destination, sorted.
fn ctl_vm_tomls(root: &Path) -> Vec<PathBuf> {
    vm_subfiles(root, "vm.toml")
}

/// Every sealed suspend metadata file under the destination, sorted.
fn suspend_jsons(root: &Path) -> Vec<PathBuf> {
    vm_subfiles(root, META_FILE)
}

/// `reims-ctl/vms/<name>/<file>` for every VM folder holding it, sorted.
fn vm_subfiles(root: &Path, file: &str) -> Vec<PathBuf> {
    let vms_root = root.join("reims-ctl").join("vms");
    let Ok(entries) = std::fs::read_dir(&vms_root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    dirs.sort();
    dirs.into_iter()
        .map(|dir| dir.join(file))
        .filter(|path| path.is_file())
        .collect()
}

/// A repaired file must still parse: a registration as TOML, suspend
/// metadata as its sealed record.
fn validate_repaired(path: &Path) -> Result<(), MigrationError> {
    let fail = |text: String| MigrationError::VerificationFailed(text);
    if path.file_name().and_then(|name| name.to_str()) == Some(META_FILE) {
        let raw = std::fs::read(path)
            .map_err(|source| fail(format!("cannot read repaired {}: {source}", path.display())))?;
        serde_json::from_slice::<crate::suspend::SuspendInfo>(&raw).map_err(|source| {
            fail(format!(
                "repaired suspend metadata {} no longer parses: {source}",
                path.display()
            ))
        })?;
    } else {
        let text = std::fs::read_to_string(path)
            .map_err(|source| fail(format!("cannot read repaired {}: {source}", path.display())))?;
        toml::from_str::<toml::Value>(&text).map_err(|source| {
            fail(format!(
                "repaired registration {} no longer parses: {source}",
                path.display()
            ))
        })?;
    }
    Ok(())
}

/// Phase-1 old-root cleanup (no detached helper yet): remove the data
/// directories plus the root configs, keep the executable, its
/// sidecars and `icons/` in place. Returns whether everything targeted
/// is actually gone, plus one warning per leftover.
fn delete_old_root(src_root: &Path) -> (bool, Vec<String>) {
    let mut warnings: Vec<String> = Vec::new();
    let extra_storage = plan::custom_storage_rel_dirs(src_root);
    let data_dirs: Vec<PathBuf> = plan::DATA_DIRS
        .iter()
        .map(PathBuf::from)
        .chain(extra_storage.iter().cloned())
        .collect();
    for dir in &data_dirs {
        let target = src_root.join(dir);
        if target.symlink_metadata().is_ok()
            && let Err(error) = crate::vm_delete::remove_dir_all_with_retry(&target)
        {
            warnings.push(format!(
                "old data folder {} was not removed: {error}",
                target.display()
            ));
        }
    }
    // Prune empty parents left by their removed custom storage child
    // folders (never the root itself or a folder holding other files).
    for rel in &extra_storage {
        let mut parent = rel.parent();
        while let Some(dir) = parent {
            if dir.as_os_str().is_empty() {
                break;
            }
            if std::fs::remove_dir(src_root.join(dir)).is_err() {
                break;
            }
            parent = dir.parent();
        }
    }
    for config in plan::ROOT_CONFIG_FILES {
        let target = src_root.join(config);
        match std::fs::remove_file(&target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => warnings.push(format!(
                "old config {} was not removed: {error}",
                target.display()
            )),
        }
    }
    let cleaned = data_dirs
        .iter()
        .all(|dir| src_root.join(dir).symlink_metadata().is_err())
        && plan::ROOT_CONFIG_FILES
            .iter()
            .all(|config| !src_root.join(config).exists());
    if !cleaned {
        warnings.push(String::from(
            "the old data folder was not fully cleaned; remove the leftovers listed above manually",
        ));
    }
    (cleaned, warnings)
}
