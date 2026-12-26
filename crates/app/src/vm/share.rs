//! Per-VM share and drag-out staging roots.
//!
//! The first (legacy) VM keeps `<portable>/share`, so single-VM installs and
//! their host dropboxes keep their paths. Every additional VM gets its own
//! `<portable>/share/<vm>` root, so one guest cannot read, overwrite or
//! delete another VM's shared files or portal uploads. The engine-visible
//! drag-out exchange is likewise scoped per VM.

use std::path::{Path, PathBuf};

/// Safe VM folder names under `<root>/vms`, sorted.
fn vm_names(root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root.join("vms")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            (entry.file_type().is_ok_and(|kind| kind.is_dir())
                && reims_core::contracts::is_safe_name(&name))
            .then_some(name)
        })
        .collect();
    names.sort();
    names
}

/// The VM that owns the historical flat `<portable>/share` root: the one
/// whose persisted bridge port equals the host-wide default in
/// `settings.toml`, or the first VM when no port matches.
fn legacy_share_owner(root: &Path) -> Option<String> {
    let names = vm_names(root);
    let default_port = crate::settings::bridge_port_in(root);
    names
        .iter()
        .find(|name| crate::settings::bridge_port_for(root, name) == default_port)
        .cloned()
        .or_else(|| names.into_iter().next())
}

/// The guest-writable share root served by `vm_name`'s bridge.
pub(crate) fn share_dir(root: &Path, vm_name: &str) -> PathBuf {
    if vm_names(root).len() <= 1 || legacy_share_owner(root).as_deref() == Some(vm_name) {
        root.join("share")
    } else {
        root.join("share").join(vm_name)
    }
}

/// The engine-visible drag-out exchange for one VM.
///
/// The engine receives `REIMS_VGPU_WINDOW_DRAG_OUT_DIR` pointing here, so
/// staged drag files and requests from two running VMs never collide.
pub(crate) fn drag_out_dir(root: &Path, vm_name: &str) -> PathBuf {
    root.join("drag-out").join(vm_name)
}

/// The VM currently selected in `ui_settings.toml`, falling back to the
/// default VM name. Used by host-side loops that are bound to the active VM.
pub(crate) fn active_vm_name(root: &Path) -> String {
    crate::ui::load_ui_prefs(root)
        .active_vm
        .unwrap_or_else(|| String::from(reims_engine_mgr::DEFAULT_VM))
}

#[cfg(test)]
mod tests {
    use super::{active_vm_name, drag_out_dir, share_dir};

    #[test]
    fn share_roots_are_isolated_except_for_the_legacy_owner() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        std::fs::write(root.join("ui_settings.toml"), "active_vm = \"beta\"\n")
            .expect("ui settings");
        for name in ["alpha", "beta"] {
            std::fs::create_dir_all(root.join("vms").join(name)).expect("vm dir");
        }
        std::fs::write(root.join("vms/alpha/bridge.port"), "8080").expect("owner port");
        std::fs::write(root.join("vms/beta/bridge.port"), "8081").expect("beta port");
        assert_eq!(share_dir(root, "alpha"), root.join("share"));
        assert_eq!(share_dir(root, "beta"), root.join("share/beta"));
        assert_eq!(drag_out_dir(root, "alpha"), root.join("drag-out/alpha"));
        assert_eq!(drag_out_dir(root, "beta"), root.join("drag-out/beta"));
        assert_eq!(active_vm_name(root), "beta");
    }

    #[test]
    fn portal_uploads_are_isolated_per_vm_share_root() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        for name in ["alpha", "beta"] {
            std::fs::create_dir_all(root.join("vms").join(name)).expect("vm dir");
        }
        std::fs::write(root.join("vms/alpha/bridge.port"), "8080").expect("alpha port");
        std::fs::write(root.join("vms/beta/bridge.port"), "8081").expect("beta port");
        let alpha_uploads = share_dir(root, "alpha").join(".portal-uploads");
        let beta_uploads = share_dir(root, "beta").join(".portal-uploads");
        assert_ne!(alpha_uploads, beta_uploads);
        assert_ne!(drag_out_dir(root, "alpha"), drag_out_dir(root, "beta"));
    }
}
