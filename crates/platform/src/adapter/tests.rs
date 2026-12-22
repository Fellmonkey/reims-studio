use crate::AdapterError;
use crate::CommandSpec;
use crate::EngineAdapter;
use crate::VmSpec;

use reims_core::contracts::{
    Channel, EngineManifest, GraphicsMode, HiDpi, HostArch, HostOs, UsbDevice, VmConfig,
};

fn manifest(os: HostOs) -> EngineManifest {
    let mut manifest = reims_testkit::manifest_for(os, Channel::Master, "linux64-master-abc");
    manifest.source_revision = String::from("abc");
    manifest.qemu_revision = String::from("def");
    manifest.rom_filename = String::from("Custom.rom");
    manifest.video_prop_name = Some(String::from("custom-video-disable"));
    manifest.guest_kexts = Vec::new();
    manifest
}

fn spec(os: HostOs, graphics: GraphicsMode) -> VmSpec {
    let mut vm = VmConfig::new("macos-tahoe");
    vm.graphics = graphics;
    vm.usb_devices = vec![UsbDevice {
        vid: String::from("1234"),
        pid: String::from("5678"),
    }];
    VmSpec {
        os,
        arch: HostArch::X86_64,
        engine_id: String::from("linux64-master-abc"),
        manifest: manifest(os),
        vm,
        installer_image: Some(String::from("BaseSystem.img")),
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

fn has_arg(command: &CommandSpec, needle: &str) -> bool {
    command.args.iter().any(|arg| arg.contains(needle))
}

#[test]
fn linux_v1_uses_the_fixed_pci_map() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let command = adapter
        .build(&spec(HostOs::Linux, GraphicsMode::Reims))
        .expect("command");

    assert_eq!(
        command.program,
        "../../engines/linux64-master-abc/bin/qemu-system-x86_64"
    );
    assert_eq!(command.working_dir, "vms/macos-tahoe");
    assert!(has_arg(&command, "max-ram-below-4g=1G"));
    assert!(has_arg(&command, "dump-guest-core=off"));
    assert!(has_arg(&command, "threads=1"));
    assert!(has_arg(&command, "base=utc,clock=host"));
    assert!(has_arg(&command, "memory-backend-memfd"));
    assert!(has_arg(&command, "prealloc-threads=4"));
    assert!(has_arg(&command, "ICH9-LPC.disable_s3=1"));
    assert!(has_arg(
        &command,
        "readonly=on,file=../../engines/linux64-master-abc/firmware/OVMF_CODE.fd"
    ));
    assert!(has_arg(&command, "if=pflash,format=raw,file=OVMF_VARS.fd"));
    assert!(has_arg(&command, "ich9-ahci,id=sata,addr=0x2"));
    assert!(has_arg(&command, "bus=sata.0,drive=opencore,bootindex=1"));
    assert!(has_arg(&command, "bus=sata.1,drive=installer"));
    assert!(
        !command
            .args
            .iter()
            .filter(|arg| arg.starts_with("ide-hd,"))
            .any(|arg| arg.contains("romfile="))
    );
    assert!(has_arg(&command, "-accel"));
    assert!(has_arg(&command, "Skylake-Client-noTSX-IBRS"));
    assert!(has_arg(&command, "nvme,addr=0xa"));
    assert!(has_arg(&command, "Custom.rom"));
    assert!(has_arg(&command, "addr=0x4,netdev=net0,ctrl_vq=off"));
    assert!(has_arg(&command, "host=10.0.2.2"));
    assert!(has_arg(
        &command,
        "addr=0x5,conditional-intr-mapping=on,p2=7,p3=7"
    ));
    assert!(has_arg(
        &command,
        "usb-host,bus=xhci.0,vendorid=0x1234,productid=0x5678"
    ));
    assert!(has_arg(&command, "addr=0x7,streams=1"));
    assert!(has_arg(&command, "addr=0x8,streams=1,input-streams=1"));
    assert!(has_arg(&command, "isa-applesmc,osk="));
    assert!(has_arg(&command, "tcp:127.0.0.1:4444,server=on,wait=off"));
    assert_eq!(
        command.env.get("LIBVA_DRIVER_NAME").map(String::as_str),
        Some("nvidia")
    );
}

#[test]
fn windows_v1_shares_memory_and_uses_windows_binary() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let command = adapter
        .build(&spec(HostOs::Windows, GraphicsMode::Reims))
        .expect("command");
    assert!(command.program.ends_with("qemu-system-x86_64.exe"));
    assert!(has_arg(
        &command,
        "memory-backend-ram,id=ram,size=8192M,share=on"
    ));
    assert!(!has_arg(&command, "dump-guest-core=off"));
    assert!(has_arg(&command, "-display"));
    assert!(command.args.iter().any(|arg| arg == "whpx"));
    assert!(command.env.contains_key("LIBVA_DRIVERS_PATH"));
    assert!(!command.env.contains_key("XDG_CACHE_HOME"));
}

