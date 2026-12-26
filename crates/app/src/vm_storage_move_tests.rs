//! Existing-VM storage migration coverage: moving disk and installer to a
//! custom base and back, registration rewrites, safety gates, cancel
//! cleanup, and the Machines-page modal handlers.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use reims_core::prelude::{DiskKind, Validate, VmConfig, load_toml};

use crate::qimg::{Qcow2CreateOptions, Qcow2Info};
use crate::state::{Load, VmOpKind};
use crate::vm_storage_move::{
    VmStorageMoveError, VmStorageMoveProbes, move_vm_storage_sync_with_probes, resolve_destination,
};
use crate::{Message, Studio, update};

fn slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn write_ctl_registration(root: &Path, name: &str, config: &VmConfig, installer_line: bool) {
    let disk = crate::vm_paths::disk_path(root, name, config);
    let installer = crate::vm_paths::installer_path(root, name, config);
    let opencore = reims_engine_mgr::vm_dir(root, name).join("OpenCore.qcow2");
    let extra = root.join("engines/test-engine/share/qemu");
    let mut text = format!(
        "name = \"{name}\"\nprofile = \"q35-x86_64\"\n\
         disk = '{}'\nopencore = '{}'\n",
        slash(&disk),
        slash(&opencore)
    );
    if installer_line {
        text.push_str(&format!("installer = '{}'\n", slash(&installer)));
    }
    text.push_str(&format!("extra_args = [\"-L\", \"{}\"]\n", slash(&extra)));
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, name);
    std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
    std::fs::write(ctl_dir.join("vm.toml"), text).expect("ctl vm.toml");
}

/// Writes a complete stopped VM (contract, boot files, large files and a
/// current-shape ctl registration) and returns its contract.
fn write_vm(root: &Path, name: &str, base: Option<&Path>, attached: bool) -> VmConfig {
    let mut config = VmConfig::new(name);
    config.installer_attached = attached;
    config.storage_dir = base.map(|path| path.display().to_string());
    config.validate().expect("fixture config validates");
    let vm_dir = reims_engine_mgr::vm_dir(root, name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &config).expect("vm.toml");
    for file in [
        "OpenCore.qcow2",
        "OVMF_CODE.fd",
        "OVMF_VARS.fd",
        "bridge.token",
        ".reims-studio-provision.img",
    ] {
        std::fs::write(vm_dir.join(file), b"keep").expect("boot/config side file");
    }
    let storage = crate::vm_paths::storage_dir(root, name, &config);
    std::fs::create_dir_all(&storage).expect("storage dir");
    std::fs::write(storage.join("disk.qcow2"), b"disk-bytes").expect("disk");
    std::fs::write(storage.join("installer.img"), b"installer-bytes").expect("installer");
    write_ctl_registration(root, name, &config, attached);
    config
}

fn run_move(
    root: &Path,
    name: &str,
    draft: &str,
    cancel: &AtomicBool,
) -> Result<crate::vm_storage_move::VmStorageMoveReport, VmStorageMoveError> {
    let info = |_disk: &Path| None;
    let probes = VmStorageMoveProbes {
        qemu_alive: &|_| false,
        free_bytes: &|_| Some(1_000_000_000_000),
        fs_name: &|_| Some(String::from("NTFS")),
        is_linux: false,
        disk_info: &info,
    };
    let progress = |_done: u64, _total: u64| {};
    move_vm_storage_sync_with_probes(root, name, draft, &progress, cancel, &probes)
}

