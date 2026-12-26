//! Custom per-VM storage in the `reims-ctl` registration plan.

use std::path::Path;

use reims_core::prelude::{GraphicsMode, VmConfig};

use super::{CreateFlagSupport, RegistrationContext, ctl_vm_dir, plan_registration};

fn plan_argv_at(
    root: &Path,
    config: &VmConfig,
    mac: &str,
    flags: CreateFlagSupport,
) -> Result<Vec<String>, crate::AppError> {
    let context = RegistrationContext {
        firmware_share: None,
        sockets: super::network_socket_paths(root, "vm1"),
    };
    plan_registration(root, config, mac, false, "", flags, &context).map(|plan| {
        plan.argv
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    })
}

/// A custom storage folder moves both the registered disk and installer
/// paths away from `vms/<name>/`, while OpenCore stays in the VM folder.
#[test]
fn plan_registration_uses_custom_storage_paths() {
    let root = Path::new(if cfg!(windows) {
        "C:/ReimsStudio"
    } else {
        "/portable"
    });
    let base = if cfg!(windows) {
        "D:/FastVms"
    } else {
        "/fast/vms"
    };
    let mut config = VmConfig::new("vm1");
    config.graphics = GraphicsMode::Reims;
    config.ram_mib = 8192;
    config.vcpus = 4;
    config.resolution.width = 1920;
    config.resolution.height = 1080;
    config.mac = String::from("52:54:00:11:22:33");
    config.installer_attached = true;
    config.storage_dir = Some(String::from(base));
    let argv = plan_argv_at(
        root,
        &config,
        "52:54:00:11:22:33",
        CreateFlagSupport {
            graphics_supported: true,
            forwards_supported: true,
            shape_supported: false,
            displays_supported: true,
            disk_controller_supported: true,
            usb_supported: true,
            disk_cache_supported: true,
            disk_cache_set_supported: false,
            stream_supported: true,
        },
    )
    .expect("custom storage plan");
    let value_after = |flag: &str| {
        argv.windows(2)
            .find(|pair| pair[0].as_str() == flag)
            .map(|pair| pair[1].as_str())
    };
    let expected_disk = crate::vm_paths::disk_path(root, "vm1", &config)
        .to_string_lossy()
        .into_owned();
    let expected_installer = crate::vm_paths::installer_path(root, "vm1", &config)
        .to_string_lossy()
        .into_owned();
    let expected_opencore = root
        .join("vms")
        .join("vm1")
        .join("OpenCore.qcow2")
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        value_after("--disk"),
        Some(expected_disk.as_str()),
        "{argv:?}"
    );
    assert_eq!(
        value_after("--installer"),
        Some(expected_installer.as_str()),
        "{argv:?}"
    );
    assert_eq!(
        value_after("--opencore"),
        Some(expected_opencore.as_str()),
        "{argv:?}"
    );
    let default_disk = root
        .join("vms")
        .join("vm1")
        .join("disk.qcow2")
        .to_string_lossy()
        .replace('\\', "/");
    let default_installer = root
        .join("vms")
        .join("vm1")
        .join("installer.img")
        .to_string_lossy()
        .replace('\\', "/");
    assert!(
        !argv.iter().any(|arg| {
            let normalized = arg.replace('\\', "/");
            normalized == default_disk || normalized == default_installer
        }),
        "default storage paths must not appear: {argv:?}"
    );
    let _ = ctl_vm_dir(root, "vm1");
}