#[test]
fn safe_mode_caps_the_display_and_drops_reims_device() {
    let mut input = spec(HostOs::Linux, GraphicsMode::SvgaSafe);
    input.vm.resolution.width = 1280;
    input.vm.resolution.height = 720;
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let command = adapter.build(&input).expect("command");
    assert!(has_arg(&command, "vmware-svga,addr=0x3"));
    assert!(!has_arg(&command, "reims-graphics-pci"));
    assert!(!has_arg(&command, "-display"));
    assert!(!has_arg(&command, "-vga"));
}

#[test]
fn video_property_comes_from_the_manifest() {
    let mut input = spec(HostOs::Linux, GraphicsMode::Reims);
    input.disable_video_decode = true;
    input.manifest.rom_filename = String::from("Other.rom");
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let command = adapter.build(&input).expect("command");
    assert!(has_arg(&command, "Other.rom"));
    assert!(has_arg(&command, ",custom-video-disable"));
}

#[test]
fn gpu_select_enables_the_bundled_layer() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let mut input = spec(HostOs::Windows, GraphicsMode::Reims);
    input.gpu_select = String::from("10de:2204");
    let command = adapter.build(&input).expect("command");
    assert_eq!(
        command
            .env
            .get("VK_LOADER_LAYERS_ENABLE")
            .map(String::as_str),
        Some("VK_LAYER_REIMS_gpu_select")
    );
    assert_eq!(
        command.env.get("VK_ADD_LAYER_PATH").map(String::as_str),
        Some("../../engines/linux64-master-abc/bin")
    );
    assert_eq!(
        command.env.get("REIMS_GPU_SELECT").map(String::as_str),
        Some("10de:2204")
    );

    let safe = adapter
        .build(&spec(HostOs::Windows, GraphicsMode::SvgaSafe))
        .expect("safe command");
    assert!(!safe.env.contains_key("VK_LOADER_LAYERS_ENABLE"));
}

#[test]
fn autodetected_gpu_sets_both_device_select_variables() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let mut input = spec(HostOs::Windows, GraphicsMode::Reims);
    input.gpu_ids = Some((0x10de, 0x2204));
    input.gpu_driver_file = Some(String::from("/icd/nvidia.json"));
    let command = adapter.build(&input).expect("command");
    assert_eq!(
        command.env.get("MESA_VK_DEVICE_SELECT").map(String::as_str),
        Some("10de:2204")
    );
    assert_eq!(
        command
            .env
            .get("VK_LOADER_DEVICE_SELECT")
            .map(String::as_str),
        Some("0x10de:0x2204")
    );
    assert_eq!(
        command.env.get("VK_DRIVER_FILES").map(String::as_str),
        Some("/icd/nvidia.json")
    );
}