#[test]
fn move_storage_moves_disk_installer_and_rewrites_registration() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().join("portable");
    std::fs::create_dir_all(&root).expect("root");
    let storage = directory.path().join("fast-vms");
    write_vm(&root, "vm1", None, true);
    let vm_dir = reims_engine_mgr::vm_dir(&root, "vm1");
    let new_dir = storage.join("vm1");
    let progress = std::sync::Mutex::new(Vec::new());
    let info = |_disk: &Path| None;
    let probes = VmStorageMoveProbes {
        qemu_alive: &|_| false,
        free_bytes: &|_| Some(1_000_000_000_000),
        fs_name: &|_| Some(String::from("NTFS")),
        is_linux: false,
        disk_info: &info,
    };
    let cancel = AtomicBool::new(false);
    let report = move_vm_storage_sync_with_probes(
        &root,
        "vm1",
        &storage.display().to_string(),
        &|done, total| progress.lock().expect("lock").push((done, total)),
        &cancel,
        &probes,
    )
    .expect("move");
    assert_eq!(report.moved_files, vec!["disk.qcow2", "installer.img"]);
    assert_eq!(report.moved_bytes, 10 + 15);
    assert_eq!(
        report.new_base.as_deref(),
        Some(storage.display().to_string().as_str())
    );
    assert_eq!(report.to, new_dir);
    assert!(!report.old_storage_removed, "default VM folder stays");
    let calls = progress.into_inner().expect("lock");
    assert!(
        calls.windows(2).all(|pair| pair[0].0 <= pair[1].0),
        "progress never decreases: {calls:?}"
    );
    assert_eq!(calls.last().map(|pair| pair.0), Some(25));
    assert_eq!(calls.last().map(|pair| pair.1), Some(25));

    assert_eq!(
        std::fs::read(new_dir.join("disk.qcow2")).expect("disk"),
        b"disk-bytes"
    );
    assert_eq!(
        std::fs::read(new_dir.join("installer.img")).expect("installer"),
        b"installer-bytes"
    );
    assert!(!vm_dir.join("disk.qcow2").exists());
    assert!(!vm_dir.join("installer.img").exists());
    for kept in [
        "vm.toml",
        "OpenCore.qcow2",
        "OVMF_CODE.fd",
        "OVMF_VARS.fd",
        "bridge.token",
        ".reims-studio-provision.img",
    ] {
        assert!(vm_dir.join(kept).is_file(), "{kept} stays in the VM folder");
    }
    let saved: VmConfig = load_toml(&vm_dir.join("vm.toml")).expect("saved config");
    assert_eq!(saved.storage_dir, report.new_base);
    assert_eq!(report.config.storage_dir, report.new_base);

    let ctl_path = crate::actions::ctl::ctl_vm_dir(&root, "vm1").join("vm.toml");
    let ctl_text = std::fs::read_to_string(&ctl_path).expect("ctl");
    let ctl: toml::Value = toml::from_str(&ctl_text).expect("ctl parses");
    assert_eq!(
        ctl.get("disk").and_then(toml::Value::as_str),
        Some(slash(&new_dir.join("disk.qcow2")).as_str())
    );
    assert_eq!(
        ctl.get("installer").and_then(toml::Value::as_str),
        Some(slash(&new_dir.join("installer.img")).as_str())
    );
    assert_eq!(
        ctl.get("opencore").and_then(toml::Value::as_str),
        Some(slash(&vm_dir.join("OpenCore.qcow2")).as_str())
    );
    assert!(
        ctl_text.contains("engines/test-engine/share/qemu"),
        "{ctl_text}"
    );
    assert!(
        !ctl_text
            .replace('\\', "/")
            .contains(&slash(&vm_dir.join("disk.qcow2"))),
        "old disk path gone: {ctl_text}"
    );
}

#[test]
fn move_storage_back_to_default_cleans_custom_folder_and_ctl_paths() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().join("portable");
    std::fs::create_dir_all(&root).expect("root");
    let storage = directory.path().join("external-vms");
    write_vm(&root, "vm1", Some(&storage), true);
    let cancel = AtomicBool::new(false);
    let report = run_move(&root, "vm1", "", &cancel).expect("move back");
    let vm_dir = reims_engine_mgr::vm_dir(&root, "vm1");
    assert_eq!(report.to, vm_dir);
    assert_eq!(report.new_base, None);
    assert!(
        report.old_storage_removed,
        "empty custom storage folder removed"
    );
    assert!(!storage.join("vm1").exists());
    assert!(storage.is_dir(), "the chosen base folder itself remains");
    assert_eq!(
        std::fs::read(vm_dir.join("disk.qcow2")).expect("disk"),
        b"disk-bytes"
    );
    assert_eq!(
        std::fs::read(vm_dir.join("installer.img")).expect("installer"),
        b"installer-bytes"
    );
    let saved: VmConfig = load_toml(&vm_dir.join("vm.toml")).expect("config");
    assert_eq!(saved.storage_dir, None);
    let ctl_text =
        std::fs::read_to_string(crate::actions::ctl::ctl_vm_dir(&root, "vm1").join("vm.toml"))
            .expect("ctl");
    let ctl: toml::Value = toml::from_str(&ctl_text).expect("parses");
    assert_eq!(
        ctl.get("disk").and_then(toml::Value::as_str),
        Some(slash(&vm_dir.join("disk.qcow2")).as_str())
    );
    assert_eq!(
        ctl.get("installer").and_then(toml::Value::as_str),
        Some(slash(&vm_dir.join("installer.img")).as_str())
    );
    assert!(
        !ctl_text
            .replace('\\', "/")
            .contains(&slash(&storage.join("vm1"))),
        "external paths gone: {ctl_text}"
    );
}

