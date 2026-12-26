//! Per-VM storage folder coverage: creation puts the disk and installer
//! outside the portable root, inventory/delete follow that folder, and the
//! settings/Configure form rejects unsafe or malformed storage paths.

use std::path::Path;
use std::sync::atomic::AtomicU64;

use crate::test_support::boot_with_root;
use crate::{Field, InstallerKind, Message, Studio, create_vm, update, vm_create_job};
use reims_core::prelude::{VmConfig, load_toml};

fn write_engine(root: &Path, engine_id: &str) {
    let bundle = reims_engine_mgr::engine_dir(root, engine_id);
    std::fs::create_dir_all(bundle.join("firmware")).expect("firmware dir");
    std::fs::write(bundle.join("manifest.json"), "{}").expect("manifest");
    std::fs::write(bundle.join("firmware/OpenCore.qcow2"), b"oc").expect("opencore");
    std::fs::write(bundle.join("firmware/OVMF_VARS.fd"), b"vars").expect("vars");
}

fn studio_with_engine(root: &Path, engine_id: &str, storage: &Path) -> Studio {
    write_engine(root, engine_id);
    let mut studio = boot_with_root(root);
    studio.installed_engine_id = Some(engine_id.to_owned());
    studio.vm.name = String::from("macos-custom");
    studio.form.storage_dir_draft = storage.to_string_lossy().into_owned();
    studio.form.forward_ssh = false;
    studio
}

#[test]
fn custom_vm_storage_keeps_disk_and_installer_outside_the_root() {
    let root = tempfile::tempdir().expect("root");
    let storage = tempfile::tempdir().expect("storage");
    let mut studio = studio_with_engine(root.path(), "test-engine", storage.path());
    let job = vm_create_job(&studio).expect("vm job");
    let config = create_vm(&job).expect("create vm");
    assert_eq!(
        config.storage_dir.as_deref(),
        Some(storage.path().to_string_lossy().as_ref())
    );

    let vm_dir = root.path().join("vms/macos-custom");
    let heavy = storage.path().join("macos-custom");
    assert!(
        vm_dir.join("vm.toml").is_file(),
        "contract stays in the root"
    );
    assert!(
        vm_dir.join("OpenCore.qcow2").is_file(),
        "boot stays in the root"
    );
    assert!(
        heavy.join("disk.qcow2").is_file(),
        "disk moved to custom storage"
    );
    assert!(
        !vm_dir.join("disk.qcow2").exists(),
        "the default VM folder got no disk"
    );

    // The inventory reports the external disk and installer sizes.
    std::fs::write(heavy.join("installer.img"), b"installer").expect("installer file");
    let entries = crate::vm_inventory::scan_with(root.path(), "", &[], None, &|_| false);
    let entry = entries
        .iter()
        .find(|entry| entry.name == "macos-custom")
        .expect("entry");
    assert!(entry.images.system_disk.is_some(), "external disk reported");
    assert_eq!(
        entry.images.installer.map(|file| file.len),
        Some(9),
        "external installer reported"
    );

    // Custom installer preparation writes installer.img into the custom folder.
    std::fs::remove_file(heavy.join("installer.img")).expect("drop fixture installer");
    let util = root.path().join("reims-util");
    std::fs::write(&util, b"util").expect("util");
    let source = root.path().join("custom-installer.raw");
    std::fs::write(&source, b"raw-installer").expect("source");
    let done = AtomicU64::new(0);
    let total = AtomicU64::new(0);
    let english = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    let installers = crate::vm_paths::installers_dir(root.path(), &config.name, &config);
    crate::installer::prepare_installer_sync(crate::installer::InstallerJob {
        util: &util,
        img: &util,
        kind: InstallerKind::Custom,
        version: "",
        full_version: "",
        custom: source.to_string_lossy().as_ref(),
        portable_root: root.path(),
        installers: &installers,
        installer_dir: &heavy,
        done: &done,
        total: &total,
        tr: &english,
    })
    .expect("prepare installer");
    assert_eq!(
        std::fs::read(heavy.join("installer.img")).expect("installer"),
        b"raw-installer"
    );
    assert!(!vm_dir.join("installer.img").exists());

    // The wizard's form round-trips the custom storage folder into vm.toml.
    studio.vm_config = Some(config);
    let saved: VmConfig = load_toml(&vm_dir.join("vm.toml")).expect("saved config");
    assert_eq!(
        saved.storage_dir,
        studio
            .vm_config
            .as_ref()
            .and_then(|c| c.storage_dir.clone())
    );
    assert_eq!(
        crate::vm_paths::installer_path(root.path(), &saved.name, &saved),
        heavy.join("installer.img")
    );
}