/// A locked accelerated start carries the reduced shape in the
/// device's `resolution=` (the window keeps it natively); a shape
/// past the step bound falls back to the plain size. The legacy
/// aspect-lock env var is never set by the adapter, in any case.
#[test]
fn locked_reims_emits_a_shape_and_never_the_legacy_env() {
    use reims_core::contracts::Resolution;

    const LOCK_ENV: &str = "REIMS_VGPU_WINDOW_LOCK_ASPECT";
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let locked = |graphics: GraphicsMode, width: u32, height: u32| {
        let mut input = spec(HostOs::Windows, graphics);
        input.vm.lock_aspect_ratio = true;
        input.vm.resolution = Resolution { width, height };
        adapter.build(&input).expect("command")
    };

    let shaped = locked(GraphicsMode::Reims, 1920, 1080);
    assert!(has_arg(&shaped, "resolution=16:9"), "{:?}", shaped.args);
    assert!(!shaped.env.contains_key(LOCK_ENV));

    for (width, height) in [(3440, 1440), (1366, 768)] {
        let fallback = locked(GraphicsMode::Reims, width, height);
        assert!(
            has_arg(&fallback, &format!("resolution={width}x{height}")),
            "{:?}",
            fallback.args
        );
        assert!(!fallback.env.contains_key(LOCK_ENV));
    }

    let safe = locked(GraphicsMode::SvgaSafe, 1280, 720);
    assert!(has_arg(&safe, "vmware-svga,addr=0x3"));
    assert!(!has_arg(&safe, "reims-graphics-pci"));
    assert!(!safe.env.contains_key(LOCK_ENV));

    let unlocked = adapter
        .build(&spec(HostOs::Windows, GraphicsMode::Reims))
        .expect("unlocked command");
    assert!(has_arg(&unlocked, "resolution=1920x1080"));
    assert!(!unlocked.env.contains_key(LOCK_ENV));

    // `hidpi=2x` still follows the shape.
    let mut hidpi = spec(HostOs::Windows, GraphicsMode::Reims);
    hidpi.vm.lock_aspect_ratio = true;
    hidpi.vm.hidpi = HiDpi::TwoX;
    let hidpi = adapter.build(&hidpi).expect("hidpi command");
    assert!(
        has_arg(&hidpi, "resolution=16:9,hidpi=2x"),
        "{:?}",
        hidpi.args
    );
}

/// Static multi-display (wave 4): above one display the device names
/// `displays={n}` before `resolution=`, and the single stored
/// resolution (shape when locked, plain size otherwise) is replicated
/// to every display with each inner comma doubled. One display emits
/// no `displays=` at all (the goldens pin that byte-for-byte).
#[test]
fn several_displays_replicate_the_resolution_with_doubled_commas() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");

    let mut locked = spec(HostOs::Windows, GraphicsMode::Reims);
    locked.vm.lock_aspect_ratio = true;
    locked.vm.displays = 3;
    let command = adapter.build(&locked).expect("command");
    assert!(
        has_arg(&command, ",displays=3,resolution=16:9,,16:9,,16:9"),
        "{:?}",
        command.args
    );
    assert!(!has_arg(&command, "displays=1"), "{:?}", command.args);

    let mut plain = spec(HostOs::Windows, GraphicsMode::Reims);
    plain.vm.displays = 2;
    let command = adapter.build(&plain).expect("command");
    assert!(
        has_arg(&command, ",displays=2,resolution=1920x1080,,1920x1080"),
        "{:?}",
        command.args
    );

    // `hidpi=2x` still follows the replicated list.
    plain.vm.hidpi = HiDpi::TwoX;
    let command = adapter.build(&plain).expect("hidpi command");
    assert!(
        has_arg(&command, "resolution=1920x1080,,1920x1080,hidpi=2x"),
        "{:?}",
        command.args
    );

    // One display: no `displays=` property, single resolution entry.
    let single = adapter
        .build(&spec(HostOs::Windows, GraphicsMode::Reims))
        .expect("single-display command");
    assert!(!has_arg(&single, "displays="), "{:?}", single.args);
    assert!(
        has_arg(&single, "resolution=1920x1080"),
        "{:?}",
        single.args
    );
}

#[test]
fn lavapipe_sets_the_loader_override() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let command = adapter
        .build(&spec(HostOs::Linux, GraphicsMode::Lavapipe))
        .expect("command");
    assert_eq!(
        command
            .env
            .get("VK_LOADER_DRIVERS_SELECT")
            .map(String::as_str),
        Some("lavapipe")
    );
}

