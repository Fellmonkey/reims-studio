//! Data-folder migration with a per-VM `storage_dir`: a folder inside the
//! moved root travels with it (paths rewritten, old copy cleaned); an
//! external folder stays in place with its absolute paths untouched.

use std::path::Path;

use reims_core::prelude::{VmConfig, load_toml};

use super::MigrateOptions;
use super::repair_paths_at;
use super::tests::{VM, add_suspended, expected_hash, fake_root, run, slash, write_file};

const ENGINE: &str = reims_testkit::ENGINE_ID;

/// A per-VM storage folder inside the moved root is copied, its `vm.toml`
/// and ctl registration are rewritten to the destination prefix, and the
/// old folder is removed by `delete_old`.
#[test]
fn custom_storage_inside_the_root_moves_with_it() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (src, _files) = fake_root(directory.path());
    let base = src.join("custom-vms");
    let mut config = VmConfig::new(VM);
    config.storage_dir = Some(base.display().to_string());
    write_file(
        &src.join(format!("vms/{VM}/vm.toml")),
        toml::to_string(&config).expect("serialize").as_bytes(),
    );
    write_file(&base.join(format!("{VM}/disk.qcow2")), b"custom-disk");
    write_file(
        &base.join(format!("{VM}/installer.img")),
        b"custom-installer",
    );
    write_file(&base.join("installers/recovery.dmg"), b"custom-cache");
    std::fs::remove_file(src.join(format!("vms/{VM}/disk.qcow2"))).expect("old disk removed");
    std::fs::remove_file(src.join(format!("vms/{VM}/installer.img"))).expect("old installer");
    let ctl_text = format!(
        "disk = '{base}/{VM}/disk.qcow2'\n\
         opencore = '{root}/vms/{VM}/OpenCore.qcow2'\n\
         installer = '{base}/{VM}/installer.img'\n\
         extra_args = [\"-L\", \"{root}/engines/{ENGINE}/share/qemu\"]\n",
        base = slash(&base),
        root = slash(&src),
    );
    write_file(
        &crate::actions::ctl::ctl_vm_dir(&src, VM).join("vm.toml"),
        ctl_text.as_bytes(),
    );
    let dst = directory.path().join("dstdata");
    let opts = MigrateOptions {
        skip_cache: false,
        delete_old: true,
    };
    let report = run(&src, &dst, &opts, &|_| false, None).expect("migration");

    assert_eq!(
        std::fs::read(dst.join("custom-vms").join(VM).join("disk.qcow2")).expect("disk"),
        b"custom-disk"
    );
    assert_eq!(
        std::fs::read(dst.join("custom-vms").join(VM).join("installer.img")).expect("installer"),
        b"custom-installer"
    );
    assert_eq!(
        std::fs::read(dst.join("custom-vms/installers/recovery.dmg")).expect("cache"),
        b"custom-cache"
    );
    assert!(!dst.join(format!("vms/{VM}/disk.qcow2")).exists());
    let moved: VmConfig = load_toml(&dst.join(format!("vms/{VM}/vm.toml"))).expect("moved vm.toml");
    assert_eq!(
        reims_platform::paths::normalize_existing_ancestor(Path::new(
            moved.storage_dir.as_deref().expect("storage_dir kept")
        )),
        reims_platform::paths::normalize_existing_ancestor(&dst.join("custom-vms"))
    );
    let ctl = std::fs::read_to_string(crate::actions::ctl::ctl_vm_dir(&dst, VM).join("vm.toml"))
        .expect("ctl registration");
    assert!(ctl.contains("custom-vms"), "{ctl}");
    assert!(
        !ctl.replace('\\', "/")
            .to_lowercase()
            .contains(&slash(&src).to_lowercase()),
        "old root prefix gone from ctl: {ctl}"
    );
    assert!(report.old_root_cleaned, "warnings: {:?}", report.warnings);
    assert!(
        !src.join("custom-vms").exists(),
        "old custom storage removed"
    );
}