#[test]
fn move_storage_removes_a_stale_ctl_installer_line_when_detached() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().join("portable");
    std::fs::create_dir_all(&root).expect("root");
    let storage = directory.path().join("fast-vms");
    let mut config = write_vm(&root, "vm1", None, true);
    // The launcher contract says detached while the old registration still
    // carries the installer line: the move must clear it.
    config.installer_attached = false;
    crate::fsutil::write_toml(
        &reims_engine_mgr::vm_dir(&root, "vm1").join("vm.toml"),
        &config,
    )
    .expect("detached config");
    let cancel = AtomicBool::new(false);
    run_move(&root, "vm1", &storage.display().to_string(), &cancel).expect("move");
    let ctl_text =
        std::fs::read_to_string(crate::actions::ctl::ctl_vm_dir(&root, "vm1").join("vm.toml"))
            .expect("ctl");
    let ctl: toml::Value = toml::from_str(&ctl_text).expect("parses");
    assert!(ctl.get("installer").is_none(), "{ctl_text}");
    assert_eq!(
        ctl.get("disk").and_then(toml::Value::as_str),
        Some(slash(&storage.join("vm1/disk.qcow2")).as_str())
    );
}

#[test]
fn move_storage_leaves_a_legacy_extra_args_registration_for_reregistration() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().join("portable");
    std::fs::create_dir_all(&root).expect("root");
    let storage = directory.path().join("fast-vms");
    write_vm(&root, "vm1", None, true);
    let vm_dir = reims_engine_mgr::vm_dir(&root, "vm1");
    let legacy = format!(
        "name = \"vm1\"\ndisk = '{}'\nopencore = '{}'\n\
         extra_args = [\"-L\", \"share/qemu\", \"-drive\", \"file={}\"]\n",
        slash(&vm_dir.join("disk.qcow2")),
        slash(&vm_dir.join("OpenCore.qcow2")),
        slash(&vm_dir.join("installer.img")),
    );
    let ctl_path = crate::actions::ctl::ctl_vm_dir(&root, "vm1").join("vm.toml");
    std::fs::write(&ctl_path, &legacy).expect("legacy ctl");
    let cancel = AtomicBool::new(false);
    run_move(&root, "vm1", &storage.display().to_string(), &cancel).expect("move");
    let ctl_text = std::fs::read_to_string(&ctl_path).expect("ctl");
    assert_eq!(
        ctl_text, legacy,
        "legacy extra_args registration is left for the stale check to recreate"
    );
    let saved: VmConfig = load_toml(&vm_dir.join("vm.toml")).expect("config");
    assert_eq!(saved.storage_dir, Some(storage.display().to_string()));
}