#[test]
fn unsupported_abi_is_rejected() {
    assert!(matches!(
        EngineAdapter::for_abi(2),
        Err(AdapterError::UnsupportedAbi { version: 2 })
    ));
}

#[test]
fn mismatched_os_is_rejected() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let mut input = spec(HostOs::Windows, GraphicsMode::Reims);
    input.os = HostOs::Linux;
    assert!(matches!(
        adapter.build(&input),
        Err(AdapterError::InvalidSpec(_))
    ));
}

#[test]
fn aarch64_manifest_on_x86_64_spec_is_rejected() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let mut input = spec(HostOs::Linux, GraphicsMode::Reims);
    input.manifest.arch = Some(HostArch::Aarch64);
    assert!(matches!(
        adapter.build(&input),
        Err(AdapterError::InvalidSpec(message))
            if message.contains("architecture does not match")
    ));
}

#[test]
fn x86_spec_with_arch_aarch64_is_rejected() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let mut input = spec(HostOs::Linux, GraphicsMode::Reims);
    // The legacy manifest has no arch field, so it counts as x86_64.
    assert_eq!(input.manifest.arch, None);
    input.arch = HostArch::Aarch64;
    assert!(matches!(
        adapter.build(&input),
        Err(AdapterError::InvalidSpec(message))
            if message.contains("architecture does not match")
    ));
}

#[test]
fn aarch64_host_is_rejected_with_the_reims_ctl_explanation() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let mut input = spec(HostOs::Linux, GraphicsMode::Reims);
    input.arch = HostArch::Aarch64;
    input.manifest.arch = Some(HostArch::Aarch64);
    assert!(matches!(
        adapter.build(&input),
        Err(AdapterError::InvalidSpec(message))
            if message.contains("reims-ctl") && message.contains("x86_64")
    ));
}

#[test]
fn legacy_manifest_without_arch_is_accepted_on_x86_64() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let mut input = spec(HostOs::Linux, GraphicsMode::Reims);
    input.manifest.arch = None;
    assert_eq!(input.arch, HostArch::X86_64);
    let command = adapter.build(&input).expect("legacy manifest command");
    assert_eq!(
        command.program,
        "../../engines/linux64-master-abc/bin/qemu-system-x86_64"
    );
}

/// The disk cache rides from the stored config, and the default
/// spells the historical drive line byte-for-byte (the goldens).
#[test]
fn disk_cache_modes_spell_into_the_drive_line() {
    use reims_core::contracts::{DiskCache, DiskKind};

    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let drive = |mutate: &dyn Fn(&mut VmConfig)| -> String {
        let mut input = spec(HostOs::Linux, GraphicsMode::Reims);
        mutate(&mut input.vm);
        let command = adapter.build(&input).expect("command");
        command
            .args
            .iter()
            .find(|arg| arg.contains("id=disk0"))
            .expect("system drive")
            .clone()
    };

    assert_eq!(
        drive(&|_| {}),
        "if=none,id=disk0,format=qcow2,file=disk.qcow2,discard=unmap,\
         detect-zeroes=unmap,aio=threads,cache=writeback"
    );
    assert!(drive(&|vm| vm.disk_cache = DiskCache::Writeback).ends_with("cache=writeback"));
    assert!(drive(&|vm| vm.disk_cache = DiskCache::None).ends_with("cache=none"));
    assert!(drive(&|vm| vm.disk_cache = DiskCache::Unsafe).ends_with("cache=unsafe"));

    // Raw passthrough: the host device, host_device format, same cache.
    let raw = drive(&|vm| {
        vm.disk_kind = DiskKind::Raw;
        vm.raw_disk_path = Some(String::from(r"\\.\PhysicalDrive2"));
    });
    assert_eq!(
        raw,
        r"if=none,id=disk0,format=host_device,file=\\.\PhysicalDrive2,discard=unmap,detect-zeroes=unmap,aio=threads,cache=writeback"
    );
    let raw_none = drive(&|vm| {
        vm.disk_kind = DiskKind::Raw;
        vm.raw_disk_path = Some(String::from("/dev/sdb"));
        vm.disk_cache = DiskCache::None;
    });
    assert!(
        raw_none.contains("format=host_device,file=/dev/sdb") && raw_none.ends_with("cache=none"),
        "{raw_none}"
    );
}

