//! The migration plan: what a portable root contributes, in copy
//! order, and the pure destination gates (space headroom, filesystem
//! classification, long-path warning).
//!
//! Inventory decision (phase 1): there is no single ready-made
//! "portable payload" list to reuse — the Linux update staging in
//! `update_check::install::stage_linux_extras` is an installer-side
//! pattern (desktop entry, Vulkan layer pair, `reims-clip-tool`,
//! `icons/`), not a migration inventory. So the plan copies:
//!
//! * the seven data directories in [`DATA_DIRS`], walked recursively;
//! * `icons/` when present (the Linux sidecar directory above);
//! * every regular file at the root except the ephemeral set — the
//!   migration marker itself, `ui_booting.flag`, `*.part`, `*.new`
//!   (a staged update binary) and atomic-write temporaries. The
//!   executable and its sidecars (`.dll`/`.so`/`.json`/`.desktop`,
//!   helper tools) ride along under this rule, which is exactly why
//!   no per-extension sidecar list is maintained here;
//! * never `cache/update/**` (a staged update and its install helper
//!   script live there, tied to the old binary's exit) and, with
//!   `skip_cache`, only `cache/*.tar.zst` at the top of `cache/`.
//!
//! Root directories outside the whitelist are not copied, except the
//! per-VM storage folders named by `storage_dir` in `vms/*/vm.toml` when
//! they sit inside the root. A custom storage folder outside the root
//! stays where it is and is not part of the copy.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use reims_core::prelude::{VmConfig, load_toml};

use super::{MARKER_FILE, MigrateOptions, MigrationError};

/// Data directories copied first, in this order.
pub(crate) const DATA_DIRS: [&str; 7] = [
    "engines",
    "cache",
    "vms",
    "reims-ctl",
    "installers",
    "share",
    "reports",
];

/// Root config files that make a folder look like a finished portable
/// root; also the root files an old-root cleanup removes.
pub(crate) const ROOT_CONFIG_FILES: [&str; 3] =
    ["settings.toml", "ui_settings.toml", "setup_done.flag"];

/// Free bytes demanded on top of the planned copy total.
pub(crate) const SPACE_HEADROOM_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Largest file a FAT32 volume can hold.
const FAT32_MAX_FILE_BYTES: u64 = 4_294_967_295;

/// One file slated for copying.
#[derive(Debug, Clone)]
pub(crate) struct PlannedFile {
    /// Path relative to the portable root (also the destination shape).
    pub rel: PathBuf,
    /// Absolute source path (under the canonical source root).
    pub src: PathBuf,
    /// Absolute destination path (under the resolved destination root).
    pub dst: PathBuf,
    /// Source size in bytes.
    pub size: u64,
    /// Source modification time, `None` when the filesystem reports none.
    pub modified: Option<SystemTime>,
}

/// The whole copy, in execution order: data directories first (in
/// [`DATA_DIRS`] order, sorted within each), then `icons/`, then the
/// root files last — a destination without its root configs is still
/// visibly incomplete, which the resume gate relies on.
#[derive(Debug, Clone, Default)]
pub(crate) struct MigrationPlan {
    /// Files in copy order.
    pub files: Vec<PlannedFile>,
    /// Total source bytes across [`Self::files`].
    pub total_bytes: u64,
    /// Whether any planned file exceeds the FAT32 ceiling.
    pub has_file_over_4gib: bool,
    /// Non-fatal inventory notes (skipped symlink directories, …).
    pub warnings: Vec<String>,
}

