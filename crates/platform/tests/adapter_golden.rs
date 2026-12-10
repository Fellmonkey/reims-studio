//! Golden snapshots of the QEMU command across the adapter matrix.
//!
//! The snapshots are exact: an added, removed, reordered or reworded argument
//! fails the test. Regenerate them with
//! `cargo test -p reims-platform --test adapter_golden -- --ignored bless`.

// Integration tests are not covered by clippy's `allow-expect-in-tests`.
#![allow(clippy::expect_used)]

use std::fmt::Write as _;
use std::path::Path;

use reims_core::contracts::{
    Channel, DiskBus, EngineManifest, GraphicsMode, GuestForward, HiDpi, HostOs, VmConfig,
};
use reims_platform::adapter::{AdapterError, CommandSpec, EngineAdapter, VmSpec};

const ENGINE_ID: &str = "linux64-master-abc";

fn manifest(os: HostOs) -> EngineManifest {
    let mut manifest = reims_testkit::manifest_for(os, Channel::Master, ENGINE_ID);
    manifest.source_revision = String::from("abc");
    manifest.qemu_revision = String::from("def");
    manifest.video_prop_name = Some(String::from("disable-video"));
    manifest.guest_kexts = Vec::new();
    manifest
}

fn spec(
    os: HostOs,
    graphics: GraphicsMode,
    disk_bus: DiskBus,
    audio: bool,
    installer: bool,
) -> VmSpec {
    let mut vm = VmConfig::new("macos-tahoe");
    vm.graphics = graphics;
    vm.disk_bus = disk_bus;
    vm.audio = audio;
    VmSpec {
        os,
        engine_id: String::from(ENGINE_ID),
        manifest: manifest(os),
        vm,
        installer_image: installer.then(|| String::from("BaseSystem.img")),
        qmp_port: 4444,
        bridge_port: 8080,
        shader_cache_dir: String::from("../../cache/shaders/linux64"),
        disable_video_decode: false,
        gpu_select: String::new(),
        gpu_ids: None,
        gpu_driver_file: None,
    }
}

fn render(command: &CommandSpec) -> String {
    let mut text = format!(
        "program: {}\nworking_dir: {}\nargs:\n",
        command.program, command.working_dir
    );
    for argument in &command.args {
        text.push_str("  ");
        text.push_str(argument);
        text.push('\n');
    }
    text.push_str("env:\n");
    for (key, value) in &command.env {
        let _ = writeln!(text, "  {key}={value}");
    }
    text
}

fn fixture_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/qemu")
}

struct Case {
    name: &'static str,
    os: HostOs,
    graphics: GraphicsMode,
    disk_bus: DiskBus,
    audio: bool,
    installer: bool,
    forwards: bool,
    lock_aspect: bool,
}

const CASES: &[Case] = &[
    Case {
        name: "linux-reims-nvme-audio-installer",
        os: HostOs::Linux,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: true,
        forwards: false,
        lock_aspect: false,
    },
    Case {
        name: "linux-svga-sata-noaudio",
        os: HostOs::Linux,
        graphics: GraphicsMode::SvgaSafe,
        disk_bus: DiskBus::SataLegacy,
        audio: false,
        installer: false,
        forwards: false,
        lock_aspect: false,
    },
    Case {
        name: "linux-lavapipe-nvme-audio",
        os: HostOs::Linux,
        graphics: GraphicsMode::Lavapipe,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: false,
        forwards: false,
        lock_aspect: false,
    },
    Case {
        name: "windows-reims-nvme-audio-installer",
        os: HostOs::Windows,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: true,
        forwards: false,
        lock_aspect: false,
    },
    Case {
        name: "windows-svga-nvme-noaudio",
        os: HostOs::Windows,
        graphics: GraphicsMode::SvgaSafe,
        disk_bus: DiskBus::Nvme,
        audio: false,
        installer: false,
        forwards: false,
        lock_aspect: false,
    },
    Case {
        name: "windows-lavapipe-sata-audio",
        os: HostOs::Windows,
        graphics: GraphicsMode::Lavapipe,
        disk_bus: DiskBus::SataLegacy,
        audio: true,
        installer: false,
        forwards: false,
        lock_aspect: false,
    },
    Case {
        name: "linux-reims-nvme-audio-forwards",
        os: HostOs::Linux,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: false,
        forwards: true,
        lock_aspect: false,
    },
    Case {
        name: "windows-reims-nvme-audio-forwards",
        os: HostOs::Windows,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: false,
        forwards: true,
        lock_aspect: false,
    },
    // Locked: the device carries the reduced shape (`resolution=16:9`)
    // and no legacy aspect-lock env var, unlike the unlocked installer
    // case above it mirrors.
    Case {
        name: "windows-reims-nvme-audio-installer-locked",
        os: HostOs::Windows,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: true,
        forwards: false,
        lock_aspect: true,
    },
];