/// REIMSPROV parity: a staged provision image renders the exact
/// drive/device pair the live start merges into extra args, after
/// the xhci bus exists; absent renders nothing, empty is refused.
#[test]
fn provision_image_renders_usb_storage_after_xhci() {
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let mut input = spec(HostOs::Windows, GraphicsMode::Reims);
    input.provision_image = Some(String::from(".reims-studio-provision.img"));
    let command = adapter.build(&input).expect("provision command");
    let drive_at = command
        .args
        .iter()
        .position(|arg| arg.contains("id=reimsprov,"))
        .expect("provision drive");
    assert_eq!(
        command.args[drive_at],
        "id=reimsprov,if=none,format=raw,readonly=on,file=.reims-studio-provision.img"
    );
    assert_eq!(command.args[drive_at - 1], "-drive");
    assert_eq!(
        command.args[drive_at + 2],
        "usb-storage,id=reimsprov-dev,drive=reimsprov,bus=xhci.0"
    );
    assert_eq!(command.args[drive_at + 1], "-device");
    let xhci_at = command
        .args
        .iter()
        .position(|arg| arg.contains("qemu-xhci"))
        .expect("xhci");
    assert!(drive_at > xhci_at, "provision drive follows the xhci bus");

    let plain = adapter
        .build(&spec(HostOs::Windows, GraphicsMode::Reims))
        .expect("plain command");
    assert!(
        !has_arg(&plain, "reimsprov"),
        "no provision args when absent"
    );

    let mut empty = input;
    empty.provision_image = Some(String::new());
    assert!(matches!(
        adapter.build(&empty),
        Err(AdapterError::InvalidSpec(message)) if message.contains("provision")
    ));
}

#[test]
fn hidpi_reaches_the_graphics_device() {
    let mut input = spec(HostOs::Linux, GraphicsMode::Reims);
    input.vm.hidpi = HiDpi::TwoX;
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let command = adapter.build(&input).expect("command");
    assert!(has_arg(&command, ",hidpi=2x"));
}

/// Bridge mode: the main NIC becomes a `stream` netdev on the
/// packetbridge chardev at the usual slot, the management pair
/// follows, and no SLIRP main netdev (or its forwards) survives —
/// the contract already forbids forwards outside NAT.
#[test]
fn bridge_mode_renders_stream_main_and_management_pair() {
    use reims_core::contracts::{NetworkConfig, NetworkMode};

    let mut input = spec(HostOs::Windows, GraphicsMode::Reims);
    input.vm.set_network_config(NetworkConfig {
        mode: NetworkMode::Bridge,
        uplink_guid: Some(String::from("{12345678-9abc-def0-1122-334455667788}")),
        uplink_name: Some(String::from("Ethernet")),
        mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
    });
    input.bridge_socket = Some(String::from("/tmp/vm/bridge.sock"));
    input.mgmt_out_socket = Some(String::from("/tmp/vm/mgmt-out.sock"));
    input.mgmt_in_socket = Some(String::from("/tmp/vm/mgmt-in.sock"));
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let command = adapter.build(&input).expect("bridge command");
    assert!(has_arg(
        &command,
        "stream,id=reimsbridge0,addr.type=unix,addr.path=/tmp/vm/bridge.sock"
    ));
    assert!(
        !has_arg(&command, "reimsbridge0-chardev"),
        "the engine QEMU rejects chardev= on the stream netdev"
    );
    assert!(has_arg(
        &command,
        "virtio-net-pci,netdev=reimsbridge0,ctrl_vq=off,mac=52:54:00:11:22:33"
    ));
    assert!(has_arg(
        &command,
        "user,id=reimstools-net,ipv6=off,net=10.222.0.0/24,host=10.222.0.2,\
         dhcpstart=10.222.0.15,\
         guestfwd=tcp:10.222.0.2:8080-chardev:reimstools-guestfwd"
    ));
    assert!(has_arg(
        &command,
        "socket,id=reimstools-guestfwd,host=127.0.0.1,port=8080,reconnect-ms=2000"
    ));
    assert!(has_arg(
        &command,
        "virtio-net-pci,netdev=reimstools-net,mac=52:54:00:aa:bb:cc,romfile="
    ));
    assert!(
        !command
            .args
            .iter()
            .any(|arg| arg.contains("filter-redirector")),
        "no redirector on the management netdev (every wiring starved SLIRP DHCP): {:?}",
        command.args
    );
    assert!(
        !has_arg(&command, "host=10.0.2.2"),
        "no SLIRP main netdev under bridge: {:?}",
        command.args
    );
    assert!(
        !has_arg(&command, "netdev=net0"),
        "the NAT device must not survive under bridge: {:?}",
        command.args
    );

    // Missing socket paths or management MAC refuse the spec.
    let mut no_socket = input.clone();
    no_socket.bridge_socket = None;
    assert!(matches!(
        adapter.build(&no_socket),
        Err(AdapterError::InvalidSpec(message)) if message.contains("bridge socket")
    ));
    let mut no_mac = input;
    no_mac.vm.network.as_mut().expect("bridge config").mgmt_mac = None;
    assert!(matches!(
        adapter.build(&no_mac),
        Err(AdapterError::InvalidSpec(message)) if message.contains("mgmt")
    ));
}