/// Builds the inventory of `src_root` for copying onto `dst_root`.
///
/// Symlinked directories are never followed: a link whose canonical
/// target is one of the directories currently being walked (a junction
/// cycle) is an error naming the path; any other symlinked directory
/// is skipped with a warning. Symlinked *files* copy as regular files
/// with the target's contents, size and timestamps.
///
/// # Errors
///
/// Returns [`MigrationError::CopyFailed`] for an unreadable entry and
/// [`MigrationError::Failed`] for a symlink/junction cycle.
pub(crate) fn build_plan(
    src_root: &Path,
    dst_root: &Path,
    opts: &MigrateOptions,
) -> Result<MigrationPlan, MigrationError> {
    let mut plan = MigrationPlan::default();
    let mut ancestors: Vec<PathBuf> = vec![src_root.to_path_buf()];

    for dir in DATA_DIRS {
        let dir_path = src_root.join(dir);
        let Ok(meta) = dir_path.symlink_metadata() else {
            continue;
        };
        if meta.file_type().is_symlink() {
            plan.warnings.push(format!(
                "skipping symlinked data directory {}",
                dir_path.display()
            ));
            continue;
        }
        if !meta.is_dir() {
            continue;
        }
        let canonical =
            super::canonical_clean(&dir_path).map_err(|source| MigrationError::CopyFailed {
                path: dir_path.clone(),
                source,
            })?;
        ancestors.push(canonical);
        let result = collect_dir(
            &dir_path,
            Path::new(dir),
            src_root,
            dst_root,
            opts,
            &mut ancestors,
            &mut plan,
        );
        ancestors.pop();
        result?;
    }

    // Per-VM custom storage folders inside the root are not in the fixed
    // whitelist; collect the VM's storage folder and its shared installer
    // cache so the VM's large files move with the root.
    for rel in custom_storage_rel_dirs(src_root) {
        let dir_path = src_root.join(&rel);
        let canonical =
            super::canonical_clean(&dir_path).map_err(|source| MigrationError::CopyFailed {
                path: dir_path.clone(),
                source,
            })?;
        ancestors.push(canonical);
        let result = collect_dir(
            &dir_path,
            &rel,
            src_root,
            dst_root,
            opts,
            &mut ancestors,
            &mut plan,
        );
        ancestors.pop();
        result?;
    }

    // The Linux sidecar directory staged by the updater; kept with the
    // root payload rather than the data dirs.
    let icons = src_root.join("icons");
    if icons.is_dir()
        && !icons
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        let canonical =
            super::canonical_clean(&icons).map_err(|source| MigrationError::CopyFailed {
                path: icons.clone(),
                source,
            })?;
        ancestors.push(canonical);
        let result = collect_dir(
            &icons,
            Path::new("icons"),
            src_root,
            dst_root,
            opts,
            &mut ancestors,
            &mut plan,
        );
        ancestors.pop();
        result?;
    }

    // Root files last: binary, sidecars and configs.
    let mut root_entries: Vec<_> = read_sorted(src_root)?;
    root_entries.sort_by_key(|entry| entry.file_name());
    for entry in root_entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_ephemeral_root_file(&name) {
            continue;
        }
        let path = entry.path();
        let Ok(link_meta) = path.symlink_metadata() else {
            continue;
        };
        if link_meta.file_type().is_symlink() {
            match std::fs::metadata(&path) {
                Ok(meta) if meta.is_file() => {}
                Ok(_) => continue,
                Err(source) => {
                    return Err(MigrationError::CopyFailed { path, source });
                }
            }
        } else if !link_meta.is_file() {
            continue;
        }
        push_planned(&path, Path::new(&name), src_root, dst_root, &mut plan)?;
    }

    plan.total_bytes = plan
        .files
        .iter()
        .fold(0_u64, |sum, file| sum.saturating_add(file.size));
    plan.has_file_over_4gib = plan
        .files
        .iter()
        .any(|file| file.size > FAT32_MAX_FILE_BYTES);
    Ok(plan)
}

