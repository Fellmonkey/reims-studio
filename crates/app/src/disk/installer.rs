//! Host-side `installer.img` removal helpers: path resolution, size,
//! suspend-media matching and the delete-with-freed-bytes operation.
//!
//! The removal is always explicit (opt-in with confirmation for the GUI,
//! `--yes` for the CLI); nothing here is called automatically after an
//! installation.

use std::path::{Path, PathBuf};

use reims_core::prelude::VmConfig;

/// Resolves `installer.img` for one VM: custom storage aware when a config
/// is loaded, the default `vms/<name>` folder otherwise.
pub(crate) fn installer_path_for(root: &Path, name: &str, config: Option<&VmConfig>) -> PathBuf {
    config.map_or_else(
        || reims_engine_mgr::vm_dir(root, name).join("installer.img"),
        |config| crate::vm_paths::installer_path(root, name, config),
    )
}

/// Size of `installer.img` when it is a file; `None` when absent.
pub(crate) fn installer_file_size(path: &Path) -> Option<u64> {
    std::fs::metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map(|metadata| metadata.len())
}

/// Normalizes a path spelling the way suspend media records are stored:
/// verbatim prefix stripped and separators folded to `/`.
fn normalize_media_path(raw: &str) -> String {
    raw.strip_prefix(r"\\?\").unwrap_or(raw).replace('\\', "/")
}

fn comparable_media_path(raw: &str) -> String {
    let normalized = normalize_media_path(raw);
    #[cfg(windows)]
    let normalized = normalized.to_lowercase();
    normalized
}

/// Whether any suspend media entry names the installer image.
pub(crate) fn media_references_installer(media: &[String], installer: &Path) -> bool {
    let installer = comparable_media_path(&installer.to_string_lossy());
    media
        .iter()
        .any(|entry| comparable_media_path(entry) == installer)
}

/// Removes one file and reports the bytes it freed. A missing file counts as
/// already removed and frees zero bytes.
///
/// # Errors
///
/// Returns the metadata or removal I/O error (other than not-found).
pub(crate) fn remove_file_reporting_freed(path: &Path) -> Result<u64, std::io::Error> {
    let known_len = match std::fs::metadata(path) {
        Ok(metadata) => Some(metadata.len()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    match std::fs::remove_file(path) {
        Ok(()) => Ok(known_len.unwrap_or(0)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        installer_file_size, installer_path_for, media_references_installer,
        remove_file_reporting_freed,
    };
    use std::path::Path;

    #[test]
    fn installer_path_follows_default_and_custom_storage() {
        let root = Path::new("/portable");
        let mut config = reims_core::prelude::VmConfig::new("macos");
        assert_eq!(
            installer_path_for(root, "macos", Some(&config)),
            root.join("vms/macos/installer.img")
        );
        assert_eq!(
            installer_path_for(root, "macos", None),
            root.join("vms/macos/installer.img")
        );
        config.storage_dir = Some(String::from("/fast/vms"));
        assert_eq!(
            installer_path_for(root, "macos", Some(&config)),
            Path::new("/fast/vms/macos/installer.img")
        );
    }

    #[test]
    fn size_and_removal_report_freed_bytes_and_missing_counts_as_removed() {
        let directory = tempfile::tempdir().expect("temp dir");
        let file = directory.path().join("installer.img");
        assert_eq!(installer_file_size(&file), None);
        assert_eq!(
            remove_file_reporting_freed(&file).expect("missing is already removed"),
            0
        );
        std::fs::write(&file, b"123456789").expect("seed");
        assert_eq!(installer_file_size(&file), Some(9));
        assert_eq!(remove_file_reporting_freed(&file).expect("remove file"), 9);
        assert!(!file.exists());
        assert_eq!(installer_file_size(&file), None);
    }

    #[test]
    fn suspend_media_matching_folds_verbatim_prefix_and_separators() {
        let installer = Path::new(r"C:\VMs\macos\installer.img");
        assert!(media_references_installer(
            &[String::from(r"\\?\C:\VMs\macos\installer.img")],
            installer
        ));
        assert!(media_references_installer(
            &[String::from("C:/VMs/macos/installer.img")],
            installer
        ));
        assert!(!media_references_installer(
            &[String::from("C:/VMs/macos/disk.qcow2")],
            installer
        ));
    }
}
