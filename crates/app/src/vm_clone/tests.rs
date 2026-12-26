use super::{
    VmCloneError, backing_parent_children, backing_reference, clone_backing_heal_target,
    clone_vm_sync_impl, default_clone_name, generate_unique_mac, remap_forwards,
};
use crate::AppResult;
use crate::actions::ctl::ctl_vm_dir;
use crate::error::AppError;
use crate::i18n::Locale;
use crate::qimg::{Qcow2CreateOptions, Qcow2Info};
use reims_core::prelude::{ForwardBind, ForwardProtocol, GuestForward, VmConfig};
use std::cell::Cell;
use std::path::{Path, PathBuf};

const VIRTUAL_BYTES: u64 = 137_438_953_472;

#[test]
fn default_names_walk_clone_then_numbered_suffixes_case_insensitively() {
    assert_eq!(default_clone_name("macos-tahoe", &[]), "macos-tahoe-clone");
    assert_eq!(
        default_clone_name("macos-tahoe", &[String::from("macos-tahoe-clone")]),
        "macos-tahoe-clone-2"
    );
    // Case-insensitive: a differently-cased existing folder still blocks.
    assert_eq!(
        default_clone_name(
            "macos-tahoe",
            &[
                String::from("MACOS-TAHOE-CLONE"),
                String::from("macos-tahoe-clone-2")
            ],
        ),
        "macos-tahoe-clone-3"
    );
    assert_eq!(
        backing_reference(Path::new("C:/portable"), "srcvm", &VmConfig::new("srcvm")),
        Path::new("C:/portable").join("vms/srcvm/disk.qcow2")
    );
}

#[test]
fn clone_backing_heal_rebases_relative_and_stale_spellings_only() {
    // Absolute on the host platform (a `C:/` spelling is merely
    // relative on Unix, which would flip the current-spelling case).
    let root = PathBuf::from(if cfg!(windows) {
        "C:/portable"
    } else {
        "/portable"
    });
    let root = root.as_path();
    let disk = root.join("vms").join("clonevm").join("disk.qcow2");
    let expected = backing_reference(root, "srcvm", &VmConfig::new("srcvm"));
    // Legacy relative spelling heals onto the sibling absolute path:
    // reims-ctl opens overlays via verbatim paths on Windows, where
    // `..` backing segments are invalid syntax.
    assert_eq!(
        clone_backing_heal_target(root, &disk, "../srcvm/disk.qcow2"),
        Some(expected.clone())
    );
    // An absolute spelling under a previous root (folder moved) too.
    let stale = if cfg!(windows) {
        "D:/old-portable/vms/srcvm/disk.qcow2"
    } else {
        "/old-portable/vms/srcvm/disk.qcow2"
    };
    assert_eq!(
        clone_backing_heal_target(root, &disk, stale),
        Some(expected.clone())
    );
    // The current absolute spelling needs no heal.
    assert_eq!(
        clone_backing_heal_target(root, &disk, &expected.to_string_lossy()),
        None
    );
    // No recorded backing (or an underivable source) never heals.
    assert_eq!(clone_backing_heal_target(root, &disk, "disk.qcow2"), None);
}

#[test]
fn unique_mac_retries_past_taken_addresses_and_gives_up_after_64() {
    let bytes = [0x01_u8, 0x02, 0x03, 0x04, 0x05, 0x06];
    let mut index = 0_usize;
    let mac = generate_unique_mac(&[String::from("52:54:00:01:02:03")], &mut || {
        let byte = bytes[index % bytes.len()];
        index += 1;
        byte
    });
    assert_eq!(mac.as_deref(), Some("52:54:00:04:05:06"));

    // Every draw collides with the one taken address: None after 64 tries.
    let draws = Cell::new(0_u32);
    let mac = generate_unique_mac(&[String::from("52:54:00:00:00:00")], &mut || {
        draws.set(draws.get() + 1);
        0
    });
    assert_eq!(mac, None);
    assert_eq!(draws.get(), 64 * 3, "64 attempts of 3 bytes each");
}