/// Relative paths of per-VM custom storage folders (and their shared
/// installer cache) that live inside `src_root` and are not already
/// covered by [`DATA_DIRS`] or `icons/`. Topmost roots win when one
/// configured folder is nested inside another.
pub(crate) fn custom_storage_rel_dirs(src_root: &Path) -> Vec<PathBuf> {
    let vms_root = src_root.join("vms");
    let Ok(entries) = std::fs::read_dir(&vms_root) else {
        return Vec::new();
    };
    let mut roots: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Ok(config) = load_toml::<VmConfig>(&entry.path().join("vm.toml")) else {
            continue;
        };
        let Some(base) = config
            .storage_dir
            .as_deref()
            .map(str::trim)
            .filter(|base| !base.is_empty())
        else {
            continue;
        };
        let base_path = Path::new(base);
        if !base_path.is_absolute() {
            continue;
        }
        for candidate in [base_path.join(&config.name), base_path.join("installers")] {
            let Ok(meta) = candidate.symlink_metadata() else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            let Ok(canonical) = super::canonical_clean(&candidate) else {
                continue;
            };
            let Ok(rel) = canonical.strip_prefix(src_root) else {
                continue;
            };
            let Some(first) = rel.components().next() else {
                continue;
            };
            let first = first.as_os_str().to_string_lossy();
            if DATA_DIRS.contains(&first.as_ref()) || first == "icons" {
                continue;
            }
            roots.push(rel.to_path_buf());
        }
    }
    roots.sort_by_key(|path| path.components().count());
    let mut topmost: Vec<PathBuf> = Vec::new();
    for rel in roots {
        if topmost.iter().any(|kept| rel.starts_with(kept)) {
            continue;
        }
        topmost.push(rel);
    }
    topmost.sort();
    topmost
}

/// Whether a root file name is ephemeral and never migrates: the
/// migration marker, a transient boot flag, partial downloads,
/// staged update binaries and atomic-write temporaries.
fn is_ephemeral_root_file(name: &str) -> bool {
    let lowered = name.to_ascii_lowercase();
    name == MARKER_FILE
        || name == "ui_booting.flag"
        || lowered.ends_with(".part")
        || lowered.ends_with(".new")
        || (name.starts_with('.') && lowered.ends_with(".tmp"))
}

/// Recursively collects one data directory into the plan. `ancestors`
/// holds the canonical paths of the directories on the current walk
/// stack, which is what makes a junction cycle detectable.
fn collect_dir(
    dir: &Path,
    rel_dir: &Path,
    src_root: &Path,
    dst_root: &Path,
    opts: &MigrateOptions,
    ancestors: &mut Vec<PathBuf>,
    plan: &mut MigrationPlan,
) -> Result<(), MigrationError> {
    let mut entries = read_sorted(dir)?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let rel = rel_dir.join(entry.file_name());
        // The staged-update cache and (optionally) the big engine
        // archives never migrate; see the module docs.
        if rel.starts_with("cache/update") {
            continue;
        }
        if opts.skip_cache
            && rel.parent() == Some(Path::new("cache"))
            && entry.file_name().to_string_lossy().ends_with(".tar.zst")
        {
            continue;
        }
        let link_meta = path
            .symlink_metadata()
            .map_err(|source| MigrationError::CopyFailed {
                path: path.clone(),
                source,
            })?;
        let file_type = link_meta.file_type();
        if file_type.is_symlink() {
            let target = std::fs::metadata(&path).map_err(|source| MigrationError::CopyFailed {
                path: path.clone(),
                source,
            })?;
            if target.is_dir() {
                let canonical =
                    super::canonical_clean(&path).map_err(|source| MigrationError::CopyFailed {
                        path: path.clone(),
                        source,
                    })?;
                if ancestors.contains(&canonical) {
                    return Err(MigrationError::Failed(format!(
                        "symlink/junction cycle at {} points back into the folder being copied",
                        path.display()
                    )));
                }
                plan.warnings
                    .push(format!("skipping symlinked directory {}", path.display()));
            } else if target.is_file() {
                push_planned(&path, &rel, src_root, dst_root, plan)?;
            } else {
                plan.warnings
                    .push(format!("skipping non-regular file {}", path.display()));
            }
            continue;
        }
        if file_type.is_dir() {
            let canonical =
                super::canonical_clean(&path).map_err(|source| MigrationError::CopyFailed {
                    path: path.clone(),
                    source,
                })?;
            ancestors.push(canonical);
            let result = collect_dir(&path, &rel, src_root, dst_root, opts, ancestors, plan);
            ancestors.pop();
            result?;
        } else if file_type.is_file() {
            push_planned(&path, &rel, src_root, dst_root, plan)?;
        } else {
            plan.warnings
                .push(format!("skipping non-regular file {}", path.display()));
        }
    }
    Ok(())
}

