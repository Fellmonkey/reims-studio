//! Resolved per-VM storage paths.
//!
//! A VM's contract lives under the portable root (`vms/<name>/vm.toml`), but
//! its large files can live in a folder chosen when the VM is created:
//!
//! * default (`storage_dir` absent): everything stays in `vms/<name>/`;
//! * custom (`storage_dir` set): the system disk and installer image live in
//!   `<storage_dir>/<name>/`, and downloaded installer images cache in
//!   `<storage_dir>/installers/`.
//!
//! OpenCore, firmware, the bridge token, the provision image and the engine
//! binding always stay in the VM folder inside the portable root.

use std::path::{Path, PathBuf};

use reims_core::prelude::{DiskKind, VmConfig};
use reims_engine_mgr::vm_dir;

/// The configured custom storage base, trimmed, when one is stored.
fn configured_base(config: &VmConfig) -> Option<&str> {
    config
        .storage_dir
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
}

/// Resolves a stored base path against `root` when it is relative. The
/// contract requires absolute paths; resolving defensively keeps a
/// hand-edited relative value from depending on the process working
/// directory.
fn resolve_base(root: &Path, base: &str) -> PathBuf {
    let path = Path::new(base);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

/// Whether the VM uses a custom storage base.
pub(crate) fn has_custom_storage(config: &VmConfig) -> bool {
    configured_base(config).is_some()
}

/// Ephemeral Stream runtime folder of a VM: `vms/<name>/runtime/` under the
/// portable root, never in a custom storage folder. It
/// holds `stream.endpoint`, `stream.password`, `session.view`, the VNC
/// socket and the longer-lived `apps.json`/`app-icons/`.
pub(crate) fn runtime_dir(root: &Path, name: &str) -> PathBuf {
    vm_dir(root, name).join("runtime")
}

/// Folder holding the VM's large files (system disk, installer image and
/// installer download cache when custom; the VM folder itself otherwise).
pub(crate) fn storage_dir(root: &Path, name: &str, config: &VmConfig) -> PathBuf {
    match configured_base(config) {
        Some(base) => resolve_base(root, base).join(name),
        None => vm_dir(root, name),
    }
}

/// Same resolution as [`storage_dir`] for a configuration draft that has
/// not been validated yet (Configure step previews and background jobs).
pub(crate) fn storage_dir_from_draft(root: &Path, name: &str, draft: &str) -> PathBuf {
    let draft = draft.trim();
    if draft.is_empty() {
        vm_dir(root, name)
    } else {
        resolve_base(root, draft).join(name)
    }
}

/// Path of the system disk: the custom storage folder's `disk.qcow2`, the
/// VM folder's `disk.qcow2`, or a raw passthrough host device verbatim.
/// Does not run compaction recovery (callers that open the image use
/// `disk::vm_disk_path` for that).
pub(crate) fn disk_path(root: &Path, name: &str, config: &VmConfig) -> PathBuf {
    if config.disk_kind == DiskKind::Raw
        && let Some(device) = config
            .raw_disk_path
            .as_deref()
            .map(str::trim)
            .filter(|device| !device.is_empty())
    {
        return PathBuf::from(device);
    }
    storage_dir(root, name, config).join("disk.qcow2")
}

/// Path of the attached macOS installer image.
pub(crate) fn installer_path(root: &Path, name: &str, config: &VmConfig) -> PathBuf {
    storage_dir(root, name, config).join("installer.img")
}

/// Folder where online/offline installer downloads cache: the shared
/// `<root>/installers` for default VMs, `<storage_base>/installers` for a
/// custom storage base so the download never fills the primary disk.
pub(crate) fn installers_dir(root: &Path, _name: &str, config: &VmConfig) -> PathBuf {
    match configured_base(config) {
        Some(base) => resolve_base(root, base).join("installers"),
        None => root.join("installers"),
    }
}

/// Top-level portable-root folders the launcher owns; a custom VM storage
/// folder may not land inside them (the default `vms/<name>` placement is
/// handled separately).
const RESERVED_ROOT_DIRS: [&str; 9] = [
    "vms",
    "engines",
    "cache",
    "installers",
    "reims-ctl",
    "share",
    "reports",
    "icons",
    "drag-out",
];

/// Whether a custom storage folder would collide with launcher-owned
/// data under `root` (for example choosing the portable root as the base
/// and naming the VM `vms`). Returns a human-readable reason on conflict.
pub(crate) fn storage_location_error(root: &Path, name: &str, config: &VmConfig) -> Option<String> {
    if !has_custom_storage(config) {
        return None;
    }
    let storage = storage_dir(root, name, config);
    if storage == vm_dir(root, name) {
        return None;
    }
    let normalized_root = reims_platform::paths::normalize_existing_ancestor(root);
    let normalized_storage = reims_platform::paths::normalize_existing_ancestor(&storage);
    let rel = normalized_storage.strip_prefix(&normalized_root).ok()?;
    let first = rel.components().next()?.as_os_str().to_string_lossy();
    if RESERVED_ROOT_DIRS.contains(&first.as_ref()) {
        return Some(format!(
            "storage folder {} overlaps launcher data under {}; choose another folder",
            storage.display(),
            root.display()
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        disk_path, has_custom_storage, installer_path, installers_dir, storage_dir,
        storage_dir_from_draft,
    };
    use reims_core::prelude::{DiskKind, VmConfig};
    use std::path::Path;

    #[test]
    fn default_vm_paths_stay_in_the_vm_folder_and_shared_installers_cache() {
        let root = Path::new("/portable");
        let config = VmConfig::new("macos-tahoe");
        assert!(!has_custom_storage(&config));
        assert_eq!(
            storage_dir(root, "macos-tahoe", &config),
            root.join("vms/macos-tahoe")
        );
        assert_eq!(
            disk_path(root, "macos-tahoe", &config),
            root.join("vms/macos-tahoe/disk.qcow2")
        );
        assert_eq!(
            installer_path(root, "macos-tahoe", &config),
            root.join("vms/macos-tahoe/installer.img")
        );
        assert_eq!(
            installers_dir(root, "macos-tahoe", &config),
            root.join("installers")
        );
    }

    #[test]
    fn custom_storage_moves_the_disk_installer_and_download_cache() {
        let root = Path::new("/portable");
        let mut config = VmConfig::new("macos-tahoe");
        config.storage_dir = Some(String::from("/fast/reims-vms"));
        assert!(has_custom_storage(&config));
        assert_eq!(
            storage_dir(root, "macos-tahoe", &config),
            Path::new("/fast/reims-vms/macos-tahoe")
        );
        assert_eq!(
            disk_path(root, "macos-tahoe", &config),
            Path::new("/fast/reims-vms/macos-tahoe/disk.qcow2")
        );
        assert_eq!(
            installer_path(root, "macos-tahoe", &config),
            Path::new("/fast/reims-vms/macos-tahoe/installer.img")
        );
        assert_eq!(
            installers_dir(root, "macos-tahoe", &config),
            Path::new("/fast/reims-vms/installers")
        );
    }

    #[test]
    fn raw_passthrough_still_points_at_the_host_device() {
        let root = Path::new("/portable");
        let mut config = VmConfig::new("macos-tahoe");
        config.disk_kind = DiskKind::Raw;
        config.raw_disk_path = Some(String::from("/dev/sdb"));
        config.storage_dir = Some(String::from("/fast/reims-vms"));
        assert_eq!(
            disk_path(root, "macos-tahoe", &config),
            Path::new("/dev/sdb")
        );
    }

    #[test]
    fn draft_preview_matches_the_resolved_config_paths() {
        let root = Path::new("/portable");
        assert_eq!(
            storage_dir_from_draft(root, "vm1", ""),
            root.join("vms/vm1")
        );
        assert_eq!(
            storage_dir_from_draft(root, "vm1", "/fast/vms"),
            Path::new("/fast/vms/vm1")
        );
    }
}