#[test]
fn remap_moves_each_forward_past_reserved_and_busy_ports() {
    let forwards = vec![
        GuestForward::ssh_loopback(),
        GuestForward::new(ForwardProtocol::Udp, ForwardBind::All, 5353, 5353),
    ];
    let reserved = vec![(2223_u16, ForwardProtocol::Tcp)];
    let remapped =
        remap_forwards(&forwards, &reserved, &|forward| forward.host_port != 2224).expect("remap");
    // 2222 -> 2223 is reserved, 2224 busy on the host, so 2225 wins;
    // the UDP forward is unreserved (protocol-scoped) and simply +1.
    assert_eq!(remapped[0].host_port, 2225);
    assert_eq!(remapped[0].guest_port, 22);
    assert_eq!(remapped[0].bind, ForwardBind::Loopback);
    assert_eq!(remapped[0].protocol, ForwardProtocol::Tcp);
    assert_eq!(remapped[1].host_port, 5354);
    assert_eq!(remapped[1].protocol, ForwardProtocol::Udp);
    assert_eq!(remapped[1].guest_port, 5353);
}

#[test]
fn remap_skips_ports_assigned_to_earlier_forwards_and_refuses_overflow() {
    let forwards = vec![
        GuestForward::new(ForwardProtocol::Tcp, ForwardBind::Loopback, 8000, 80),
        GuestForward::new(ForwardProtocol::Tcp, ForwardBind::Loopback, 8001, 81),
    ];
    let remapped = remap_forwards(&forwards, &[], &|_| true).expect("remap");
    assert_eq!(remapped[0].host_port, 8001);
    assert_eq!(
        remapped[1].host_port, 8002,
        "8002 was not yet assigned when the second forward started at 8002"
    );

    let overflow = vec![GuestForward::new(
        ForwardProtocol::Tcp,
        ForwardBind::Loopback,
        u16::MAX,
        22,
    )];
    assert!(remap_forwards(&overflow, &[], &|_| true).is_err());
    // Every port to the ceiling reserved also refuses, never wraps.
    let top = vec![GuestForward::new(
        ForwardProtocol::Tcp,
        ForwardBind::Loopback,
        u16::MAX - 1,
        22,
    )];
    assert!(remap_forwards(&top, &[(u16::MAX, ForwardProtocol::Tcp)], &|_| true).is_err());
}

#[test]
fn backing_children_resolve_relative_and_absolute_spellings() {
    // An absolute root (the temp dir) so the "absolute spelling" below
    // really is absolute on every host, Windows included.
    let root = std::env::temp_dir().join("reims-clone-test-root");
    let parent = root.join("vms/base/disk.qcow2");
    let entries: Vec<(String, PathBuf, Option<String>)> = vec![
        (String::from("base"), parent.clone(), None),
        (
            String::from("kid-rel"),
            root.join("vms/kid-rel/disk.qcow2"),
            Some(String::from("../base/disk.qcow2")),
        ),
        (
            String::from("kid-abs"),
            root.join("vms/kid-abs/disk.qcow2"),
            Some(parent.to_string_lossy().into_owned()),
        ),
        (
            String::from("kid-dotdot"),
            root.join("vms/kid-dotdot/disk.qcow2"),
            Some(String::from("../../vms/base/disk.qcow2")),
        ),
        (
            String::from("other"),
            root.join("vms/other/disk.qcow2"),
            Some(String::from("../elsewhere/disk.qcow2")),
        ),
        (
            String::from("plain"),
            root.join("vms/plain/disk.qcow2"),
            None,
        ),
    ];
    assert_eq!(
        backing_parent_children(&entries, &parent),
        ["kid-abs", "kid-dotdot", "kid-rel"]
    );
    #[cfg(windows)]
    {
        // Windows paths compare case-insensitively.
        let upper = entries.clone();
        let mut upper = upper;
        upper[2].2 = Some(parent.to_string_lossy().to_uppercase());
        assert!(
            backing_parent_children(&upper, &parent).contains(&String::from("kid-abs")),
            "uppercase absolute backing must still resolve on Windows"
        );
    }
}

fn base_info() -> Qcow2Info {
    Qcow2Info {
        format: String::from("qcow2"),
        actual_bytes: 1024,
        virtual_bytes: VIRTUAL_BYTES,
        backing_file: None,
        snapshots: Vec::new(),
        options: Qcow2CreateOptions::import_defaults(),
    }
}