/// A per-VM storage folder outside the moved root stays external: the copy
/// leaves it in place, `vm.toml` and the ctl registration keep its absolute
/// paths, and a suspended VM's external media path survives the move.
#[test]
fn custom_storage_outside_the_root_keeps_its_absolute_paths() {
    let directory = tempfile::tempdir().expect("temp dir");
    let (src, _files) = fake_root(directory.path());
    let external = directory.path().join("external-storage");
    let mut config = VmConfig::new(VM);
    config.storage_dir = Some(external.display().to_string());
    write_file(
        &src.join(format!("vms/{VM}/vm.toml")),
        toml::to_string(&config).expect("serialize").as_bytes(),
    );
    write_file(&external.join(format!("{VM}/disk.qcow2")), b"external-disk");
    write_file(
        &external.join(format!("{VM}/installer.img")),
        b"external-installer",
    );
    let external_disk = slash(&external.join(format!("{VM}/disk.qcow2")));
    let external_installer = slash(&external.join(format!("{VM}/installer.img")));
    let ctl_text = format!(
        "disk = '{external_disk}'\n\
         opencore = '{root}/vms/{VM}/OpenCore.qcow2'\n\
         installer = '{external_installer}'\n\
         extra_args = [\"-L\", \"{root}/engines/{ENGINE}/share/qemu\"]\n",
        root = slash(&src),
    );
    write_file(
        &crate::actions::ctl::ctl_vm_dir(&src, VM).join("vm.toml"),
        ctl_text.as_bytes(),
    );
    add_suspended(&src, vec![external_disk.clone()]);
    let dst = directory.path().join("dstdata");

    let report = run(&src, &dst, &MigrateOptions::default(), &|_| false, None).expect("migration");

    assert_eq!(
        std::fs::read(external.join(format!("{VM}/disk.qcow2"))).expect("disk"),
        b"external-disk"
    );
    assert!(
        !dst.join("external-storage").exists(),
        "external folder not copied"
    );
    let moved: VmConfig = load_toml(&dst.join(format!("vms/{VM}/vm.toml"))).expect("moved vm.toml");
    assert_eq!(moved.storage_dir.as_deref(), config.storage_dir.as_deref());
    let ctl = std::fs::read_to_string(crate::actions::ctl::ctl_vm_dir(&dst, VM).join("vm.toml"))
        .expect("ctl registration");
    assert!(ctl.contains(&external_disk), "{ctl}");
    assert!(ctl.contains(&external_installer), "{ctl}");
    let info: crate::suspend::SuspendInfo = serde_json::from_slice(
        &std::fs::read(crate::actions::ctl::ctl_vm_dir(&dst, VM).join(crate::suspend::META_FILE))
            .expect("suspend meta"),
    )
    .expect("suspend parses");
    assert_eq!(info.media, vec![external_disk]);
    assert_eq!(info.config_hash, expected_hash(VM, &info.media));
    assert!(
        report.repaired_suspend.is_empty(),
        "unchanged external media needs no metadata rewrite: {:?}",
        report.repaired_suspend
    );

    // A second pass over the destination leaves everything alone.
    let second = repair_paths_at(&dst).expect("boot repair");
    assert!(
        !second
            .warnings
            .iter()
            .any(|warning| warning.contains("external-storage")),
        "external paths earn no stale warning: {:?}",
        second.warnings
    );
}

/// Moving the folder by hand leaves an in-root `storage_dir` naming the
/// old prefix; boot repair rewrites it to the existing suffix under the
/// current root and reports it once.
#[test]
fn boot_repair_rewrites_a_moved_in_root_storage_dir() {
    let directory = tempfile::tempdir().expect("temp dir");
    let old_root = directory.path().join("old-root");
    let root = directory.path().join("new-root");
    let mut config = VmConfig::new(VM);
    config.storage_dir = Some(old_root.join("custom-vms").display().to_string());
    write_file(
        &root.join(format!("vms/{VM}/vm.toml")),
        toml::to_string(&config).expect("serialize").as_bytes(),
    );
    write_file(
        &root.join(format!("vms/{VM}/disk.qcow2")),
        b"root-kept-disk",
    );
    write_file(&root.join("custom-vms/installers/cache.dmg"), b"cache");

    let report = repair_paths_at(&root).expect("boot repair");
    assert!(
        report
            .repaired_vm
            .iter()
            .any(|path| path.contains("vm.toml")),
        "repaired_vm: {:?}",
        report.repaired_vm
    );
    let repaired: VmConfig =
        load_toml(&root.join(format!("vms/{VM}/vm.toml"))).expect("repaired vm.toml");
    assert_eq!(
        reims_platform::paths::normalize_existing_ancestor(Path::new(
            repaired.storage_dir.as_deref().expect("storage_dir")
        )),
        reims_platform::paths::normalize_existing_ancestor(&root.join("custom-vms"))
    );
    let second = repair_paths_at(&root).expect("second boot repair");
    assert!(second.repaired_vm.is_empty(), "{:?}", second.repaired_vm);
}