#[test]
fn deleting_a_custom_storage_vm_removes_its_external_folder() {
    let root = tempfile::tempdir().expect("root");
    let storage = tempfile::tempdir().expect("storage");
    let name = "macos-custom";
    let mut config = VmConfig::new(name);
    config.storage_dir = Some(storage.path().to_string_lossy().into_owned());
    let vm_dir = root.path().join("vms").join(name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &config).expect("vm.toml");
    let heavy = crate::vm_paths::storage_dir(root.path(), name, &config);
    std::fs::create_dir_all(&heavy).expect("heavy dir");
    std::fs::write(heavy.join("disk.qcow2"), b"disk").expect("disk");
    std::fs::write(heavy.join("installer.img"), b"installer").expect("installer");

    let outcome = crate::delete_vm_sync(root.path(), name, None, true).expect("keep files");
    assert!(!outcome.vm_dir_removed);
    assert!(
        heavy.join("disk.qcow2").is_file(),
        "keep-files keeps external files"
    );

    let outcome = crate::delete_vm_sync(root.path(), name, None, false).expect("delete");
    assert!(outcome.vm_dir_removed);
    assert!(!heavy.exists(), "custom storage folder removed with the VM");
    assert!(
        storage.path().is_dir(),
        "the chosen base folder itself remains"
    );
}

#[test]
fn deleting_a_vm_never_removes_a_reserved_storage_folder() {
    let root = tempfile::tempdir().expect("root");
    let name = "vms";
    let mut config = VmConfig::new(name);
    // Hand-edited hostile config: base is the portable root, so the
    // computed storage folder is the launcher's own `vms/` container.
    config.storage_dir = Some(root.path().to_string_lossy().into_owned());
    let vm_dir = root.path().join("vms").join(name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &config).expect("vm.toml");
    let sibling = root.path().join("vms").join("keep-me");
    std::fs::create_dir_all(&sibling).expect("sibling");
    std::fs::write(sibling.join("vm.toml"), b"keep").expect("sibling file");

    crate::delete_vm_sync(root.path(), name, None, false).expect("delete");
    assert!(!vm_dir.exists(), "the VM's own config folder is removed");
    assert!(
        sibling.join("vm.toml").is_file(),
        "the vms container is never removed"
    );
}

#[test]
fn storage_folder_rejects_reserved_and_relative_paths() {
    let root = tempfile::tempdir().expect("root");
    let mut studio = studio_with_engine(root.path(), "test-engine", root.path());
    // Base equals the portable root and the VM name collides with `vms`.
    studio.vm.name = String::from("vms");
    let error = crate::vm::vm_config(&studio).expect_err("reserved folder");
    assert!(
        error.to_string().contains("overlaps launcher data"),
        "{error}"
    );

    // Relative, empty and traversal-bearing drafts fail contract validation.
    studio.vm.name = String::from("macos-custom");
    for draft in ["relative/path", "/tmp/../escape"] {
        studio.form.storage_dir_draft = String::from(draft);
        assert!(
            crate::vm::vm_config(&studio).is_err(),
            "draft {draft:?} must be refused"
        );
    }
    studio.form.storage_dir_draft = String::new();
    assert!(crate::vm::vm_config(&studio).is_ok(), "empty uses default");
    let _ = update(
        &mut studio,
        Message::Edit(Field::StorageDir, String::from("/tmp/x")),
    );
    assert_eq!(studio.form.storage_dir_draft, "/tmp/x");
}

#[test]
fn configure_view_renders_the_storage_row_on_every_installer_source() {
    let root = tempfile::tempdir().expect("root");
    let storage = tempfile::tempdir().expect("storage");
    let mut studio = studio_with_engine(root.path(), "test-engine", storage.path());
    studio.stage = crate::Stage::Setup(crate::SetupStep::Configure);
    for kind in [
        InstallerKind::Online,
        InstallerKind::Offline,
        InstallerKind::Custom,
        InstallerKind::ExistingDisk,
    ] {
        studio.installer.kind = kind;
        studio.form.raw_disk_passthrough = false;
        let _ = crate::ui::view(&studio);
    }
}