#[test]
fn storage_move_refuses_running_suspended_raw_and_backing_parent_vms() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().join("portable");
    let storage = directory.path().join("fast-vms");
    let draft = storage.display().to_string();

    // Running.
    write_vm(&root, "running", None, true);
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(&root, "running");
    std::fs::write(ctl_dir.join("qemu.pid"), b"4242").expect("pidfile");
    let info = |_disk: &Path| None;
    let probes = VmStorageMoveProbes {
        qemu_alive: &|pid| pid == 4242,
        free_bytes: &|_| Some(1_000_000_000_000),
        fs_name: &|_| Some(String::from("NTFS")),
        is_linux: false,
        disk_info: &info,
    };
    let cancel = AtomicBool::new(false);
    let progress = |_done: u64, _total: u64| {};
    let error =
        move_vm_storage_sync_with_probes(&root, "running", &draft, &progress, &cancel, &probes)
            .expect_err("running refuses");
    assert!(error.to_string().contains("running"), "{error}");
    assert!(
        reims_engine_mgr::vm_dir(&root, "running")
            .join("disk.qcow2")
            .is_file()
    );

    // Suspended.
    write_vm(&root, "suspended", None, true);
    let ctl = crate::actions::ctl::ctl_vm_dir(&root, "suspended");
    std::fs::write(ctl.join("suspend.vmstate"), b"state").expect("vmstate");
    std::fs::write(ctl.join("suspend.json"), b"meta").expect("meta");
    let error = run_move(&root, "suspended", &draft, &cancel).expect_err("suspended refuses");
    assert!(error.to_string().contains("suspended"), "{error}");
    assert!(
        reims_engine_mgr::vm_dir(&root, "suspended")
            .join("disk.qcow2")
            .is_file()
    );

    // Raw passthrough.
    write_vm(&root, "rawvm", None, false);
    let vm_dir = reims_engine_mgr::vm_dir(&root, "rawvm");
    let mut raw: VmConfig = load_toml(&vm_dir.join("vm.toml")).expect("raw config");
    raw.disk_kind = DiskKind::Raw;
    raw.raw_disk_path = Some(String::from(if cfg!(windows) {
        r"\\.\PhysicalDrive0"
    } else {
        "/dev/sdb"
    }));
    raw.validate().expect("raw validates");
    crate::fsutil::write_toml(&vm_dir.join("vm.toml"), &raw).expect("raw config saved");
    let error = run_move(&root, "rawvm", &draft, &cancel).expect_err("raw refuses");
    assert!(error.to_string().contains("raw-passthrough"), "{error}");
    assert!(vm_dir.join("disk.qcow2").is_file());

    // Backing parent: another VM's overlay backs onto this VM's disk.
    write_vm(&root, "parent", None, true);
    write_vm(&root, "child", None, true);
    let parent_disk = reims_engine_mgr::vm_dir(&root, "parent").join("disk.qcow2");
    let child_disk = reims_engine_mgr::vm_dir(&root, "child").join("disk.qcow2");
    let backing_parent = parent_disk.clone();
    let info = |disk: &Path| {
        (disk == child_disk).then(|| Qcow2Info {
            format: String::from("qcow2"),
            actual_bytes: 1,
            virtual_bytes: 1024,
            backing_file: Some(backing_parent.to_string_lossy().into_owned()),
            snapshots: Vec::new(),
            options: Qcow2CreateOptions::default(),
        })
    };
    let probes = VmStorageMoveProbes {
        qemu_alive: &|_| false,
        free_bytes: &|_| Some(1_000_000_000_000),
        fs_name: &|_| Some(String::from("NTFS")),
        is_linux: false,
        disk_info: &info,
    };
    let error =
        move_vm_storage_sync_with_probes(&root, "parent", &draft, &progress, &cancel, &probes)
            .expect_err("backing parent refuses");
    assert!(error.to_string().contains("child"), "{error}");
    assert!(parent_disk.is_file());
}