/// One source VM + fake engine bundle on a temp root. Returns the
/// source config written. Engine has no `reims-util`, so provisioning
/// takes the bundle-firmware copy branch (no subprocess).
fn fixture(root: &Path) -> VmConfig {
    let mut config = VmConfig::new("srcvm");
    config.installer_attached = false;
    config.mac = String::from("52:54:00:11:22:33");
    config.ram_mib = 8192;
    config.vcpus = 4;
    config.forwards = vec![
        GuestForward::ssh_loopback(),
        GuestForward::new(ForwardProtocol::Udp, ForwardBind::All, 5353, 5353),
    ];
    config.usb_devices = vec![reims_core::contracts::UsbDevice {
        vid: String::from("1234"),
        pid: String::from("5678"),
    }];
    config.shared_folders = vec![reims_core::prelude::SharedFolder {
        id: String::from("docs"),
        path: String::from("shared/docs"),
        writable: true,
    }];
    let vm_dir = root.join("vms/srcvm");
    std::fs::create_dir_all(&vm_dir).expect("src dir");
    std::fs::write(
        vm_dir.join("vm.toml"),
        toml::to_string(&config).expect("serialize"),
    )
    .expect("vm.toml");
    std::fs::write(vm_dir.join("disk.qcow2"), b"base-disk-bytes").expect("disk");
    std::fs::write(vm_dir.join("bridge.token"), b"source-token").expect("token");
    std::fs::write(vm_dir.join("OpenCore.qcow2"), b"source-opencore").expect("oc");
    std::fs::write(vm_dir.join("smbios.toml"), b"source-smbios").expect("smbios");
    std::fs::write(vm_dir.join("engine.id"), "test-engine").expect("engine.id");

    let engine = root.join("engines/test-engine");
    std::fs::create_dir_all(engine.join("firmware")).expect("firmware dir");
    let mut manifest = reims_testkit::manifest();
    manifest.engine_id = String::from("test-engine");
    std::fs::write(
        engine.join("manifest.json"),
        serde_json::to_string(&manifest).expect("manifest json"),
    )
    .expect("manifest");
    std::fs::write(engine.join("firmware/OpenCore.qcow2"), b"bundle-opencore").expect("oc");
    std::fs::write(engine.join("firmware/OVMF_VARS.fd"), b"bundle-vars").expect("vars");
    config
}

/// The injectable probes: canned info and an overlay stamper.
fn fake_io<'a>(
    base: &'a Qcow2Info,
    create: impl Fn(&Path, &Path, &Path, Locale) -> AppResult<Qcow2Info> + 'a,
    port_free: impl Fn(&GuestForward) -> bool + 'a,
) -> super::CloneIo<'a> {
    super::CloneIo {
        info: Box::new(move |_img, _disk| Ok(base.clone())),
        create_overlay: Box::new(create),
        port_free: Box::new(port_free),
    }
}

fn stamping_create(
    backing_seen: &Cell<Option<String>>,
) -> impl Fn(&Path, &Path, &Path, Locale) -> AppResult<Qcow2Info> {
    move |_img, backing, dst, _locale| {
        backing_seen.set(Some(backing.to_string_lossy().into_owned()));
        std::fs::write(dst, b"overlay-bytes").map_err(AppError::io)?;
        Ok(Qcow2Info {
            backing_file: Some(backing.to_string_lossy().into_owned()),
            ..base_info()
        })
    }
}