/// Linux bridge mode with a TAP name: the main NIC is the kernel
/// `tap` netdev under the same owned id (so stale/strip detection
/// keeps working), with no stream chardev at all; the management
/// pair still follows. An empty tap name refuses, and a tap name
/// wins over a bridge socket when both are set.
#[test]
fn linux_bridge_mode_renders_tap_main_without_stream() {
    use reims_core::contracts::{NetworkConfig, NetworkMode};

    let mut input = spec(HostOs::Linux, GraphicsMode::Reims);
    input.vm.set_network_config(NetworkConfig {
        mode: NetworkMode::Bridge,
        uplink_guid: Some(String::from("eth0")),
        uplink_name: Some(String::from("eth0")),
        mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
    });
    input.tap_ifname = Some(String::from("reims-maco-4c16"));
    input.mgmt_out_socket = Some(String::from("/tmp/vm/mgmt-out.sock"));
    input.mgmt_in_socket = Some(String::from("/tmp/vm/mgmt-in.sock"));
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let command = adapter.build(&input).expect("linux bridge command");
    assert!(has_arg(
        &command,
        "tap,ifname=reims-maco-4c16,script=no,downscript=no,id=reimsbridge0"
    ));
    assert!(has_arg(
        &command,
        "virtio-net-pci,netdev=reimsbridge0,ctrl_vq=off,mac=52:54:00:11:22:33"
    ));
    assert!(has_arg(&command, "user,id=reimstools-net,ipv6=off"));
    assert!(
        !has_arg(&command, "stream,id=reimsbridge0"),
        "no stream netdev on the TAP path: {:?}",
        command.args
    );
    assert!(
        !has_arg(&command, "reimsbridge0-chardev"),
        "no bridge chardev on the TAP path: {:?}",
        command.args
    );
    assert!(
        !command.args.iter().any(|arg| arg.contains("bridge.sock")),
        "no socket path leaks into the TAP render: {:?}",
        command.args
    );

    // Tap wins over a stray bridge socket; empty refuses.
    let mut both = input.clone();
    both.bridge_socket = Some(String::from("/tmp/vm/bridge.sock"));
    let command = adapter.build(&both).expect("tap wins over socket");
    assert!(has_arg(&command, "tap,ifname=reims-maco-4c16"));
    assert!(!has_arg(&command, "bridge.sock"));

    let mut empty = input;
    empty.tap_ifname = Some(String::new());
    assert!(matches!(
        adapter.build(&empty),
        Err(AdapterError::InvalidSpec(message)) if message.contains("tap")
    ));
}