fn built(case: &Case) -> CommandSpec {
    let manifest = manifest(case.os);
    let adapter = EngineAdapter::for_manifest(&manifest).expect("adapter");
    let mut spec = spec(
        case.os,
        case.graphics,
        case.disk_bus,
        case.audio,
        case.installer,
    );
    if case.forwards {
        spec.vm.forwards = vec![GuestForward::ssh_loopback(), GuestForward::smb_lan()];
    }
    spec.vm.lock_aspect_ratio = case.lock_aspect;
    adapter.build(&spec).expect("command")
}

#[test]
fn command_snapshot_matrix() {
    for case in CASES {
        let raw = std::fs::read_to_string(fixture_dir().join(format!("{}.txt", case.name)))
            .unwrap_or_else(|error| panic!("missing golden {}: {error}", case.name));
        // Git may check the fixtures out with CRLF on Windows; the renderer
        // always emits LF.
        let expected = raw.replace("\r\n", "\n");
        assert_eq!(render(&built(case)), expected, "snapshot {}", case.name);
    }
}

#[test]
#[ignore = "regenerates the golden snapshots"]
fn bless() {
    // Regenerating rewrites the checked-in golden files. It must never run
    // just because a runner asked for every ignored test, so require an
    // explicit opt-in; CI compares the snapshots instead of rewriting them.
    if std::env::var_os("REIMS_BLESS_GOLDEN").is_none() {
        eprintln!("skipping: set REIMS_BLESS_GOLDEN=1 to regenerate the golden snapshots");
        return;
    }
    std::fs::create_dir_all(fixture_dir()).expect("fixture dir");
    for case in CASES {
        let path = fixture_dir().join(format!("{}.txt", case.name));
        std::fs::write(path, render(&built(case))).expect("write snapshot");
    }
}

#[test]
fn rejects_invalid_specs() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let base = spec(
        HostOs::Linux,
        GraphicsMode::Reims,
        DiskBus::Nvme,
        true,
        true,
    );

    let mut zero_qmp = base.clone();
    zero_qmp.qmp_port = 0;
    assert!(matches!(
        adapter.build(&zero_qmp),
        Err(AdapterError::InvalidSpec(message)) if message.contains("ports")
    ));

    let mut zero_bridge = base.clone();
    zero_bridge.bridge_port = 0;
    assert!(matches!(
        adapter.build(&zero_bridge),
        Err(AdapterError::InvalidSpec(_))
    ));

    let mut empty_cache = base.clone();
    empty_cache.shader_cache_dir = String::new();
    assert!(matches!(
        adapter.build(&empty_cache),
        Err(AdapterError::InvalidSpec(message)) if message.contains("shader cache")
    ));

    let mut empty_installer = base.clone();
    empty_installer.installer_image = Some(String::new());
    assert!(matches!(
        adapter.build(&empty_installer),
        Err(AdapterError::InvalidSpec(message)) if message.contains("installer")
    ));

    let mut abi_mismatch = base.clone();
    abi_mismatch.manifest.abi_version = 2;
    assert!(matches!(
        adapter.build(&abi_mismatch),
        Err(AdapterError::InvalidSpec(message)) if message.contains("ABI")
    ));

    let mut invalid_vm = base;
    invalid_vm.vm.ram_mib = 512;
    assert!(matches!(
        adapter.build(&invalid_vm),
        Err(AdapterError::Contract(_))
    ));
}

