use crate::catalog::recorded_engine_id;
use crate::vm::{
    adopted_vm_started_at, disk_create_args, provision_vm, read_extra_args, with_share_path,
};
use reims_core::prelude::VmConfig;

#[test]
fn reprovisioning_preserves_existing_disk_and_firmware_vars() {
    let root = std::env::temp_dir().join(format!("reims-provision-keep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let firmware = root.join("engines").join("win64-test-1").join("firmware");
    std::fs::create_dir_all(&firmware).expect("firmware dir");
    std::fs::write(firmware.join("OpenCore.qcow2"), b"new-opencore").expect("opencore");
    std::fs::write(firmware.join("OVMF_VARS.fd"), b"bundle-vars").expect("vars");
    let vm_dir = root.join("vms").join("testvm");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    std::fs::write(vm_dir.join("disk.qcow2"), b"installed-system").expect("disk");
    std::fs::write(vm_dir.join("OVMF_VARS.fd"), b"vm-vars").expect("vm vars");

    provision_vm(
        &root,
        "win64-test-1",
        &VmConfig::new("testvm"),
        crate::i18n::Locale::ENGLISH,
        true,
    )
    .expect("provision");

    assert_eq!(
        std::fs::read(vm_dir.join("disk.qcow2")).expect("disk"),
        b"installed-system",
        "engine switch must never recreate the system disk"
    );
    assert_eq!(
        std::fs::read(vm_dir.join("OVMF_VARS.fd")).expect("vm vars"),
        b"vm-vars",
        "engine switch must not reset firmware variables"
    );
    assert_eq!(
        std::fs::read(firmware.join("OpenCore.qcow2")).expect("opencore"),
        b"new-opencore",
        "OpenCore still refreshes from the new bundle"
    );

    // create_vm makes the VM directory before provisioning; mirror that.
    std::fs::create_dir_all(root.join("vms").join("freshvm")).expect("fresh vm dir");
    provision_vm(
        &root,
        "win64-test-1",
        &VmConfig::new("freshvm"),
        crate::i18n::Locale::ENGLISH,
        true,
    )
    .expect("provision");
    assert!(
        root.join("vms").join("freshvm").join("disk.qcow2").exists(),
        "a fresh VM still gets a system disk"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn disk_create_args_spell_the_configured_size() {
    assert_eq!(
        disk_create_args(std::path::Path::new("disk.qcow2"), 64),
        vec![
            String::from("create"),
            String::from("-f"),
            String::from("qcow2"),
            String::from("disk.qcow2"),
            String::from("64G"),
        ]
    );
}

#[test]
fn existing_disk_is_not_recreated_at_a_smaller_configured_size() {
    let root = std::env::temp_dir().join(format!("reims-provision-keep64-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let firmware = root.join("engines").join("win64-test-1").join("firmware");
    std::fs::create_dir_all(&firmware).expect("firmware dir");
    std::fs::write(firmware.join("OpenCore.qcow2"), b"new-opencore").expect("opencore");
    std::fs::write(firmware.join("OVMF_VARS.fd"), b"bundle-vars").expect("vars");
    let vm_dir = root.join("vms").join("testvm");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    std::fs::write(vm_dir.join("disk.qcow2"), b"installed-system").expect("disk");

    let mut config = VmConfig::new("testvm");
    config.disk_size_gib = 64;
    provision_vm(
        &root,
        "win64-test-1",
        &config,
        crate::i18n::Locale::ENGLISH,
        true,
    )
    .expect("provision");

    assert_eq!(
        std::fs::read(vm_dir.join("disk.qcow2")).expect("disk"),
        b"installed-system",
        "an existing disk is never recreated, whatever size is configured"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn extra_args_are_read_from_both_array_and_string_records() {
    let dir = std::env::temp_dir().join(format!("reims-extra-args-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("vm.toml");

    std::fs::write(
        &path,
        "extra_args = [\"-L\", \"D:/portable macOS/engines/e1/share/qemu\"]\n",
    )
    .expect("toml");
    assert_eq!(
        read_extra_args(&path),
        "-L \"D:/portable macOS/engines/e1/share/qemu\"",
        "array form keeps the quoted -L path a resume needs"
    );

    std::fs::write(&path, "extra_args = \"-L /somewhere\"\n").expect("toml");
    assert_eq!(read_extra_args(&path), "-L /somewhere");

    assert_eq!(read_extra_args(&dir.join("missing.toml")), String::new());

    let bios = std::path::Path::new("D:/portable macOS/engines/e1/share/qemu");
    assert_eq!(
        with_share_path("", bios),
        "-L \"D:/portable macOS/engines/e1/share/qemu\""
    );
    assert_eq!(
        with_share_path("-incoming defer", bios),
        "-L \"D:/portable macOS/engines/e1/share/qemu\" -incoming defer"
    );
    assert_eq!(
        with_share_path(
            "-L \"D:/portable macOS/engines/e1/share/qemu\" -incoming defer",
            bios
        ),
        "-L \"D:/portable macOS/engines/e1/share/qemu\" -incoming defer",
        "an existing share path is left untouched"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn adoption_requires_a_live_qemu_pid() {
    let root = std::env::temp_dir().join(format!("reims-adopt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let ctl_dir = crate::actions::ctl::ctl_vm_dir(&root, "vm1");
    std::fs::create_dir_all(&ctl_dir).expect("dir");
    assert_eq!(
        adopted_vm_started_at(&root, "vm1", None).started_at,
        None,
        "no pidfile"
    );

    std::fs::write(ctl_dir.join("qemu.pid"), "4294967295").expect("pidfile");
    assert_eq!(
        adopted_vm_started_at(&root, "vm1", None).started_at,
        None,
        "dead pid"
    );

    std::fs::write(ctl_dir.join("qemu.pid"), "not-a-pid").expect("pidfile");
    assert_eq!(
        adopted_vm_started_at(&root, "vm1", None).started_at,
        None,
        "garbage pidfile"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn recorded_engine_id_reads_the_vm_record_when_the_bundle_exists() {
    let root = std::env::temp_dir().join(format!("reims-recorded-engine-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(recorded_engine_id(&root, "vm1"), None, "no vm dir yet");

    let vm_dir = root.join("vms").join("vm1");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    std::fs::write(vm_dir.join("engine.id"), "win64-development-test\n").expect("engine.id");
    assert_eq!(
        recorded_engine_id(&root, "vm1"),
        None,
        "a recorded id without its bundle on disk does not count"
    );

    let bundle = root.join("engines").join("win64-development-test");
    std::fs::create_dir_all(&bundle).expect("bundle dir");
    std::fs::write(bundle.join("manifest.json"), "{}").expect("manifest");
    assert_eq!(
        recorded_engine_id(&root, "vm1").as_deref(),
        Some("win64-development-test")
    );
    let _ = std::fs::remove_dir_all(&root);
}