/// Off mode: no main NIC at all, only the management pair.
#[test]
fn off_mode_renders_only_the_management_pair() {
    use reims_core::contracts::{NetworkConfig, NetworkMode};

    let mut input = spec(HostOs::Linux, GraphicsMode::Reims);
    input.vm.set_network_config(NetworkConfig {
        mode: NetworkMode::Off,
        uplink_guid: None,
        uplink_name: None,
        mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
    });
    input.mgmt_out_socket = Some(String::from("/tmp/vm/mgmt-out.sock"));
    input.mgmt_in_socket = Some(String::from("/tmp/vm/mgmt-in.sock"));
    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let command = adapter.build(&input).expect("off command");
    assert!(has_arg(&command, "user,id=reimstools-net,ipv6=off"));
    assert!(has_arg(
        &command,
        "netdev=reimstools-net,mac=52:54:00:aa:bb:cc"
    ));
    assert!(
        !has_arg(&command, "reimsbridge0"),
        "off mode has no main bridge: {:?}",
        command.args
    );
    assert!(
        !has_arg(&command, "netdev=net0"),
        "off mode has no NAT device: {:?}",
        command.args
    );
}

/// Every path interpolated into a QEMU option value is comma-escaped: a
/// comma separates options, and VM names, engine ids and host paths
/// legally contain one. One assertion per interpolation site.
#[test]
fn option_values_double_embedded_commas() {
    use reims_core::contracts::{DiskKind, NetworkConfig, NetworkMode};

    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    let mut input = spec(HostOs::Windows, GraphicsMode::Reims);
    input.engine_id = String::from("linux64,master");
    input.installer_image = Some(String::from("Base,System.img"));
    input.provision_image = Some(String::from("prov,img"));
    input.vm.set_network_config(NetworkConfig {
        mode: NetworkMode::Bridge,
        uplink_guid: Some(String::from("eth0")),
        uplink_name: Some(String::from("eth0")),
        mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
    });
    input.bridge_socket = Some(String::from("/tmp/vm/bri,dge.sock"));
    input.mgmt_out_socket = Some(String::from("/tmp/vm/mgmt,out.sock"));
    input.mgmt_in_socket = Some(String::from("/tmp/vm/mgmt,in.sock"));
    input.vm.disk_kind = DiskKind::Raw;
    input.vm.raw_disk_path = Some(String::from("/dev/disk,by-id/x"));
    let command = adapter.build(&input).expect("comma command");

    for expected in [
        // Engine id inside the pflash firmware path.
        "readonly=on,file=../../engines/linux64,,master/firmware/OVMF_CODE.fd",
        // Engine id inside the graphics romfile.
        "romfile=../../engines/linux64,,master/firmware/Custom.rom",
        // Installer image.
        "if=none,id=installer,format=raw,snapshot=on,file=Base,,System.img",
        // Raw passthrough device.
        "format=host_device,file=/dev/disk,,by-id/x,",
        // Bridge stream socket.
        "stream,id=reimsbridge0,addr.type=unix,addr.path=/tmp/vm/bri,,dge.sock",
        // Management relay chardevs.
        "socket,id=reimstools-out-chardev,path=/tmp/vm/mgmt,,out.sock",
        "socket,id=reimstools-in-chardev,path=/tmp/vm/mgmt,,in.sock",
        // REIMSPROV image.
        "id=reimsprov,if=none,format=raw,readonly=on,file=prov,,img",
    ] {
        assert!(
            has_arg(&command, expected),
            "missing {expected:?} in {:?}",
            command.args
        );
    }

    // The kernel TAP ifname is an option value too.
    let mut tap = spec(HostOs::Linux, GraphicsMode::Reims);
    tap.vm.set_network_config(NetworkConfig {
        mode: NetworkMode::Bridge,
        uplink_guid: Some(String::from("eth0")),
        uplink_name: Some(String::from("eth0")),
        mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
    });
    tap.tap_ifname = Some(String::from("tap,0"));
    tap.mgmt_out_socket = Some(String::from("/tmp/mgmt-out.sock"));
    tap.mgmt_in_socket = Some(String::from("/tmp/mgmt-in.sock"));
    let command = adapter.build(&tap).expect("tap command");
    assert!(
        has_arg(
            &command,
            "tap,ifname=tap,,0,script=no,downscript=no,id=reimsbridge0"
        ),
        "{:?}",
        command.args
    );
}