#[test]
fn storage_move_checks_destination_conflicts_space_cancel_and_overlap() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().join("portable");
    let storage = directory.path().join("fast-vms");
    let draft = storage.display().to_string();
    write_vm(&root, "vm1", None, true);
    let vm_dir = reims_engine_mgr::vm_dir(&root, "vm1");
    let config: VmConfig = load_toml(&vm_dir.join("vm.toml")).expect("config");

    let cancel = AtomicBool::new(false);
    let info = |_disk: &Path| None;
    let no_space = VmStorageMoveProbes {
        qemu_alive: &|_| false,
        free_bytes: &|_| Some(1),
        fs_name: &|_| Some(String::from("NTFS")),
        is_linux: false,
        disk_info: &info,
    };
    let progress = |_done: u64, _total: u64| {};
    let error =
        move_vm_storage_sync_with_probes(&root, "vm1", &draft, &progress, &cancel, &no_space)
            .expect_err("no space refuses");
    assert!(
        matches!(error, VmStorageMoveError::NoSpace { .. }),
        "{error}"
    );
    assert!(vm_dir.join("disk.qcow2").is_file());
    assert!(!storage.join("vm1").exists());

    // Destination conflict: a file already sits at the target disk path.
    std::fs::create_dir_all(storage.join("vm1")).expect("target dir");
    std::fs::write(storage.join("vm1/disk.qcow2"), b"foreign").expect("foreign disk");
    let error = run_move(&root, "vm1", &draft, &cancel).expect_err("conflict refuses");
    assert!(error.to_string().contains("already contains"), "{error}");
    assert_eq!(
        std::fs::read(storage.join("vm1/disk.qcow2")).expect("foreign intact"),
        b"foreign"
    );
    assert!(vm_dir.join("disk.qcow2").is_file());
    std::fs::remove_dir_all(storage.join("vm1")).expect("cleanup conflict");

    // Same folder and relative path refusals from the pure resolver.
    assert!(
        resolve_destination(&root, &config, "").is_err(),
        "same default folder"
    );
    let mut custom = config.clone();
    custom.storage_dir = Some(draft.clone());
    assert!(
        resolve_destination(&root, &custom, &draft).is_err(),
        "same custom folder"
    );
    assert!(resolve_destination(&root, &config, "relative/path").is_err());

    // Cancellation before the copy starts leaves everything untouched.
    let cancel = AtomicBool::new(true);
    let error = run_move(&root, "vm1", &draft, &cancel).expect_err("cancel");
    assert_eq!(error, VmStorageMoveError::Cancelled);
    assert!(vm_dir.join("disk.qcow2").is_file());
    assert!(!storage.join("vm1").exists());
}

#[test]
fn cancel_mid_copy_removes_the_partial_destination() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().join("portable");
    let storage = directory.path().join("fast-vms");
    let draft = storage.display().to_string();
    write_vm(&root, "big", None, true);
    let vm_dir = reims_engine_mgr::vm_dir(&root, "big");
    let big = vec![0xA5_u8; 9 * 1024 * 1024];
    std::fs::write(vm_dir.join("disk.qcow2"), &big).expect("big disk");
    let cancel = AtomicBool::new(false);
    let info = |_disk: &Path| None;
    let probes = VmStorageMoveProbes {
        qemu_alive: &|_| false,
        free_bytes: &|_| Some(1_000_000_000_000),
        fs_name: &|_| Some(String::from("NTFS")),
        is_linux: false,
        disk_info: &info,
    };
    let progress = |done: u64, _total: u64| {
        if done > 0 {
            cancel.store(true, Ordering::SeqCst);
        }
    };
    let error = move_vm_storage_sync_with_probes(&root, "big", &draft, &progress, &cancel, &probes)
        .expect_err("mid-copy cancel");
    assert_eq!(error, VmStorageMoveError::Cancelled);
    assert_eq!(
        std::fs::read(vm_dir.join("disk.qcow2")).expect("disk intact"),
        big
    );
    assert!(vm_dir.join("installer.img").is_file());
    assert!(
        !storage.join("big").exists(),
        "partial destination folder and part file cleaned up"
    );
}

fn studio_with_active_vm(root: &Path, base: Option<&Path>) -> (Studio, String, VmConfig) {
    let mut studio = crate::test_support::boot_with_root(root);
    let name = studio.vm.name.clone();
    let config = write_vm(root, &name, base, true);
    let entries = crate::vm_inventory::scan_with(root, &name, &[], None, &|_| false);
    studio.vms.list = Load::Ready(entries);
    studio.vm_config = Some(config.clone());
    studio.form.storage_dir_draft = config.storage_dir.clone().unwrap_or_default();
    (studio, name, config)
}

#[test]
fn ask_move_storage_opens_prefilled_modal_and_refuses_running_vm() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().join("portable");
    std::fs::create_dir_all(&root).expect("root");
    let storage = directory.path().join("fast-vms");
    let (mut studio, name, _config) = studio_with_active_vm(&root, Some(&storage));
    let _ = update(&mut studio, Message::VmListAskMoveStorage(name.clone()));
    let modal = studio.vms.storage_move.as_ref().expect("modal opened");
    assert_eq!(modal.vm_name, name);
    assert_eq!(modal.draft, storage.display().to_string());
    assert!(!modal.running);

    let _ = update(&mut studio, Message::VmStorageMoveClose);
    assert!(studio.vms.storage_move.is_none());

    studio.vm.launched = true;
    let _ = update(&mut studio, Message::VmListAskMoveStorage(name));
    assert!(studio.vms.storage_move.is_none(), "running VM refuses");
    assert!(
        studio.status.text.contains("Stop the VM"),
        "{}",
        studio.status.resolve(&studio.locale.translator)
    );
}