#[test]
fn clone_happy_path_writes_a_fresh_identity_and_keeps_the_source() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let source_config = fixture(root);
    let source_toml = std::fs::read(root.join("vms/srcvm/vm.toml")).expect("src toml");

    let base = base_info();
    let backing_seen = Cell::new(None);
    let create = stamping_create(&backing_seen);
    let io = fake_io(&base, create, |_| true);
    let outcome = clone_vm_sync_impl(
        root,
        "srcvm",
        None,
        "",
        Locale::ENGLISH,
        &|_| false,
        false,
        &io,
    )
    .expect("clone");

    assert_eq!(outcome.name, "srcvm-clone");
    assert_eq!(outcome.source, "srcvm");
    let expected_backing = root
        .join("vms")
        .join("srcvm")
        .join("disk.qcow2")
        .to_string_lossy()
        .into_owned();
    assert_eq!(outcome.backing_file, expected_backing);
    assert_eq!(outcome.virtual_bytes, VIRTUAL_BYTES);
    assert!(outcome.mac.starts_with("52:54:00:"), "{}", outcome.mac);
    assert_ne!(outcome.mac, source_config.mac);
    assert_eq!(
        backing_seen.take().as_deref(),
        Some(expected_backing.as_str())
    );

    let clone_dir = root.join("vms/srcvm-clone");
    let cloned: VmConfig =
        toml::from_str(&std::fs::read_to_string(clone_dir.join("vm.toml")).expect("clone toml"))
            .expect("parse clone");
    assert_eq!(cloned.name, "srcvm-clone");
    assert_eq!(cloned.mac, outcome.mac);
    assert_eq!(cloned.ram_mib, source_config.ram_mib);
    assert_eq!(cloned.vcpus, source_config.vcpus);
    assert_eq!(cloned.graphics, source_config.graphics);
    assert_eq!(cloned.disk_bus, source_config.disk_bus);
    assert_eq!(cloned.scan_policy, source_config.scan_policy);
    assert!(cloned.usb_devices.is_empty(), "usb devices cleared");
    assert!(cloned.shared_folders.is_empty(), "shared folders cleared");
    assert!(!cloned.installer_attached, "installer detached");
    assert_eq!(cloned.forwards.len(), 2);
    assert_eq!(cloned.forwards[0].host_port, 2223);
    assert_eq!(cloned.forwards[0].guest_port, 22);
    assert_eq!(cloned.forwards[1].host_port, 5354);
    assert_eq!(cloned.forwards[1].protocol, ForwardProtocol::Udp);

    assert_eq!(
        std::fs::read(clone_dir.join("disk.qcow2")).expect("overlay"),
        b"overlay-bytes"
    );
    assert_ne!(
        std::fs::read_to_string(clone_dir.join("bridge.token")).expect("token"),
        "source-token",
        "the clone gets a fresh bearer token, never the source's"
    );
    assert_eq!(
        std::fs::read_to_string(clone_dir.join("bridge.port")).expect("port"),
        crate::bridge_port_for(root, &cloned.name).to_string(),
        "the clone gets its own persisted bridge port"
    );
    #[cfg(unix)]
    crate::test_support::assert_owner_only(&clone_dir.join("bridge.token"));
    assert_eq!(
        std::fs::read_to_string(clone_dir.join("engine.id")).expect("engine.id"),
        "test-engine"
    );
    assert_eq!(
        std::fs::read(clone_dir.join("OpenCore.qcow2")).expect("opencore"),
        b"bundle-opencore",
        "OpenCore is freshly provisioned from the bundle, not copied"
    );
    assert!(
        !clone_dir.join("smbios.toml").exists(),
        "the source smbios is never copied"
    );

    // The source folder is byte-identical.
    assert_eq!(
        std::fs::read(root.join("vms/srcvm/vm.toml")).expect("src toml"),
        source_toml
    );
    assert_eq!(
        std::fs::read(root.join("vms/srcvm/disk.qcow2")).expect("src disk"),
        b"base-disk-bytes"
    );
}

#[test]
fn clone_follows_custom_storage_of_the_source() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    let mut config = fixture(root);
    let base = directory.path().join("fast-vms");
    config.storage_dir = Some(base.to_string_lossy().into_owned());
    std::fs::write(
        root.join("vms/srcvm/vm.toml"),
        toml::to_string(&config).expect("serialize"),
    )
    .expect("vm.toml");
    let custom_source = base.join("srcvm");
    std::fs::create_dir_all(&custom_source).expect("custom dir");
    std::fs::rename(
        root.join("vms/srcvm/disk.qcow2"),
        custom_source.join("disk.qcow2"),
    )
    .expect("move source disk");

    let info = base_info();
    let backing_seen = Cell::new(None);
    let io = fake_io(&info, stamping_create(&backing_seen), |_| true);
    let outcome = clone_vm_sync_impl(
        root,
        "srcvm",
        None,
        "",
        Locale::ENGLISH,
        &|_| false,
        false,
        &io,
    )
    .expect("clone");

    let clone_dir = root.join("vms/srcvm-clone");
    let cloned: VmConfig =
        toml::from_str(&std::fs::read_to_string(clone_dir.join("vm.toml")).expect("clone toml"))
            .expect("parse clone");
    assert_eq!(cloned.storage_dir, config.storage_dir);
    let expected_backing = custom_source
        .join("disk.qcow2")
        .to_string_lossy()
        .into_owned();
    assert_eq!(outcome.backing_file, expected_backing);
    assert_eq!(
        backing_seen.take().as_deref(),
        Some(expected_backing.as_str())
    );
    let clone_heavy = base.join("srcvm-clone");
    assert_eq!(
        std::fs::read(clone_heavy.join("disk.qcow2")).expect("overlay"),
        b"overlay-bytes"
    );
    assert!(!clone_dir.join("disk.qcow2").exists());
    assert!(clone_dir.join("OpenCore.qcow2").is_file());
    assert_eq!(
        std::fs::read(custom_source.join("disk.qcow2")).expect("source disk"),
        b"base-disk-bytes"
    );
}