#[test]
fn rejects_zero_ports_empty_cache_and_abi_mismatch() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let base = spec(
        HostOs::Linux,
        GraphicsMode::Reims,
        DiskBus::Nvme,
        true,
        true,
    );

    let mut zero_ports = base.clone();
    zero_ports.qmp_port = 0;
    zero_ports.bridge_port = 0;
    assert!(matches!(
        adapter.build(&zero_ports),
        Err(AdapterError::InvalidSpec(message)) if message.contains("ports")
    ));

    let mut empty_cache = base.clone();
    empty_cache.shader_cache_dir = String::new();
    assert!(matches!(
        adapter.build(&empty_cache),
        Err(AdapterError::InvalidSpec(message)) if message.contains("shader cache")
    ));

    let mut abi_mismatch = base;
    abi_mismatch.manifest.abi_version = 2;
    assert!(matches!(
        adapter.build(&abi_mismatch),
        Err(AdapterError::InvalidSpec(message)) if message.contains("ABI")
    ));
}

#[test]
fn requires_installer_image_only_when_set() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let with_installer = spec(
        HostOs::Linux,
        GraphicsMode::Reims,
        DiskBus::Nvme,
        false,
        true,
    );
    let command = adapter.build(&with_installer).expect("command");
    assert!(command.args.iter().any(|argument| {
        argument == "if=none,id=installer,format=raw,snapshot=on,file=BaseSystem.img"
    }));

    let without_installer = spec(
        HostOs::Linux,
        GraphicsMode::Reims,
        DiskBus::Nvme,
        false,
        false,
    );
    let command = adapter.build(&without_installer).expect("command");
    assert!(
        !command
            .args
            .iter()
            .any(|argument| argument.contains("id=installer")),
        "installer drive args leaked without an installer image"
    );
    assert!(
        !command
            .args
            .iter()
            .any(|argument| argument.contains("BaseSystem.img"))
    );
}

#[test]
fn legacy_sata_and_audio_off() {
    let command = built(&CASES[1]);
    assert!(
        command
            .args
            .iter()
            .any(|argument| argument.starts_with("ide-hd,bus=sata.2,drive=disk0")),
        "the disk is not attached to the AHCI controller"
    );
    assert!(
        command
            .args
            .iter()
            .any(|argument| argument == "ich9-ahci,id=sata,addr=0x2")
    );
    assert!(
        !command
            .args
            .iter()
            .any(|argument| argument.starts_with("virtio-sound")),
        "an audio device was added although audio is off"
    );
    assert!(
        !command
            .args
            .iter()
            .any(|argument| argument.contains("audiodev")),
        "an audio backend was added although audio is off"
    );
    assert!(
        command.env.keys().all(|key| {
            let key = key.to_ascii_uppercase();
            !key.contains("AUDIO") && !key.contains("PULSE") && !key.contains("SDL")
        }),
        "an audio environment variable was set although audio is off"
    );
}

#[test]
fn legacy_sata_and_muted_audio_are_rendered() {
    let command = built(&CASES[1]);
    assert!(
        command
            .args
            .iter()
            .any(|argument| argument == "ide-hd,bus=sata.2,drive=disk0,rotation_rate=1")
    );
    assert!(
        !command
            .args
            .iter()
            .any(|argument| argument.starts_with("virtio-sound-pci"))
    );

    let hdpi = {
        let mut input = spec(
            HostOs::Linux,
            GraphicsMode::Reims,
            DiskBus::Nvme,
            true,
            false,
        );
        input.vm.hidpi = HiDpi::TwoX;
        EngineAdapter::for_abi(1)
            .expect("adapter")
            .build(&input)
            .expect("command")
    };
    assert!(
        hdpi.args
            .iter()
            .any(|argument| argument.ends_with(",hidpi=2x"))
    );
}
