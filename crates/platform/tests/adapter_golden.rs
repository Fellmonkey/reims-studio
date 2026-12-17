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
    Channel, DiskBus, EngineManifest, GraphicsMode, GuestForward, HiDpi, HostArch, HostOs,
    NetworkConfig, NetworkMode, UsbDevice, VmConfig,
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
        arch: HostArch::X86_64,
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
        bridge_socket: None,
        tap_ifname: None,
        mgmt_out_socket: None,
        mgmt_in_socket: None,
        provision_image: None,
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
    network: NetworkMode,
    /// The gpu-select env block (`REIMS_GPU_SELECT` + both
    /// device-select variables + both driver-file variables).
    gpu_select_env: bool,
    /// `disable_video_decode` with the manifest's video prop name.
    disable_video_decode: bool,
    /// `HiDpi::TwoX` (`hidpi=2x` suffix).
    hidpi_two_x: bool,
    /// Display count (1 = the historical single-display shape).
    displays: u32,
    /// Non-empty `usb_devices` (`usb-host` pairs after the tablet).
    usb_devices: bool,
    /// REIMSPROV provisioning image attached.
    provision: bool,
    /// Linux bridge with `tap_ifname = None`: the `stream` chardev
    /// fallback instead of the kernel-TAP netdev.
    tap_stream_fallback: bool,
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
        network: NetworkMode::Nat,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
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
        network: NetworkMode::Nat,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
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
        network: NetworkMode::Nat,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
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
        network: NetworkMode::Nat,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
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
        network: NetworkMode::Nat,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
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
        network: NetworkMode::Nat,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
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
        network: NetworkMode::Nat,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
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
        network: NetworkMode::Nat,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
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
        network: NetworkMode::Nat,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
    },
    // Bridge: `stream` main netdev on the packetbridge socket at the
    // usual slot, plus the management pair; no SLIRP main netdev.
    Case {
        name: "windows-reims-nvme-audio-bridge",
        os: HostOs::Windows,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: false,
        forwards: false,
        lock_aspect: false,
        network: NetworkMode::Bridge,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
    },
    // Linux bridge: kernel TAP main netdev (no stream chardev) under
    // the same owned id, plus the management pair.
    Case {
        name: "linux-reims-nvme-audio-bridge",
        os: HostOs::Linux,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: false,
        forwards: false,
        lock_aspect: false,
        network: NetworkMode::Bridge,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
    },
    // Off: no main NIC at all, only the management pair.
    Case {
        name: "linux-reims-nvme-audio-netoff",
        os: HostOs::Linux,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: false,
        forwards: false,
        lock_aspect: false,
        network: NetworkMode::Off,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
    },
    // GPU-select env block: explicit `gpu_select`, autodetected ids
    // (both device-select spellings) and the ICD driver file (both
    // variable names), on a non-SvgaSafe shape.
    Case {
        name: "linux-reims-nvme-audio-gpu-select",
        os: HostOs::Linux,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: false,
        forwards: false,
        lock_aspect: false,
        network: NetworkMode::Nat,
        gpu_select_env: true,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
    },
    // Video decode disabled: the manifest's video property rides
    // at the end of the graphics device string.
    Case {
        name: "linux-reims-nvme-audio-novideodecode",
        os: HostOs::Linux,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: false,
        forwards: false,
        lock_aspect: false,
        network: NetworkMode::Nat,
        gpu_select_env: false,
        disable_video_decode: true,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
    },
    // HiDpi 2x + locked aspect + two displays: reduced shape
    // replicated with doubled inner commas, `displays=` first,
    // `hidpi=2x` last.
    Case {
        name: "linux-reims-nvme-audio-2x-locked-2displays",
        os: HostOs::Linux,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: false,
        forwards: false,
        lock_aspect: true,
        network: NetworkMode::Nat,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: true,
        displays: 2,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
    },
    // USB passthrough devices: one `usb-host` pair per entry,
    // after the keyboard/tablet, in stored order.
    Case {
        name: "linux-reims-nvme-audio-usb",
        os: HostOs::Linux,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: false,
        forwards: false,
        lock_aspect: false,
        network: NetworkMode::Nat,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: true,
        provision: false,
        tap_stream_fallback: false,
    },
    // Windows off: no main NIC at all, only the management pair
    // (the Linux netoff case's Windows mirror).
    Case {
        name: "windows-reims-nvme-audio-netoff",
        os: HostOs::Windows,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: false,
        forwards: false,
        lock_aspect: false,
        network: NetworkMode::Off,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: false,
    },
    // Linux bridge without a TAP name: the `stream` chardev
    // fallback on the packetbridge socket (the Windows bridge
    // shape) instead of the kernel-TAP netdev.
    Case {
        name: "linux-reims-nvme-audio-bridge-stream",
        os: HostOs::Linux,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: false,
        forwards: false,
        lock_aspect: false,
        network: NetworkMode::Bridge,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: false,
        tap_stream_fallback: true,
    },
    // Provisioning image on Linux: the REIMSPROV pair after the
    // USB devices (the Linux mirror of the Windows provision
    // golden asserted by `provision_snapshot_matches_golden`).
    Case {
        name: "linux-reims-nvme-audio-provision",
        os: HostOs::Linux,
        graphics: GraphicsMode::Reims,
        disk_bus: DiskBus::Nvme,
        audio: true,
        installer: false,
        forwards: false,
        lock_aspect: false,
        network: NetworkMode::Nat,
        gpu_select_env: false,
        disable_video_decode: false,
        hidpi_two_x: false,
        displays: 1,
        usb_devices: false,
        provision: true,
        tap_stream_fallback: false,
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
    spec.disable_video_decode = case.disable_video_decode;
    if case.hidpi_two_x {
        spec.vm.hidpi = HiDpi::TwoX;
    }
    spec.vm.displays = case.displays;
    if case.usb_devices {
        spec.vm.usb_devices = vec![
            UsbDevice {
                vid: String::from("1234"),
                pid: String::from("5678"),
            },
            UsbDevice {
                vid: String::from("0bda"),
                pid: String::from("8153"),
            },
        ];
    }
    if case.gpu_select_env {
        spec.gpu_select = String::from("10de:2684");
        spec.gpu_ids = Some((0x10de, 0x2684));
        spec.gpu_driver_file = Some(String::from(
            "../../engines/linux64-master-abc/icd.d/nvidia_icd.json",
        ));
    }
    if case.provision {
        spec.provision_image = Some(String::from(".reims-studio-provision.img"));
    }
    if case.network != NetworkMode::Nat {
        spec.vm.set_network_config(NetworkConfig {
            mode: case.network,
            uplink_guid: Some(String::from("{12345678-9abc-def0-1122-334455667788}")),
            uplink_name: Some(String::from("Ethernet")),
            mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
        });
        spec.bridge_socket = Some(String::from("/tmp/vm/bridge.sock"));
        // The Linux bridge case renders the TAP path: `built` derives
        // the deterministic tap name for the fixture VM
        // (`reims-maco-4c16` is `tap_ifname_for("macos-tahoe")`).
        if case.os == HostOs::Linux
            && case.network == NetworkMode::Bridge
            && !case.tap_stream_fallback
        {
            spec.tap_ifname = Some(String::from("reims-maco-4c16"));
        }
        spec.mgmt_out_socket = Some(String::from("/tmp/vm/mgmt-out.sock"));
        spec.mgmt_in_socket = Some(String::from("/tmp/vm/mgmt-in.sock"));
    }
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

/// REIMSPROV golden: the provision pair renders after the USB devices
/// (mirrors the windows installer case plus exactly one drive/device
/// pair); the other snapshots are unchanged because their specs carry
/// no provision image.
#[test]
fn provision_snapshot_matches_golden() {
    let mut input = spec(
        HostOs::Windows,
        GraphicsMode::Reims,
        DiskBus::Nvme,
        true,
        true,
    );
    input.provision_image = Some(String::from(".reims-studio-provision.img"));
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let command = adapter.build(&input).expect("provision command");
    let raw = std::fs::read_to_string(fixture_dir().join("windows-reims-nvme-audio-provision.txt"))
        .expect("provision golden");
    assert_eq!(render(&command), raw.replace("\r\n", "\n"));
}

/// Bridge + forwards (pinned): SLIRP host-forwards have no
/// meaning under bridge mode, and the stored-config contract
/// refuses the combination at validation instead of silently
/// dropping the forwards at render — the adapter must surface
/// that refusal, never emit a bridge command with `hostfwd`s.
#[test]
fn bridge_mode_refuses_forwards_at_validation() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let mut input = spec(
        HostOs::Linux,
        GraphicsMode::Reims,
        DiskBus::Nvme,
        true,
        false,
    );
    input.vm.forwards = vec![GuestForward::ssh_loopback()];
    input.vm.set_network_config(NetworkConfig {
        mode: NetworkMode::Bridge,
        uplink_guid: Some(String::from("{12345678-9abc-def0-1122-334455667788}")),
        uplink_name: Some(String::from("Ethernet")),
        mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
    });
    input.bridge_socket = Some(String::from("/tmp/vm/bridge.sock"));
    input.mgmt_out_socket = Some(String::from("/tmp/vm/mgmt-out.sock"));
    input.mgmt_in_socket = Some(String::from("/tmp/vm/mgmt-in.sock"));
    let error = adapter
        .build(&input)
        .expect_err("bridge + forwards must refuse");
    assert!(
        error.to_string().contains("forwards"),
        "refusal names the forwards field: {error}"
    );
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