#[test]
fn clone_with_an_explicit_name_uses_it() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    fixture(root);
    let base = base_info();
    let backing_seen = Cell::new(None);
    let create = stamping_create(&backing_seen);
    let io = fake_io(&base, create, |_| true);
    let outcome = clone_vm_sync_impl(
        root,
        "srcvm",
        Some("my-copy"),
        "",
        Locale::ENGLISH,
        &|_| false,
        false,
        &io,
    )
    .expect("clone");
    assert_eq!(outcome.name, "my-copy");
    assert!(root.join("vms/my-copy/vm.toml").is_file());
}

/// Runs one refusal scenario: fresh fixture, optional mutation, clone
/// must refuse with `needle` in the message and create nothing.
fn assert_refused(
    mutate: &dyn Fn(&Path),
    alive: &dyn Fn(u32) -> bool,
    base: &Qcow2Info,
    name: Option<&str>,
    needle: &str,
) {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    fixture(root);
    mutate(root);
    let backing_seen = Cell::new(None);
    let create = stamping_create(&backing_seen);
    let io = fake_io(base, create, |_| true);
    let error = clone_vm_sync_impl(root, "srcvm", name, "", Locale::ENGLISH, alive, false, &io)
        .expect_err("clone must refuse");
    assert!(
        matches!(&error, VmCloneError::Refused(message) if message.contains(needle)),
        "expected refusal containing {needle:?}, got {error:?}"
    );
    assert!(
        !root.join("vms/srcvm-clone").exists() && !root.join("vms/my-copy").exists(),
        "a refusal creates no clone folder"
    );
}

#[test]
fn clone_refuses_a_running_vm() {
    let base = base_info();
    assert_refused(
        &|root| {
            let ctl_dir = ctl_vm_dir(root, "srcvm");
            std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
            std::fs::write(ctl_dir.join("qemu.pid"), "4242").expect("pidfile");
        },
        &|_| true,
        &base,
        None,
        "running",
    );
}

#[test]
fn clone_refuses_a_suspended_vm() {
    let base = base_info();
    assert_refused(
        &|root| {
            let ctl_dir = ctl_vm_dir(root, "srcvm");
            std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
            std::fs::write(ctl_dir.join(crate::suspend::STATE_FILE), b"state").expect("state");
            std::fs::write(ctl_dir.join(crate::suspend::META_FILE), b"{}").expect("meta");
        },
        &|_| false,
        &base,
        None,
        "suspended",
    );
}

#[test]
fn clone_refuses_an_attached_installer_missing_disk_and_broken_toml() {
    let base = base_info();
    assert_refused(
        &|root| {
            let vm_dir = root.join("vms/srcvm");
            let mut config: VmConfig =
                toml::from_str(&std::fs::read_to_string(vm_dir.join("vm.toml")).expect("toml"))
                    .expect("parse");
            config.installer_attached = true;
            std::fs::write(
                vm_dir.join("vm.toml"),
                toml::to_string(&config).expect("serialize"),
            )
            .expect("rewrite");
        },
        &|_| false,
        &base,
        None,
        "installer",
    );
    assert_refused(
        &|root| {
            std::fs::remove_file(root.join("vms/srcvm/disk.qcow2")).expect("remove disk");
        },
        &|_| false,
        &base,
        None,
        "no system disk",
    );
    assert_refused(
        &|root| {
            std::fs::write(root.join("vms/srcvm/vm.toml"), "name = [").expect("toml");
        },
        &|_| false,
        &base,
        None,
        "no usable configuration",
    );
}