#[test]
fn start_and_finish_move_storage_update_the_active_contract() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().join("portable");
    std::fs::create_dir_all(&root).expect("root");
    let storage = directory.path().join("fast-vms");
    let (mut studio, name, _config) = studio_with_active_vm(&root, None);
    let base = storage.display().to_string();
    let _ = update(&mut studio, Message::VmListAskMoveStorage(name.clone()));
    let _ = update(&mut studio, Message::VmStorageMoveDraft(base.clone()));
    let _task = update(&mut studio, Message::VmStorageMoveStart);
    assert!(
        studio
            .vms
            .storage_move
            .as_ref()
            .is_some_and(|state| state.running)
    );
    assert_eq!(studio.vms.busy.get(&name), Some(&VmOpKind::MoveStorage));

    // The exact worker body the spawned task runs; then feed its completion
    // to the message handler as the iced runtime would.
    let cancel = AtomicBool::new(false);
    let report = run_move(&root, &name, &base, &cancel).expect("worker move");
    let _task = update(
        &mut studio,
        Message::VmStorageMoveFinished {
            name: name.clone(),
            cancelled: false,
            result: Ok(report),
        },
    );
    assert!(studio.vms.storage_move.is_none(), "modal closes on success");
    assert!(!studio.vms.busy.contains_key(&name));
    assert_eq!(
        studio
            .vm_config
            .as_ref()
            .and_then(|config| config.storage_dir.as_deref()),
        Some(base.as_str())
    );
    assert_eq!(studio.form.storage_dir_draft, base);
    assert!(
        studio.status.text.contains("Moved"),
        "{}",
        studio.status.resolve(&studio.locale.translator)
    );
}

#[test]
fn failed_move_stays_in_the_modal_with_the_reason() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().join("portable");
    std::fs::create_dir_all(&root).expect("root");
    let (mut studio, name, _config) = studio_with_active_vm(&root, None);
    let _ = update(&mut studio, Message::VmListAskMoveStorage(name.clone()));
    let _ = update(
        &mut studio,
        Message::VmStorageMoveDraft(String::from("relative")),
    );
    let _task = update(&mut studio, Message::VmStorageMoveStart);
    assert!(
        !studio.vms.storage_move.as_ref().expect("modal").running,
        "invalid destination never arms the worker"
    );
    assert!(
        studio
            .vms
            .storage_move
            .as_ref()
            .and_then(|state| state.error.as_ref())
            .is_some_and(|error| error.contains("absolute")),
        "{:?}",
        studio
            .vms
            .storage_move
            .as_ref()
            .and_then(|state| state.error.clone())
    );

    let _ = update(
        &mut studio,
        Message::VmStorageMoveDraft(String::from("C:/elsewhere")),
    );
    let _task = update(&mut studio, Message::VmStorageMoveStart);
    let _task = update(
        &mut studio,
        Message::VmStorageMoveFinished {
            name,
            cancelled: false,
            result: Err(String::from("copy failed")),
        },
    );
    let modal = studio.vms.storage_move.as_ref().expect("modal stays open");
    assert!(!modal.running);
    assert!(
        modal
            .error
            .as_deref()
            .is_some_and(|error| error.contains("copy failed")),
        "{:?}",
        modal.error
    );
}

#[test]
fn storage_move_modal_and_active_card_render() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().join("portable");
    std::fs::create_dir_all(&root).expect("root");
    let (mut studio, name, _config) = studio_with_active_vm(&root, None);
    studio.stage = crate::Stage::Vms;
    studio.vms.settings_expanded.insert(name.clone());
    let _ = crate::ui::view(&studio);
    let _ = update(&mut studio, Message::VmListAskMoveStorage(name));
    let _ = crate::ui::view(&studio);
    if let Some(modal) = studio.vms.storage_move.as_mut() {
        modal.running = true;
        modal.copied.store(5, Ordering::Relaxed);
        modal.total.store(10, Ordering::Relaxed);
    }
    let _ = crate::ui::view(&studio);
}