/// Reads a directory into a vector, mapping the failure onto the path.
fn read_sorted(dir: &Path) -> Result<Vec<std::fs::DirEntry>, MigrationError> {
    std::fs::read_dir(dir)
        .map(|entries| entries.flatten().collect())
        .map_err(|source| MigrationError::CopyFailed {
            path: dir.to_path_buf(),
            source,
        })
}

/// Appends one file to the plan with the metadata the copy and the
/// resume check need (following symlinks, so a link file plans its
/// target's size and timestamps).
fn push_planned(
    src_path: &Path,
    rel: &Path,
    _src_root: &Path,
    dst_root: &Path,
    plan: &mut MigrationPlan,
) -> Result<(), MigrationError> {
    let meta = std::fs::metadata(src_path).map_err(|source| MigrationError::CopyFailed {
        path: src_path.to_path_buf(),
        source,
    })?;
    plan.files.push(PlannedFile {
        rel: rel.to_path_buf(),
        src: src_path.to_path_buf(),
        dst: dst_root.join(rel),
        size: meta.len(),
        modified: meta.modified().ok(),
    });
    Ok(())
}

/// Verdict of the destination-filesystem gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FsVerdict {
    /// The filesystem can hold this migration.
    Ok,
    /// The migration must not start; the payload says why.
    Blocker(String),
}

/// Pure filesystem gate over the destination label returned by a probe.
///
/// FAT32 (the `vfat`/`FAT` spellings included) caps files below
/// 4 GiB, so a data set holding a file over that ceiling blocks;
/// exFAT on Linux blocks outright (the bundled toolchain cannot
/// rely on its semantics there). Labels arrive in host spelling —
/// Linux mount kinds (`ext4`, `vfat`, `exfat`) or Windows volume
/// names (`NTFS`, `FAT32`, `FAT`, `exFAT`, `ReFS`) — and are matched
/// case-insensitively after trimming. Everything else — including an
/// unknown label — passes, and the probe layer above decides whether
/// "unknown" deserves a warning.
#[must_use]
pub fn classify_fs(fs_name: &str, has_file_over_4gib: bool, is_linux: bool) -> FsVerdict {
    let label = fs_name.trim().to_ascii_lowercase();
    let is_fat = label == "vfat" || label.contains("fat32") || label == "fat";
    if is_fat && has_file_over_4gib {
        return FsVerdict::Blocker(format!(
            "destination filesystem {fs_name} cannot hold a file larger than 4 GiB-1, \
             but the data folder contains one; use NTFS, exFAT, ext4 or APFS"
        ));
    }
    if label.contains("exfat") && is_linux {
        return FsVerdict::Blocker(format!(
            "destination filesystem {fs_name} is not supported for a Linux data folder; \
             use NTFS, ext4 or APFS"
        ));
    }
    FsVerdict::Ok
}

/// The 259-character warning for one planned destination path, or
/// `None`. A pure function so the whole rule is unit-testable; the
/// migration reports one aggregated warning when any path trips it.
#[must_use]
#[cfg_attr(
    not(windows),
    allow(
        dead_code,
        reason = "the 259-character warning is Windows-only (see datamigrate::preflight_migration); the pure rule stays covered by tests everywhere"
    )
)]
pub fn long_path_warning(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
    (text.len() > 259).then(|| {
        format!("path is {len} characters long, over the 259-character Windows limit: {text}")
    })
}

/// Best-effort destination filesystem label for the production probe.
/// Linux reads the mount table and Windows asks the volume API
/// (`NTFS`, `FAT32`, `exFAT`, …) — both through the one
/// `reims_platform::mounts::filesystem_at` probe the Doctor's Linux
/// filesystem fact shares. Hosts with neither live source (macOS)
/// return `None`. `None` means "unknown": warn, do not block.
#[cfg(any(target_os = "linux", windows))]
pub(crate) fn probe_fs_name_at(path: &Path) -> Option<String> {
    reims_platform::mounts::filesystem_at(path)
}

/// Fallback for [`probe_fs_name_at`] on hosts without a live source.
#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn probe_fs_name_at(_path: &Path) -> Option<String> {
    None
}