#[test]
fn clone_refuses_a_non_qcow2_disk() {
    let mut raw = base_info();
    raw.format = String::from("raw");
    assert_refused(&|_| {}, &|_| false, &raw, None, "qcow2");
}

#[test]
fn clone_refuses_when_qimg_info_fails_before_any_folder_is_created() {
    // A `qemu-img info` failure happens before the clone folder exists,
    // so it is a refusal (nothing created), not a failed creation.
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    fixture(root);
    let base = base_info();
    let io = super::CloneIo {
        info: Box::new(|_img, _disk| Err(AppError::Task(String::from("info boom")))),
        create_overlay: Box::new(move |_img, _backing, _dst, _locale| Ok(base.clone())),
        port_free: Box::new(|_| true),
    };
    let error = clone_vm_sync_impl(
        root,
        "srcvm",
        None,
        "",
        Locale::ENGLISH,
        &|_| false,
        false,
        &io,
    )
    .expect_err("clone must refuse");
    assert!(
        matches!(&error, VmCloneError::Refused(message) if message.contains("info boom")),
        "info failure before creation must refuse: {error:?}"
    );
    assert!(
        !root.join("vms/srcvm-clone").exists(),
        "a refusal creates no clone folder"
    );
}

#[test]
fn clone_refuses_taken_unsafe_and_source_names() {
    let base = base_info();
    assert_refused(&|_| {}, &|_| false, &base, Some("srcvm"), "must differ");
    assert_refused(
        &|_| {},
        &|_| false,
        &base,
        Some("../escape"),
        "unsafe clone name",
    );
    assert_refused(
        &|root| {
            std::fs::create_dir_all(root.join("vms/taken-vm")).expect("taken dir");
        },
        &|_| false,
        &base,
        Some("taken-vm"),
        "already exists",
    );
    // A name that exists only in the reims-ctl tree blocks too.
    assert_refused(
        &|root| {
            std::fs::create_dir_all(ctl_vm_dir(root, "ctl-only")).expect("ctl dir");
        },
        &|_| false,
        &base,
        Some("ctl-only"),
        "already exists",
    );
}

#[test]
fn clone_refuses_when_a_forward_has_no_port_left() {
    let base = base_info();
    assert_refused(
        &|root| {
            let vm_dir = root.join("vms/srcvm");
            let mut config: VmConfig =
                toml::from_str(&std::fs::read_to_string(vm_dir.join("vm.toml")).expect("toml"))
                    .expect("parse");
            config.forwards = vec![GuestForward::new(
                ForwardProtocol::Tcp,
                ForwardBind::Loopback,
                u16::MAX,
                22,
            )];
            std::fs::write(
                vm_dir.join("vm.toml"),
                toml::to_string(&config).expect("serialize"),
            )
            .expect("rewrite");
        },
        &|_| false,
        &base,
        None,
        "no free host port",
    );
}

#[test]
fn a_failed_overlay_creation_removes_the_partial_clone() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    fixture(root);
    let base = base_info();
    let failing = |_img: &Path, _backing: &Path, dst: &Path, _locale: Locale| {
        // Simulate qemu-img leaving a partial file behind before failing.
        let _ = std::fs::write(dst, b"partial");
        Err(AppError::Task(String::from("create boom")))
    };
    let io = fake_io(&base, failing, |_| true);
    let error = clone_vm_sync_impl(
        root,
        "srcvm",
        None,
        "",
        Locale::ENGLISH,
        &|_| false,
        false,
        &io,
    )
    .expect_err("clone must fail");
    assert!(
        matches!(&error, VmCloneError::Failed(message) if message.contains("create boom")),
        "{error:?}"
    );
    assert!(
        !root.join("vms/srcvm-clone").exists(),
        "partial clone folder removed"
    );
    assert_eq!(
        std::fs::read(root.join("vms/srcvm/disk.qcow2")).expect("src disk"),
        b"base-disk-bytes",
        "source untouched on failure"
    );
}