/// Every file in `dir` with its exact bytes, sorted by name: a refused
/// creation must leave the whole folder untouched, not just the checkpoint.
fn folder_snapshot(dir: &Path) -> Vec<(std::ffi::OsString, Vec<u8>)> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .expect("read folder")
        .map(|entry| {
            let entry = entry.expect("dir entry");
            let bytes = std::fs::read(entry.path()).expect("file bytes");
            (entry.file_name(), bytes)
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

#[test]
fn creating_a_vm_refuses_an_existing_vm_folder() {
    let root = tempfile::tempdir().expect("root");
    let storage = tempfile::tempdir().expect("storage");
    let studio = studio_with_engine(root.path(), "test-engine", storage.path());
    // Capture the job while the name is still free, then populate the folder
    // before `create_vm` runs: this also covers the race between the wizard's
    // preflight and its background creation worker.
    let job = vm_create_job(&studio).expect("vm job");
    let vm_dir = root.path().join("vms/macos-custom");
    std::fs::create_dir_all(&vm_dir).expect("existing vm folder");
    std::fs::write(vm_dir.join("vm.toml"), b"existing contract").expect("vm.toml");
    std::fs::write(vm_dir.join("bridge.token"), b"existing token").expect("bridge.token");
    std::fs::write(vm_dir.join("OpenCore.qcow2"), b"existing opencore").expect("opencore");
    std::fs::write(
        vm_dir.join("autoinstall.json"),
        br#"{"stage":"install_wait","status":"running"}"#,
    )
    .expect("stale checkpoint");
    let before = folder_snapshot(&vm_dir);

    let error = create_vm(&job).expect_err("must refuse an existing VM folder");
    assert_eq!(
        error.to_string(),
        "a VM named macos-custom already exists (vms/macos-custom)"
    );
    assert_eq!(
        folder_snapshot(&vm_dir),
        before,
        "the existing VM's metadata and autoinstall checkpoint stay untouched"
    );
    assert!(
        !storage.path().join("macos-custom").exists(),
        "no custom storage folder was claimed on refusal"
    );
}

#[test]
fn creating_a_vm_refuses_a_preexisting_custom_storage_folder() {
    let root = tempfile::tempdir().expect("root");
    let storage = tempfile::tempdir().expect("storage");
    let studio = studio_with_engine(root.path(), "test-engine", storage.path());
    let heavy = storage.path().join("macos-custom");
    std::fs::create_dir_all(&heavy).expect("pre-existing storage folder");
    std::fs::write(heavy.join("disk.qcow2"), b"old disk").expect("old disk");
    let before = folder_snapshot(&heavy);

    let job = vm_create_job(&studio).expect("vm job");
    let error = create_vm(&job).expect_err("must refuse an existing storage folder");
    assert!(
        error
            .to_string()
            .contains("already exists; choose another folder"),
        "{error}"
    );
    assert_eq!(
        folder_snapshot(&heavy),
        before,
        "the old disk stays untouched"
    );
    assert!(
        !root.path().join("vms/macos-custom").exists(),
        "refusal does not leave a VM skeleton behind"
    );
}

#[test]
fn vm_create_job_refuses_an_existing_vm_folder_before_the_worker() {
    let root = tempfile::tempdir().expect("root");
    let storage = tempfile::tempdir().expect("storage");
    let studio = studio_with_engine(root.path(), "test-engine", storage.path());
    let vm_dir = root.path().join("vms/macos-custom");
    std::fs::create_dir_all(&vm_dir).expect("existing vm folder");
    std::fs::write(vm_dir.join("autoinstall.json"), b"{}").expect("stale checkpoint");

    let error = vm_create_job(&studio).expect_err("must refuse an existing VM folder");
    assert_eq!(
        error.to_string(),
        "a VM named macos-custom already exists (vms/macos-custom)"
    );
    assert_eq!(
        std::fs::read(vm_dir.join("autoinstall.json")).expect("checkpoint"),
        b"{}"
    );
}