/// The relay's role in the rendered command: the two management
/// chardevs are endpoints only. No `filter-redirector` (or any other
/// QEMU object) references them, so the relay forwards no frames; the
/// management link the guest tools use is the `user` netdev's
/// `guestfwd` to the guest-bridge server. Pinned for bridge and off
/// (which carry the pair) and NAT (which carries no redirector either).
#[test]
fn management_chardevs_are_inert_endpoints_without_a_redirector() {
    use reims_core::contracts::{NetworkConfig, NetworkMode};

    let adapter = EngineAdapter::for_abi(1).expect("adapter");
    for mode in [NetworkMode::Bridge, NetworkMode::Off] {
        let mut input = spec(HostOs::Windows, GraphicsMode::Reims);
        input.vm.set_network_config(NetworkConfig {
            mode,
            uplink_guid: Some(String::from("{12345678-9abc-def0-1122-334455667788}")),
            uplink_name: Some(String::from("Ethernet")),
            mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
        });
        input.bridge_socket = Some(String::from("/tmp/vm/bridge.sock"));
        input.mgmt_out_socket = Some(String::from("/tmp/vm/mgmt-out.sock"));
        input.mgmt_in_socket = Some(String::from("/tmp/vm/mgmt-in.sock"));
        let command = adapter.build(&input).expect("bridge/off command");

        assert!(
            !command
                .args
                .iter()
                .any(|arg| arg.contains("filter-redirector")),
            "{mode:?}: no filter-redirector may be rendered: {:?}",
            command.args
        );
        for definition in [
            "socket,id=reimstools-out-chardev,path=/tmp/vm/mgmt-out.sock",
            "socket,id=reimstools-in-chardev,path=/tmp/vm/mgmt-in.sock",
        ] {
            assert!(
                has_arg(&command, definition),
                "{mode:?}: the relay endpoint must be defined: {definition}"
            );
        }
        for id in ["reimstools-out-chardev", "reimstools-in-chardev"] {
            for (index, arg) in command.args.iter().enumerate() {
                if arg.contains(id) {
                    assert_eq!(
                        index
                            .checked_sub(1)
                            .and_then(|previous| command.args.get(previous))
                            .map(String::as_str),
                        Some("-chardev"),
                        "{mode:?}: {id} must be an unattached chardev definition only: {:?}",
                        command.args
                    );
                }
            }
        }
        assert!(
            !command
                .args
                .windows(2)
                .any(|pair| pair[0] == "-object" && pair[1].contains("reimstools-")),
            "{mode:?}: no object may be built on the management chardevs: {:?}",
            command.args
        );
        assert!(
            has_arg(
                &command,
                "user,id=reimstools-net,ipv6=off,net=10.222.0.0/24,host=10.222.0.2,\
                 dhcpstart=10.222.0.15,\
                 guestfwd=tcp:10.222.0.2:8080-chardev:reimstools-guestfwd"
            ),
            "{mode:?}: the management link is guestfwd on the user netdev: {:?}",
            command.args
        );
        assert!(
            has_arg(
                &command,
                "socket,id=reimstools-guestfwd,host=127.0.0.1,port=8080,reconnect-ms=2000"
            ),
            "{mode:?}: guestfwd targets the guest-bridge server: {:?}",
            command.args
        );
    }

    let nat = adapter
        .build(&spec(HostOs::Linux, GraphicsMode::Reims))
        .expect("NAT command");
    assert!(
        !nat.args.iter().any(|arg| arg.contains("filter-redirector")),
        "NAT renders no redirector: {:?}",
        nat.args
    );
    assert!(
        !nat.args.iter().any(|arg| arg.contains("reimstools-")),
        "NAT renders no management pair: {:?}",
        nat.args
    );
}
