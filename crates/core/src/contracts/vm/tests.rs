use std::path::Path;

use proptest::prelude::*;

use crate::contracts::{
    ContractError, DEFAULT_DISK_SIZE_GIB, DISK_SIZE_GIB_RANGE, ForwardBind, ForwardProtocol,
    GraphicsMode, GuestForward, NetworkConfig, NetworkMode, RAM_MIB_RANGE, RESOLUTION_HEIGHT_RANGE,
    RESOLUTION_WIDTH_RANGE, Resolution, SCAN_POLICY_RUNTIME, VCPU_RANGE, Validate, VmConfig,
    effective_network_config, parse_toml,
};

fn assert_invalid(
    result: Result<(), ContractError>,
    expected_field: &'static str,
    expected_reason: &str,
) {
    match result {
        Err(ContractError::Invalid { field, reason }) => {
            assert_eq!(field, expected_field);
            assert_eq!(reason, expected_reason);
        }
        other => panic!(
            "expected Invalid {{ field: {expected_field:?}, reason: {expected_reason:?} }}, got {other:?}"
        ),
    }
}

#[test]
fn vm_config_rejects_out_of_range_values() {
    fn with(mutate: impl FnOnce(&mut VmConfig)) -> VmConfig {
        let mut config = VmConfig::new("macos-tahoe");
        mutate(&mut config);
        config
    }

    let cases = [
        (
            "ram_mib",
            with(|config| config.ram_mib = RAM_MIB_RANGE.start() - 1),
        ),
        (
            "disk_size_gib",
            with(|config| config.disk_size_gib = DISK_SIZE_GIB_RANGE.start() - 1),
        ),
        (
            "disk_size_gib",
            with(|config| config.disk_size_gib = DISK_SIZE_GIB_RANGE.end() + 1),
        ),
        (
            "vcpus",
            with(|config| config.vcpus = VCPU_RANGE.start() - 1),
        ),
        (
            "resolution",
            with(|config| config.resolution.height = RESOLUTION_HEIGHT_RANGE.start() - 1),
        ),
        (
            "mac",
            with(|config| config.mac = String::from("52:54:00:11:22")),
        ),
        (
            "scan_policy",
            with(|config| config.scan_policy = SCAN_POLICY_RUNTIME + 1),
        ),
    ];
    for (expected, config) in cases {
        match config.validate() {
            Err(ContractError::Invalid { field, .. }) => assert_eq!(field, expected),
            other => panic!("expected Invalid {{ field: {expected:?} }}, got {other:?}"),
        }
    }
}

/// Disk size: absent reads as the default (128 GiB) and the default is
/// not serialized; a non-default size round-trips under its key.
#[test]
fn vm_config_disk_size_defaults_and_round_trips() {
    let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
         [resolution]\nwidth = 1920\nheight = 1080\n";
    let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed.disk_size_gib, DEFAULT_DISK_SIZE_GIB);
    assert_eq!(parsed.disk_size_gib, 128);

    let plain = VmConfig::new("macos-tahoe");
    assert_eq!(plain.disk_size_gib, 128);
    let raw = toml::to_string(&plain).expect("serialize vm config");
    assert!(!raw.contains("disk_size_gib"), "{raw}");

    let mut config = VmConfig::new("macos-tahoe");
    config.disk_size_gib = 64;
    config.validate().expect("64 GiB disk is valid");
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(raw.contains("disk_size_gib = 64"), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);

    for bad in [31, 16385] {
        let mut config = VmConfig::new("macos-tahoe");
        config.disk_size_gib = bad;
        assert_invalid(
            config.validate(),
            "disk_size_gib",
            "expected 32..=16384 GiB",
        );
    }
}

#[test]
fn vm_config_round_trips_through_toml() {
    let config = VmConfig::new("macos-tahoe");
    let raw = toml::to_string(&config).expect("serialize vm config");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);
}

/// A keymap a VM was given is saved and read back under its
/// `[keymap]` table; the default keymap writes nothing, and a
/// `vm.toml` predating the field reads as the raw preset.
#[test]
fn vm_config_keymap_round_trips_and_defaults() {
    use crate::contracts::{KeymapConfig, KeymapPreset, ModTarget};

    let mut config = VmConfig::new("macos-tahoe");
    config.keymap = KeymapConfig::macos();
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(raw.contains("keymap"), "{raw}");
    assert!(raw.contains("ctrl = \"meta\""), "{raw}");
    assert!(raw.contains("super = \"meta\""), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);
    assert!(parsed.keymap.is_macos());
    assert_eq!(parsed.keymap.preset(), KeymapPreset::Mac);

    let plain = VmConfig::new("macos-tahoe");
    let raw = toml::to_string(&plain).expect("serialize vm config");
    assert!(!raw.contains("keymap"), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed.keymap, KeymapConfig::default());
    assert_eq!(parsed.keymap.preset(), KeymapPreset::Raw);

    let mut custom = KeymapConfig::raw();
    custom.alt = ModTarget::Ctrl;
    assert_eq!(custom.preset(), KeymapPreset::Custom);
    assert_eq!(
        KeymapConfig::from_preset_name(" MAC ").expect("preset name"),
        KeymapConfig::macos()
    );
    assert_eq!(
        KeymapConfig::from_preset_name(" RAW ").expect("preset name"),
        KeymapConfig::raw()
    );
    assert!(KeymapConfig::from_preset_name("bogus").is_err());
}

#[test]
fn vm_config_display_and_share_fields_default_and_round_trip() {
    use crate::contracts::{GraphicsMode, SharedFolder, effective_resolution};

    // A config written before these fields existed reads with every
    // opt-in off, and serializes back without naming them.
    let plain = VmConfig::new("macos-tahoe");
    let raw = toml::to_string(&plain).expect("serialize vm config");
    for absent in [
        "lock_aspect_ratio",
        "auto_resolution",
        "target_display",
        "borderless",
        "ime_bridge",
        "clipboard_files",
        "shared_folders",
    ] {
        assert!(!raw.contains(absent), "{absent} leaked into {raw}");
    }
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, plain);

    let mut config = VmConfig::new("macos-tahoe");
    config.lock_aspect_ratio = true;
    config.auto_resolution = true;
    config.target_display = Some(String::from("\\\\.\\DISPLAY2"));
    config.borderless = true;
    config.ime_bridge = true;
    config.clipboard_files = true;
    config.shared_folders = vec![SharedFolder {
        id: String::from("docs"),
        path: String::from("shared/docs"),
        writable: false,
    }];
    config.validate().expect("valid display/share config");
    let raw = toml::to_string(&config).expect("serialize vm config");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);

    // The reserved default mount and escaping paths are refused.
    let mut bad = config.clone();
    bad.shared_folders[0].id = String::from("share");
    assert!(bad.validate().is_err());
    bad.shared_folders[0].id = String::from("docs");
    bad.shared_folders[0].path = String::from("../outside");
    assert!(bad.validate().is_err());
    bad.shared_folders[0].path = String::from("C:/abs");
    assert!(bad.validate().is_err());
    bad.shared_folders.push(SharedFolder {
        id: String::from("docs"),
        path: String::from("shared/other"),
        writable: true,
    });
    bad.shared_folders[0].path = String::from("shared/docs");
    assert!(bad.validate().is_err());

    // Effective resolution: stored unless auto-sized, capped in safe mode.
    assert_eq!(
        effective_resolution(&plain, Some((3840, 2160))),
        plain.resolution
    );
    assert_eq!(
        effective_resolution(&config, Some((3840, 2160))),
        Resolution {
            width: 3840,
            height: 2160
        }
    );
    assert_eq!(effective_resolution(&config, None), config.resolution);
    // A zero-sized enumerated display is no display: the stored
    // resolution stands either way round.
    assert_eq!(
        effective_resolution(&config, Some((0, 2160))),
        config.resolution
    );
    assert_eq!(
        effective_resolution(&config, Some((3840, 0))),
        config.resolution
    );
    let mut safe = config.clone();
    safe.graphics = GraphicsMode::SvgaSafe;
    assert_eq!(
        effective_resolution(&safe, Some((3840, 2160))),
        Resolution {
            width: 1920,
            height: 1080
        }
    );
    assert_eq!(GraphicsMode::SvgaSafe.ctl_value(), Some("vmware-svga"));
    assert_eq!(GraphicsMode::Reims.ctl_value(), Some("reims-vgpu"));
    assert_eq!(GraphicsMode::Lavapipe.ctl_value(), None);
    assert!(GraphicsMode::Reims.supports_aspect_lock());
    assert!(!GraphicsMode::SvgaSafe.supports_aspect_lock());
}

/// Shift targets and whole-chord bindings round-trip; a `[keymap]`
/// table carrying only bindings loads with every modifier row at its
/// raw default, and a bindings-carrying macOS keymap reads Custom.
#[test]
fn vm_config_keymap_bindings_and_shift_round_trip() {
    use crate::contracts::{KeyBinding, KeymapConfig, KeymapPreset, ModTarget};

    let mut config = VmConfig::new("macos-tahoe");
    config.keymap = KeymapConfig {
        shift: ModTarget::None,
        bindings: vec![KeyBinding {
            host: String::from("alt+space"),
            guest: String::from("cmd+space"),
        }],
        ..KeymapConfig::raw()
    };
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(raw.contains("shift = \"none\""), "{raw}");
    assert!(raw.contains("alt+space"), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);
    assert_eq!(parsed.keymap.preset(), KeymapPreset::Custom);

    let mut with_binding = KeymapConfig::macos();
    with_binding.bindings.push(KeyBinding {
        host: String::from("ctrl+w"),
        guest: String::from("cmd+w"),
    });
    assert!(!with_binding.is_macos());
    assert_eq!(with_binding.preset(), KeymapPreset::Custom);

    let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
         [resolution]\nwidth = 1920\nheight = 1080\n\n\
         [keymap]\nshift = \"none\"\n\n\
         [[keymap.bindings]]\nhost = \"alt+tab\"\nguest = \"cmd+tab\"\n";
    let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed.keymap.ctrl, ModTarget::Ctrl);
    assert_eq!(parsed.keymap.alt, ModTarget::Alt);
    assert_eq!(parsed.keymap.super_key, ModTarget::Meta);
    assert_eq!(parsed.keymap.shift, ModTarget::None);
    assert_eq!(parsed.keymap.bindings.len(), 1);
    assert_eq!(parsed.keymap.bindings[0].host, "alt+tab");
    assert_eq!(parsed.keymap.bindings[0].guest, "cmd+tab");
}

/// Forwards a VM was given are saved and read back, spell themselves as QEMU's
/// `hostfwd`, and defaults ride along; a config without any saves none of them.
#[test]
fn vm_config_forwards_round_trip_and_spell_as_hostfwd() {
    let mut config = VmConfig::new("macos-tahoe");
    config.forwards = vec![
        GuestForward::ssh_loopback(),
        GuestForward::smb_lan(),
        GuestForward {
            guest_addr: Some(String::from("10.0.2.15")),
            ..GuestForward::screen_sharing_lan()
        },
    ];
    config.forwards[2].bind = ForwardBind::Loopback;
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(raw.contains("forwards"), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);
    let spellings: Vec<String> = config.forwards.iter().map(GuestForward::hostfwd).collect();
    assert_eq!(
        spellings,
        [
            "tcp:127.0.0.1:2222-:22",
            "tcp:0.0.0.0:1445-:445",
            "tcp:127.0.0.1:5900-10.0.2.15:5900",
        ]
    );

    let plain = VmConfig::new("macos-tahoe");
    let raw = toml::to_string(&plain).expect("serialize vm config");
    assert!(!raw.contains("forwards"), "{raw}");
}

/// A forward with a port of 0, a guest address that is no IPv4 address, and one
/// host port under one protocol forwarded twice are refused; the same port under
/// the other protocol is another forward.
#[test]
fn vm_config_refuses_bad_forwards() {
    let mut config = VmConfig::new("macos-tahoe");
    config.forwards = vec![GuestForward {
        host_port: 0,
        ..GuestForward::ssh_loopback()
    }];
    assert_invalid(config.validate(), "forwards.host_port", "must not be 0");

    let mut config = VmConfig::new("macos-tahoe");
    config.forwards = vec![GuestForward {
        guest_addr: Some(String::from("not-an-ip")),
        ..GuestForward::ssh_loopback()
    }];
    assert_invalid(
        config.validate(),
        "forwards.guest_addr",
        "expected an IPv4 address",
    );

    let mut config = VmConfig::new("macos-tahoe");
    config.forwards = vec![GuestForward::smb_lan(), GuestForward::smb_lan()];
    assert_invalid(
        config.validate(),
        "forwards",
        "one host port under one protocol may be forwarded only once",
    );

    let mut config = VmConfig::new("macos-tahoe");
    config.forwards = vec![
        GuestForward::smb_lan(),
        GuestForward {
            protocol: ForwardProtocol::Udp,
            guest_port: 1445,
            ..GuestForward::smb_lan()
        },
    ];
    config.validate().expect("tcp and udp may share a port");
}

/// Displays: absent reads as 1 and 1 is not serialized; 2..=4
/// round-trip; 0 and 5 are refused; Safe Mode with more than one is
/// refused while the accelerated and diagnostic modes accept them.
#[test]
fn vm_config_displays_default_round_trip_and_validate() {
    use crate::contracts::DISPLAYS_RANGE;

    let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
         [resolution]\nwidth = 1920\nheight = 1080\n";
    let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed.displays, 1, "absent displays reads as one");

    let plain = VmConfig::new("macos-tahoe");
    let raw = toml::to_string(&plain).expect("serialize vm config");
    assert!(!raw.contains("displays"), "{raw}");

    for n in 2..=4 {
        let mut config = VmConfig::new("macos-tahoe");
        config.displays = n;
        config.validate().expect("2..=4 displays are valid");
        let raw = toml::to_string(&config).expect("serialize vm config");
        assert!(raw.contains(&format!("displays = {n}")), "{raw}");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed, config);
    }

    for bad in [DISPLAYS_RANGE.start() - 1, DISPLAYS_RANGE.end() + 1] {
        let mut config = VmConfig::new("macos-tahoe");
        config.displays = bad;
        assert_invalid(config.validate(), "displays", "expected 1..=4");
    }

    let mut safe = VmConfig::new("macos-tahoe");
    safe.graphics = GraphicsMode::SvgaSafe;
    safe.displays = 2;
    assert_invalid(
        safe.validate(),
        "displays",
        "Safe Mode (VMware SVGA) has one display; more displays take the \
         reims-vgpu device",
    );
    safe.displays = 1;
    safe.validate()
        .expect("Safe Mode with one display is valid");

    let mut lavapipe = VmConfig::new("macos-tahoe");
    lavapipe.graphics = GraphicsMode::Lavapipe;
    lavapipe.displays = 4;
    lavapipe
        .validate()
        .expect("Lavapipe accepts several displays");
}

#[test]
fn safe_mode_rejects_large_resolution() {
    let mut config = VmConfig::new("macos-tahoe");
    config.graphics = GraphicsMode::SvgaSafe;
    config.resolution = Resolution {
        width: 2560,
        height: 1440,
    };
    assert!(config.validate().is_err());
    // The cap binds each side on its own: one oversized side is enough,
    // even when the other side sits exactly at the cap.
    for (width, height) in [(2560, 1080), (1920, 1440)] {
        config.resolution = Resolution { width, height };
        assert_invalid(
            config.validate(),
            "resolution",
            "Safe Mode is capped at 1920x1080",
        );
    }
}

/// The named range constants must keep the wording users already saw.
#[test]
fn vm_config_reports_the_named_ranges() {
    let mut config = VmConfig::new("macos-tahoe");
    config.ram_mib = RAM_MIB_RANGE.end() + 1;
    assert_invalid(config.validate(), "ram_mib", "expected 2048..=262144 MiB");

    let mut config = VmConfig::new("macos-tahoe");
    config.vcpus = VCPU_RANGE.end() + 1;
    assert_invalid(config.validate(), "vcpus", "expected 1..=64");

    let mut config = VmConfig::new("macos-tahoe");
    config.scan_policy = 0;
    assert_invalid(
        config.validate(),
        "scan_policy",
        "expected 983811 or 983299",
    );

    let mut config = VmConfig::new("macos-tahoe");
    config.resolution = Resolution {
        width: RESOLUTION_WIDTH_RANGE.end() + 1,
        height: Resolution::default().height,
    };
    assert_invalid(config.validate(), "resolution", "resolution out of range");
}

/// The shape arithmetic mirrors upstream reims-vgpu (geometry.rs /
/// reims-ctl's vm.rs): steps of the reduced ratio, the 256px bound,
/// and the nearest shape inside it.
#[test]
fn shape_steps_and_nearest_shapes_match_upstream() {
    use crate::contracts::{SHAPE_STEP_MAX, nearest_shape, reduced_ratio, shape_step};

    assert_eq!(reduced_ratio(1920, 1080), (16, 9));
    assert_eq!(reduced_ratio(1366, 768), (683, 384));
    assert_eq!(reduced_ratio(3440, 1440), (43, 18));
    assert_eq!(reduced_ratio(0, 1080), (0, 1080));

    for (width, height, step) in [
        (16, 9, (32, 18)),
        (32, 18, (32, 18)),
        (16, 10, (16, 10)),
        (4, 3, (16, 12)),
        (43, 18, (688, 288)),
        (3440, 1440, (688, 288)),
        (9, 16, (144, 256)),
    ] {
        assert_eq!(shape_step(width, height), step, "{width}:{height}");
    }
    assert!(shape_step(43, 18).0 > SHAPE_STEP_MAX);
    assert!(shape_step(683, 384).0 > SHAPE_STEP_MAX);
    assert_eq!(shape_step(9, 16).1, SHAPE_STEP_MAX);

    assert_eq!(nearest_shape(43, 18), (12, 5));
    assert_eq!(nearest_shape(683, 384), (16, 9));
    assert_eq!(nearest_shape(16, 9), (16, 9));
    // A shape whose step sits exactly on the 256px bound is in bounds,
    // and a shape one step past it (1:17 steps 16x272) is not: its
    // nearest in-bounds shape is 1:16.
    assert_eq!(nearest_shape(9, 16), (9, 16));
    assert_eq!(nearest_shape(1, 17), (1, 16));
    assert_eq!(nearest_shape(0, 1080), (1, 1));
    assert_eq!(shape_step(0, 1080), (0, 0));
    assert_eq!(shape_step(1920, 0), (0, 0));
}

/// The resolution setting is the reduced shape only when lock, mode
/// support, engine support and the step bound all hold; every other
/// combination spells the plain size.
#[test]
fn resolution_setting_shapes_only_locked_supported_fitting_sizes() {
    use crate::contracts::resolution_setting;

    let at = |width, height| Resolution { width, height };
    for (resolution, expected) in [
        (at(1920, 1080), "16:9"),
        (at(2560, 1440), "16:9"),
        (at(3840, 2160), "16:9"),
        (at(1080, 1920), "9:16"),
        (at(3440, 1440), "3440x1440"),
        (at(1366, 768), "1366x768"),
        // 9:32 steps 144x512: the height alone past the bound keeps the
        // plain size, even though the width fits.
        (at(9, 32), "9x32"),
    ] {
        assert_eq!(
            resolution_setting(resolution, true, true, true),
            expected,
            "{resolution:?}"
        );
    }
    // Unlocked, an unsupported mode, or a pre-shape engine: plain size.
    assert_eq!(
        resolution_setting(at(1920, 1080), false, true, true),
        "1920x1080"
    );
    assert_eq!(
        resolution_setting(at(1920, 1080), true, false, true),
        "1920x1080"
    );
    assert_eq!(
        resolution_setting(at(1920, 1080), true, true, false),
        "1920x1080"
    );
}

/// The policy table: enabled × direction × kind toggle, both ways.
#[test]
fn clipboard_policy_allows_table() {
    use crate::contracts::{ClipKind, ClipboardDirection, ClipboardPolicy};

    let kinds = [ClipKind::Text, ClipKind::Files, ClipKind::Image];
    let all_on = |direction| ClipboardPolicy {
        direction,
        sync_files: true,
        sync_images: true,
        ..ClipboardPolicy::default()
    };
    for kind in kinds {
        let policy = all_on(ClipboardDirection::Bidirectional);
        assert!(policy.allows_host_to_guest(kind), "{kind:?}");
        assert!(policy.allows_guest_to_host(kind), "{kind:?}");

        let policy = all_on(ClipboardDirection::HostToGuest);
        assert!(policy.allows_host_to_guest(kind), "{kind:?}");
        assert!(!policy.allows_guest_to_host(kind), "{kind:?}");

        let policy = all_on(ClipboardDirection::GuestToHost);
        assert!(!policy.allows_host_to_guest(kind), "{kind:?}");
        assert!(policy.allows_guest_to_host(kind), "{kind:?}");

        let mut policy = all_on(ClipboardDirection::Bidirectional);
        policy.enabled = false;
        assert!(!policy.allows_host_to_guest(kind), "{kind:?}");
        assert!(!policy.allows_guest_to_host(kind), "{kind:?}");
    }
    // Each kind toggle gates only its own kind.
    let mut policy = all_on(ClipboardDirection::Bidirectional);
    policy.sync_files = false;
    assert!(policy.allows_host_to_guest(ClipKind::Text));
    assert!(!policy.allows_host_to_guest(ClipKind::Files));
    assert!(policy.allows_host_to_guest(ClipKind::Image));
    policy.sync_text = false;
    assert!(!policy.allows_guest_to_host(ClipKind::Text));
    assert!(policy.allows_guest_to_host(ClipKind::Image));
    policy.sync_images = false;
    assert!(!policy.allows_any_host_to_guest());
    assert!(!policy.allows_any_guest_to_host());
}

/// Migration: legacy `clipboard_files` derives files+images when on
/// and the historical text-only policy when off or absent; a stored
/// `[clipboard]` always wins, and the text-only default writes no
/// table at all.
#[test]
fn vm_config_clipboard_policy_migration_and_round_trip() {
    use crate::contracts::{
        ClipboardDirection, ClipboardLimits, ClipboardPolicy, effective_clipboard_policy,
    };

    // Neither field present: the historical text-only behaviour.
    let plain = VmConfig::new("macos-tahoe");
    let policy = effective_clipboard_policy(&plain);
    assert!(policy.enabled);
    assert_eq!(policy.direction, ClipboardDirection::Bidirectional);
    assert!(policy.sync_text && !policy.sync_files && !policy.sync_images);
    let raw = toml::to_string(&plain).expect("serialize vm config");
    assert!(!raw.contains("clipboard_files"), "{raw}");
    assert!(!raw.contains("[clipboard]"), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse");
    assert_eq!(parsed, plain);

    // Legacy bool on: files and images derive on, still no table.
    let mut legacy = VmConfig::new("macos-tahoe");
    legacy.clipboard_files = true;
    let policy = effective_clipboard_policy(&legacy);
    assert!(policy.sync_text && policy.sync_files && policy.sync_images);
    let raw = toml::to_string(&legacy).expect("serialize vm config");
    assert!(raw.contains("clipboard_files = true"), "{raw}");
    assert!(!raw.contains("[clipboard]"), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse");
    assert_eq!(parsed, legacy);

    // A stored policy wins over the legacy bool, round-trips under
    // `[clipboard]`, and setting it clears the bool (migration).
    let stored_policy = ClipboardPolicy {
        direction: ClipboardDirection::GuestToHost,
        sync_images: true,
        limits: ClipboardLimits {
            max_text_bytes: 2048,
            ..ClipboardLimits::default()
        },
        ..ClipboardPolicy::default()
    };
    let mut config = VmConfig::new("macos-tahoe");
    config.clipboard_files = true;
    config.set_clipboard_policy(stored_policy);
    assert!(!config.clipboard_files, "the setter clears the legacy bool");
    assert_eq!(effective_clipboard_policy(&config), stored_policy);
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(raw.contains("[clipboard]"), "{raw}");
    assert!(raw.contains("direction = \"guest_to_host\""), "{raw}");
    assert!(raw.contains("[clipboard.limits]"), "{raw}");
    assert!(raw.contains("max_text_bytes = 2048"), "{raw}");
    assert!(!raw.contains("clipboard_files"), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse");
    assert_eq!(parsed, config);
    assert_eq!(effective_clipboard_policy(&parsed), stored_policy);

    // Setting the derived-default policy back stores nothing.
    config.set_clipboard_policy(ClipboardPolicy::text_only());
    assert!(config.clipboard.is_none());
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(!raw.contains("[clipboard]"), "{raw}");
    assert_eq!(
        effective_clipboard_policy(&config),
        ClipboardPolicy::text_only()
    );

    // A stored table carrying only some keys loads the rest at their
    // defaults, like `[keymap]`.
    let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
         [resolution]\nwidth = 1920\nheight = 1080\n\n\
         [clipboard]\nenabled = false\n";
    let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse");
    let policy = effective_clipboard_policy(&parsed);
    assert!(!policy.enabled);
    assert!(policy.sync_text && !policy.sync_files && !policy.sync_images);

    // An unknown direction spelling is refused at parse time.
    let bad = raw.replace("enabled = false", "direction = \"sideways\"");
    assert!(parse_toml::<VmConfig>(&bad, Path::new("vm.toml")).is_err());
}

/// Limit ranges are validated against the stored policy, and the
/// header spelling the bridge stamps matches the agent's parser.
#[test]
fn vm_config_clipboard_limits_validate_and_header_spells() {
    use crate::contracts::{ClipboardPolicy, effective_clipboard_policy};

    fn assert_policy_invalid(field: &'static str, mutate: impl FnOnce(&mut ClipboardPolicy)) {
        let mut policy = ClipboardPolicy::from_legacy_files_enabled(true);
        mutate(&mut policy);
        let mut config = VmConfig::new("macos-tahoe");
        config.set_clipboard_policy(policy);
        match config.validate() {
            Err(ContractError::Invalid { field: got, .. }) => assert_eq!(got, field),
            other => panic!("expected Invalid {field:?}, got {other:?}"),
        }
    }
    assert_policy_invalid("clipboard.limits.max_text_bytes", |policy| {
        policy.limits.max_text_bytes = 1;
    });
    assert_policy_invalid("clipboard.limits.max_image_bytes", |policy| {
        policy.limits.max_image_bytes = 65 * 1024 * 1024;
    });
    assert_policy_invalid("clipboard.limits.max_files_bytes", |policy| {
        policy.limits.max_files_bytes = 513 * 1024 * 1024;
    });

    let mut config = VmConfig::new("macos-tahoe");
    // The range edges themselves are accepted.
    let mut policy = ClipboardPolicy::default();
    policy.limits.max_text_bytes = 1024;
    policy.limits.max_image_bytes = 1024 * 1024;
    policy.limits.max_files_bytes = 512 * 1024 * 1024;
    config.set_clipboard_policy(policy);
    config.validate().expect("range edges are valid");

    let header_policy = ClipboardPolicy {
        sync_images: true,
        ..ClipboardPolicy::default()
    };
    assert_eq!(
        header_policy.header_value(),
        "enabled=1;dir=bidirectional;text=1;files=0;images=1"
    );
    assert!(effective_clipboard_policy(&config).sync_text);
}

/// Autoinstall: absent reads as off and writes nothing (old files
/// unchanged); a stored `[autoinstall]` round-trips, with the default
/// guest language skipped; the not-yet-available full mode and an
/// unaccepted license are refused at validation.
#[test]
fn vm_config_autoinstall_defaults_round_trip_and_validate() {
    use crate::contracts::{AutoInstallConfig, AutoInstallMode};

    // A `vm.toml` written before the field existed reads as off.
    let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
         [resolution]\nwidth = 1920\nheight = 1080\n";
    let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed.autoinstall, None);

    // Off writes nothing into the file.
    let plain = VmConfig::new("macos-tahoe");
    let raw = toml::to_string(&plain).expect("serialize vm config");
    assert!(!raw.contains("autoinstall"), "{raw}");

    // On: the table round-trips; `en-US` is the default and is not
    // serialized inside it, while the mode and the acceptance are.
    let mut config = VmConfig::new("macos-tahoe");
    config.autoinstall = Some(AutoInstallConfig::recovery_only());
    config.validate().expect("recovery-only config is valid");
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(raw.contains("[autoinstall]"), "{raw}");
    assert!(raw.contains("mode = \"recovery_only\""), "{raw}");
    assert!(raw.contains("sla_accepted = true"), "{raw}");
    assert!(!raw.contains("guest_lang"), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);
    assert_eq!(
        parsed.autoinstall.expect("stored").guest_lang,
        crate::contracts::DEFAULT_GUEST_LANG
    );

    // A named language is stored and read back.
    let mut config = VmConfig::new("macos-tahoe");
    config.autoinstall = Some(AutoInstallConfig {
        guest_lang: String::from("ru-RU"),
        ..AutoInstallConfig::recovery_only()
    });
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(raw.contains("guest_lang = \"ru-RU\""), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);

    // The reserved full mode and an unaccepted license do not validate.
    let mut bad = VmConfig::new("macos-tahoe");
    bad.autoinstall = Some(AutoInstallConfig {
        mode: AutoInstallMode::Full,
        ..AutoInstallConfig::recovery_only()
    });
    assert_invalid(
        bad.validate(),
        "autoinstall.mode",
        "only recovery_only is available in this release",
    );

    let mut bad = VmConfig::new("macos-tahoe");
    bad.autoinstall = Some(AutoInstallConfig {
        sla_accepted: false,
        ..AutoInstallConfig::recovery_only()
    });
    assert_invalid(
        bad.validate(),
        "autoinstall.sla_accepted",
        "unattended install needs Apple's license terms accepted first",
    );

    let mut bad = VmConfig::new("macos-tahoe");
    bad.autoinstall = Some(AutoInstallConfig {
        guest_lang: String::new(),
        ..AutoInstallConfig::recovery_only()
    });
    assert_invalid(
        bad.validate(),
        "autoinstall.guest_lang",
        "must be a language tag or omitted",
    );
}

/// Provision: absent reads as off and writes nothing (old files
/// unchanged); a stored `[provision]` round-trips with its appearance
/// and state spellings; a bad account, an empty full name, or an
/// unaccepted license is refused at validation. No password field
/// exists, so none can serialize.
#[test]
fn vm_config_provision_defaults_round_trip_and_validate() {
    use crate::contracts::{ProvisionAppearance, ProvisionState, StoredProvision};

    // A `vm.toml` written before the field existed reads as off.
    let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
         [resolution]\nwidth = 1920\nheight = 1080\n";
    let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed.provision, None);

    // Off writes nothing into the file.
    let plain = VmConfig::new("macos-tahoe");
    let raw = toml::to_string(&plain).expect("serialize vm config");
    assert!(!raw.contains("provision"), "{raw}");

    // On: the table round-trips byte-in-spirit, with no secret fields.
    let mut config = VmConfig::new("macos-tahoe");
    config.provision = Some(StoredProvision {
        full_name: String::from("Reims Test User"),
        account_name: String::from("reimstest"),
        appearance: ProvisionAppearance::Dark,
        sla_accepted: true,
        state: ProvisionState::Staged,
    });
    config.validate().expect("provision config is valid");
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(raw.contains("[provision]"), "{raw}");
    assert!(raw.contains("full_name = \"Reims Test User\""), "{raw}");
    assert!(raw.contains("account_name = \"reimstest\""), "{raw}");
    assert!(raw.contains("appearance = \"dark\""), "{raw}");
    assert!(raw.contains("sla_accepted = true"), "{raw}");
    assert!(raw.contains("state = \"staged\""), "{raw}");
    assert!(!raw.contains("password"), "{raw}");
    assert!(!raw.contains("hash"), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);

    // Defaults inside the table: an omitted appearance/state reads Auto/Staged.
    let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
         [resolution]\nwidth = 1920\nheight = 1080\n\n\
         [provision]\nfull_name = \"A B\"\naccount_name = \"ab\"\nsla_accepted = true\n";
    let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse vm config");
    let stored = parsed.provision.expect("stored provision");
    assert_eq!(stored.appearance, ProvisionAppearance::Auto);
    assert_eq!(stored.state, ProvisionState::Staged);

    // Unknown fields inside the table are refused (deny_unknown_fields),
    // so a stray password can never be smuggled into vm.toml.
    let raw = raw.replace(
        "sla_accepted = true",
        "sla_accepted = true\npassword = \"x\"",
    );
    assert!(parse_toml::<VmConfig>(&raw, Path::new("vm.toml")).is_err());

    // Bad shapes do not validate.
    for (stored, field) in [
        (
            StoredProvision {
                full_name: String::new(),
                ..config.provision.clone().expect("provision")
            },
            "provision.full_name",
        ),
        (
            StoredProvision {
                account_name: String::from("1bad"),
                ..config.provision.clone().expect("provision")
            },
            "provision.account_name",
        ),
        (
            StoredProvision {
                account_name: String::from("Bad Name"),
                ..config.provision.clone().expect("provision")
            },
            "provision.account_name",
        ),
        (
            StoredProvision {
                sla_accepted: false,
                ..config.provision.clone().expect("provision")
            },
            "provision.sla_accepted",
        ),
    ] {
        let mut bad = VmConfig::new("macos-tahoe");
        bad.provision = Some(stored);
        let error = bad.validate().expect_err("invalid provision refused");
        assert!(error.to_string().contains(field), "{field}: {error}");
    }
    assert_eq!(ProvisionAppearance::Auto.as_str(), "auto");
    assert_eq!(ProvisionAppearance::Light.as_str(), "light");
    assert_eq!(ProvisionAppearance::Dark.as_str(), "dark");
    assert_eq!(ProvisionState::Applied.as_str(), "applied");
    assert_eq!(ProvisionState::Wiped.as_str(), "wiped");
}

/// Host DNS: absent reads as off and writes nothing (old files
/// unchanged); a stored `[dns]` round-trips with the default
/// endpoint skipped; a DoH endpoint must be plain https with a host
/// and no userinfo/fragment, while other modes never validate it.
#[test]
fn vm_config_dns_defaults_round_trip_and_validate() {
    use crate::contracts::{DEFAULT_DOH_ENDPOINT, DnsConfig, DnsMode, effective_dns_config};

    // A `vm.toml` written before the field existed reads as off.
    let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
         [resolution]\nwidth = 1920\nheight = 1080\n";
    let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed.dns, None);
    assert_eq!(effective_dns_config(&parsed), DnsConfig::off());
    assert_eq!(effective_dns_config(&parsed).mode, DnsMode::Off);
    assert_eq!(DnsMode::Off.as_str(), "off");
    assert_eq!(DnsMode::System.as_str(), "system");
    assert_eq!(DnsMode::Doh.as_str(), "doh");

    // Off — absent or explicitly the default — writes nothing.
    let plain = VmConfig::new("macos-tahoe");
    let raw = toml::to_string(&plain).expect("serialize vm config");
    assert!(!raw.contains("dns"), "{raw}");
    let mut explicit = VmConfig::new("macos-tahoe");
    explicit.set_dns_config(DnsConfig::off());
    assert_eq!(explicit.dns, None);
    let raw = toml::to_string(&explicit).expect("serialize vm config");
    assert!(!raw.contains("dns"), "{raw}");

    // DoH at the default endpoint: the table round-trips and the
    // endpoint is not serialized inside it.
    let mut config = VmConfig::new("macos-tahoe");
    config.dns = Some(DnsConfig {
        mode: DnsMode::Doh,
        endpoint: String::from(DEFAULT_DOH_ENDPOINT),
    });
    config.validate().expect("default DoH endpoint is valid");
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(raw.contains("[dns]"), "{raw}");
    assert!(raw.contains("mode = \"doh\""), "{raw}");
    assert!(!raw.contains("endpoint"), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);
    assert_eq!(effective_dns_config(&parsed).endpoint, DEFAULT_DOH_ENDPOINT);

    // A custom endpoint is stored and read back.
    let mut config = VmConfig::new("macos-tahoe");
    config.dns = Some(DnsConfig {
        mode: DnsMode::Doh,
        endpoint: String::from("https://dns.example.net:8443/query"),
    });
    config.validate().expect("custom DoH endpoint is valid");
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(
        raw.contains("endpoint = \"https://dns.example.net:8443/query\""),
        "{raw}"
    );
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);

    // System mode round-trips and never validates the endpoint.
    let mut config = VmConfig::new("macos-tahoe");
    config.dns = Some(DnsConfig {
        mode: DnsMode::System,
        endpoint: String::from("not a url at all"),
    });
    config.validate().expect("system mode ignores the endpoint");
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(raw.contains("mode = \"system\""), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);

    // Under DoH, http, userinfo, fragment and empty-host endpoints
    // are refused.
    for (endpoint, reason) in [
        (
            "http://dns.example.net/query",
            "expected an https:// endpoint",
        ),
        ("dns.example.net/query", "expected an https:// endpoint"),
        (
            "https://user@dns.example.net/query",
            "must not contain userinfo",
        ),
        (
            "https://user:pass@dns.example.net/query",
            "must not contain userinfo",
        ),
        (
            "https://dns.example.net/query#frag",
            "must not contain a fragment",
        ),
        ("https:///query", "host must not be empty"),
        ("https://", "host must not be empty"),
        ("https://:8443/query", "host must not be empty"),
        ("https://[]/query", "host must not be empty"),
        (
            "https://dns.example.net/qu ery",
            "must not contain whitespace or control characters",
        ),
        (
            "https://dns.example.net/qu\u{7}ery",
            "must not contain whitespace or control characters",
        ),
    ] {
        let mut bad = VmConfig::new("macos-tahoe");
        bad.dns = Some(DnsConfig {
            mode: DnsMode::Doh,
            endpoint: String::from(endpoint),
        });
        assert_invalid(bad.validate(), "dns.endpoint", reason);
    }

    // An IPv6-literal host is fine.
    let mut config = VmConfig::new("macos-tahoe");
    config.dns = Some(DnsConfig {
        mode: DnsMode::Doh,
        endpoint: String::from("https://[2001:db8::1]/query"),
    });
    config.validate().expect("IPv6 DoH host is valid");
}

/// Disk cache / extended-L2 preference / raw kind: absent from old
/// files and from a default VM's serialization (byte-for-byte), and
/// round-tripping when set; the raw kind and its device path must
/// name each other and the path must spell a device.
#[test]
fn vm_config_disk_cache_kind_and_raw_path_round_trip_and_validate() {
    use crate::contracts::{DiskCache, DiskKind, is_raw_device_path};

    // A `vm.toml` written before these fields existed reads defaults.
    let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
         [resolution]\nwidth = 1920\nheight = 1080\n";
    let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed.disk_cache, DiskCache::Default);
    assert!(!parsed.disk_extended_l2);
    assert_eq!(parsed.disk_kind, DiskKind::Image);
    assert_eq!(parsed.raw_disk_path, None);

    // Defaults write nothing at all.
    let plain = VmConfig::new("macos-tahoe");
    let raw = toml::to_string(&plain).expect("serialize vm config");
    for absent in [
        "disk_cache",
        "disk_extended_l2",
        "disk_kind",
        "raw_disk_path",
    ] {
        assert!(!raw.contains(absent), "{absent} leaked into {raw}");
    }

    // Spellings: stored, ctl and QEMU values agree with the contract.
    assert_eq!(DiskCache::Default.as_str(), "default");
    assert_eq!(DiskCache::Writeback.ctl_value(), "writeback");
    assert_eq!(DiskCache::None.qemu_value(), "none");
    assert_eq!(DiskCache::Unsafe.qemu_value(), "unsafe");
    assert_eq!(DiskCache::Default.qemu_value(), "writeback");
    assert_eq!(DiskKind::Raw.as_str(), "raw");

    // Non-default cache and the L2 preference round-trip.
    let mut config = VmConfig::new("macos-tahoe");
    config.disk_cache = DiskCache::None;
    config.disk_extended_l2 = true;
    config.validate().expect("cache/l2 config is valid");
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(raw.contains("disk_cache = \"none\""), "{raw}");
    assert!(raw.contains("disk_extended_l2 = true"), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);

    // Raw passthrough round-trips with its device path.
    let mut config = VmConfig::new("macos-tahoe");
    config.disk_kind = DiskKind::Raw;
    config.raw_disk_path = Some(String::from(r"\\.\PhysicalDrive2"));
    config.validate().expect("raw config is valid");
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(raw.contains("disk_kind = \"raw\""), "{raw}");
    assert!(raw.contains(r"PhysicalDrive2"), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);

    // The validate matrix: raw without a path, image with a path, and
    // a path that spells no device are all refused on raw_disk_path.
    let mut bad = VmConfig::new("macos-tahoe");
    bad.disk_kind = DiskKind::Raw;
    assert_invalid(
        bad.validate(),
        "raw_disk_path",
        "a raw disk needs its device path",
    );

    let mut bad = VmConfig::new("macos-tahoe");
    bad.raw_disk_path = Some(String::from(r"\\.\PhysicalDrive2"));
    assert_invalid(
        bad.validate(),
        "raw_disk_path",
        "a device path is only valid for a raw disk (disk_kind = \"raw\")",
    );

    for path in [r"C:\disks\disk.raw", "disk.qcow2", "", "  "] {
        let mut bad = VmConfig::new("macos-tahoe");
        bad.disk_kind = DiskKind::Raw;
        bad.raw_disk_path = Some(String::from(path));
        match bad.validate() {
            Err(ContractError::Invalid { field, .. }) => assert_eq!(field, "raw_disk_path"),
            other => panic!("expected Invalid raw_disk_path for {path:?}, got {other:?}"),
        }
    }

    // Device spellings the matcher accepts (both hosts, both separators).
    for path in [
        r"\\.\PhysicalDrive0",
        r"\\.\physicaldrive3",
        r"\\?\Volume{12345678-1234-1234-1234-1234567890ab}\",
        r"\\.\HarddiskVolume1",
        r"\\.\Harddisk0Partition2",
        r"\\?\Harddisk12Partition34",
        "//./PhysicalDrive1",
        "/dev/sdb",
        "/dev/nvme0n1p2",
        "/dev/disk/by-id/ata-example",
    ] {
        assert!(is_raw_device_path(path), "{path}");
    }
    for path in [
        r"C:\Users\me\disks\old.vmdk",
        "disk.qcow2",
        r"C:\PhysicalDrive0-backup\disk.raw",
        r"\\.\HarddiskPartition2",
        r"\\.\Harddisk0Partition",
        "/dev/",
        "/dev/sdb\u{7}",
        "",
    ] {
        assert!(!is_raw_device_path(path), "{path}");
    }
}

/// Guest networking: absent reads as NAT and a NAT default VM writes no
/// `[network]` table (byte-for-byte); bridge/off round-trip; bridge
/// without an uplink, forwards outside NAT and a malformed management
/// MAC are refused by validation.
#[test]
fn vm_config_network_round_trips_and_validates() {
    // A `vm.toml` written before the field existed reads as NAT.
    let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
         [resolution]\nwidth = 1920\nheight = 1080\n";
    let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed.network, None);
    assert_eq!(effective_network_config(&parsed), NetworkConfig::nat());
    assert_eq!(NetworkMode::Nat.as_str(), "nat");
    assert_eq!(NetworkMode::Bridge.as_str(), "bridge");
    assert_eq!(NetworkMode::Off.as_str(), "off");

    // The default VM serializes with no network table at all, and the
    // setter collapses the NAT default back to absent.
    let plain = VmConfig::new("macos-tahoe");
    assert_eq!(plain.network, None);
    let raw = toml::to_string(&plain).expect("serialize vm config");
    assert!(!raw.contains("[network]"), "{raw}");
    let mut config = VmConfig::new("macos-tahoe");
    config.set_network_config(NetworkConfig::nat());
    assert_eq!(config.network, None);

    // A bridge config round-trips under its table.
    let mut config = VmConfig::new("macos-tahoe");
    config.set_network_config(NetworkConfig {
        mode: NetworkMode::Bridge,
        uplink_guid: Some(String::from("{12345678-9abc-def0-1122-334455667788}")),
        uplink_name: Some(String::from("Ethernet")),
        mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
    });
    config.validate().expect("bridge config is valid");
    let raw = toml::to_string(&config).expect("serialize vm config");
    assert!(raw.contains("[network]"), "{raw}");
    assert!(raw.contains("mode = \"bridge\""), "{raw}");
    assert!(raw.contains("uplink_guid"), "{raw}");
    assert!(raw.contains("mgmt_mac = \"52:54:00:aa:bb:cc\""), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert_eq!(parsed, config);
    assert_eq!(effective_network_config(&parsed).mode, NetworkMode::Bridge);

    // Off needs no uplink and may still carry a management MAC.
    let mut off = VmConfig::new("macos-tahoe");
    off.set_network_config(NetworkConfig {
        mode: NetworkMode::Off,
        uplink_guid: None,
        uplink_name: None,
        mgmt_mac: Some(String::from("52:54:00:aa:bb:cc")),
    });
    off.validate().expect("off config is valid");

    // Bridge without an uplink (or with a blank one) is refused.
    for guid in [None, Some(String::new()), Some(String::from("  "))] {
        let mut bad = VmConfig::new("macos-tahoe");
        bad.set_network_config(NetworkConfig {
            mode: NetworkMode::Bridge,
            uplink_guid: guid,
            uplink_name: None,
            mgmt_mac: None,
        });
        assert_invalid(
            bad.validate(),
            "network.uplink_guid",
            "bridge mode needs an uplink adapter GUID",
        );
    }

    // Forwards exist only under NAT: bridge and off refuse them.
    for mode in [NetworkMode::Bridge, NetworkMode::Off] {
        let mut bad = VmConfig::new("macos-tahoe");
        bad.set_network_config(NetworkConfig {
            mode,
            uplink_guid: Some(String::from("{12345678-9abc-def0-1122-334455667788}")),
            uplink_name: None,
            mgmt_mac: None,
        });
        bad.forwards = vec![GuestForward::ssh_loopback()];
        assert_invalid(
            bad.validate(),
            "forwards",
            "forwards require NAT user networking (network.mode = \"nat\")",
        );
    }

    // A malformed management MAC is refused wherever it sits.
    let mut bad = VmConfig::new("macos-tahoe");
    bad.set_network_config(NetworkConfig {
        mode: NetworkMode::Off,
        uplink_guid: None,
        uplink_name: None,
        mgmt_mac: Some(String::from("52:54:00:aa:bb")),
    });
    assert_invalid(
        bad.validate(),
        "network.mgmt_mac",
        "expected six hex byte pairs",
    );

    // Unknown keys inside `[network]` are refused (deny_unknown_fields).
    let raw_bad = format!("{raw}\n[bogus]\nx = 1\n");
    assert!(parse_toml::<VmConfig>(&raw_bad, Path::new("vm.toml")).is_err());
    let raw_bad_net = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\
         [resolution]\nwidth = 1920\nheight = 1080\n[network]\nmode = \"bridge\"\nnope = 1\n";
    assert!(parse_toml::<VmConfig>(raw_bad_net, Path::new("vm.toml")).is_err());
}

/// `WIDTHxHEIGHT` text parses in either `x` case with surrounding
/// whitespace, formats back canonically, and round-trips; malformed text and
/// zero sides carry distinct typed errors.
#[test]
fn resolution_parses_formats_and_round_trips() {
    use crate::contracts::{Resolution, ResolutionParseError};

    for (text, expected) in [
        ("1920x1080", (1920, 1080)),
        ("1920X1080", (1920, 1080)),
        (" 2560 x 1440 ", (2560, 1440)),
        ("640x480", (640, 480)),
    ] {
        let parsed: Resolution = text.parse().expect(text);
        assert_eq!((parsed.width, parsed.height), expected, "{text}");
        assert_eq!(parsed.to_string(), format!("{}x{}", expected.0, expected.1));
        assert_eq!(parsed.to_string().parse::<Resolution>(), Ok(parsed));
    }

    for (text, expected) in [
        ("", ResolutionParseError::Format),
        ("1920", ResolutionParseError::Format),
        ("x1080", ResolutionParseError::Format),
        ("1920x", ResolutionParseError::Format),
        ("ax1080", ResolutionParseError::Format),
        ("-1920x1080", ResolutionParseError::Format),
        ("1920x1080x1", ResolutionParseError::Format),
        ("0x1080", ResolutionParseError::Zero),
        ("1920x0", ResolutionParseError::Zero),
        ("0x0", ResolutionParseError::Zero),
    ] {
        assert_eq!(text.parse::<Resolution>(), Err(expected), "{text:?}");
    }
}

/// The wire spellings the ctl tool and the bridge understand are the
/// stored words, pinned variant by variant.
#[test]
fn disk_bus_and_clip_kind_spell_their_wire_values() {
    use crate::contracts::{ClipKind, DiskBus};

    assert_eq!(DiskBus::Nvme.ctl_value(), "nvme");
    assert_eq!(DiskBus::SataLegacy.ctl_value(), "ahci");
    assert_eq!(ClipKind::Text.as_str(), "text");
    assert_eq!(ClipKind::Files.as_str(), "files");
    assert_eq!(ClipKind::Image.as_str(), "image");
}

/// Clipboard caps, their accepted ranges and the default test are the
/// documented numbers, and each limit field skips only its own default.
#[test]
fn clipboard_limits_defaults_ranges_and_skips_are_exact() {
    use crate::contracts::{
        CLIPBOARD_FILES_BYTES_RANGE, CLIPBOARD_IMAGE_BYTES_RANGE, CLIPBOARD_TEXT_BYTES_RANGE,
        ClipboardLimits, DEFAULT_CLIPBOARD_FILES_BYTES, DEFAULT_CLIPBOARD_IMAGE_BYTES,
        DEFAULT_CLIPBOARD_TEXT_BYTES,
    };

    assert_eq!(DEFAULT_CLIPBOARD_TEXT_BYTES, 1024 * 1024);
    assert_eq!(DEFAULT_CLIPBOARD_IMAGE_BYTES, 16 * 1024 * 1024);
    assert_eq!(DEFAULT_CLIPBOARD_FILES_BYTES, 128 * 1024 * 1024);
    assert_eq!(CLIPBOARD_TEXT_BYTES_RANGE, 1024..=16 * 1024 * 1024);
    assert_eq!(CLIPBOARD_IMAGE_BYTES_RANGE, 1024 * 1024..=64 * 1024 * 1024);
    assert_eq!(CLIPBOARD_FILES_BYTES_RANGE, 1024 * 1024..=512 * 1024 * 1024);
    assert!(ClipboardLimits::default().is_default());
    let custom = ClipboardLimits {
        max_files_bytes: 1024,
        ..ClipboardLimits::default()
    };
    assert!(!custom.is_default());

    let raw = toml::to_string(&ClipboardLimits::default()).expect("serialize defaults");
    for field in ["max_text_bytes", "max_image_bytes", "max_files_bytes"] {
        assert!(!raw.contains(field), "{field} leaked into {raw}");
    }
    let limits = ClipboardLimits {
        max_image_bytes: 2 * 1024 * 1024,
        ..ClipboardLimits::default()
    };
    let raw = toml::to_string(&limits).expect("serialize image limit");
    assert!(raw.contains("max_image_bytes = 2097152"), "{raw}");
    assert!(!raw.contains("max_files_bytes"), "{raw}");
    let limits = ClipboardLimits {
        max_files_bytes: 3 * 1024 * 1024,
        ..ClipboardLimits::default()
    };
    let raw = toml::to_string(&limits).expect("serialize files limit");
    assert!(raw.contains("max_files_bytes = 3145728"), "{raw}");
    assert!(!raw.contains("max_image_bytes"), "{raw}");
}

/// A USB device's canonical identity lowercases both ids, and validation
/// refuses a short or non-hex vid or pid on either side.
#[test]
fn usb_device_identity_and_validation() {
    use crate::contracts::{UsbDevice, Validate};

    let device = UsbDevice {
        vid: String::from("ABCD"),
        pid: String::from("EF01"),
    };
    assert_eq!(device.canonical_id(), "abcd:ef01");
    device.validate().expect("four hex digits validate");
    for bad in [
        UsbDevice {
            vid: String::from("ABC"),
            ..device.clone()
        },
        UsbDevice {
            vid: String::from("12xz"),
            ..device.clone()
        },
        UsbDevice {
            pid: String::from("12345"),
            ..device.clone()
        },
        UsbDevice {
            pid: String::new(),
            ..device
        },
    ] {
        assert!(bad.validate().is_err(), "{bad:?}");
    }
}

/// Any single kind switched on is enough for the any-direction answers,
/// in each permitted direction and under no other.
#[test]
fn clipboard_policy_any_direction_follows_each_single_kind() {
    use crate::contracts::{ClipKind, ClipboardDirection, ClipboardPolicy};

    for kind in [ClipKind::Text, ClipKind::Files, ClipKind::Image] {
        let policy = ClipboardPolicy {
            sync_text: kind == ClipKind::Text,
            sync_files: kind == ClipKind::Files,
            sync_images: kind == ClipKind::Image,
            ..ClipboardPolicy::default()
        };
        assert!(policy.allows_any_host_to_guest(), "{kind:?}");
        assert!(policy.allows_any_guest_to_host(), "{kind:?}");
    }
    let mut policy = ClipboardPolicy::from_legacy_files_enabled(true);
    policy.direction = ClipboardDirection::HostToGuest;
    assert!(policy.allows_any_host_to_guest());
    assert!(!policy.allows_any_guest_to_host());
    policy.direction = ClipboardDirection::GuestToHost;
    assert!(!policy.allows_any_host_to_guest());
    assert!(policy.allows_any_guest_to_host());
    policy.direction = ClipboardDirection::Bidirectional;
    policy.enabled = false;
    assert!(!policy.allows_any_host_to_guest());
    assert!(!policy.allows_any_guest_to_host());
    let policy = ClipboardPolicy {
        sync_text: false,
        ..ClipboardPolicy::default()
    };
    assert!(!policy.allows_any_host_to_guest());
    assert!(!policy.allows_any_guest_to_host());
}

/// Bridge mode without a usable uplink GUID needs one; every other
/// combination does not.
#[test]
fn network_needs_uplink_only_for_bridge_without_a_guid() {
    let needs = |mode, guid: Option<&str>| {
        NetworkConfig {
            mode,
            uplink_guid: guid.map(str::to_owned),
            uplink_name: None,
            mgmt_mac: None,
        }
        .needs_uplink()
    };
    assert!(!needs(NetworkMode::Nat, None));
    assert!(!needs(NetworkMode::Nat, Some("{1234}")));
    assert!(!needs(NetworkMode::Off, None));
    assert!(!needs(NetworkMode::Bridge, Some("{1234}")));
    assert!(needs(NetworkMode::Bridge, None));
    assert!(needs(NetworkMode::Bridge, Some("")));
    assert!(needs(NetworkMode::Bridge, Some("  ")));
}

/// The stored uplink guid and name are single-line texts of at most 255
/// bytes: blank, overlong, spaced and control-carrying values are
/// refused under either field name, and the 255-byte edge passes.
#[test]
fn network_validate_rejects_blank_long_and_whitespace_uplink_text() {
    fn config(guid: Option<String>, name: Option<String>) -> NetworkConfig {
        NetworkConfig {
            mode: NetworkMode::Nat,
            uplink_guid: guid,
            uplink_name: name,
            mgmt_mac: None,
        }
    }

    let too_long = "a".repeat(256);
    for bad in [
        String::new(),
        String::from("  "),
        too_long.clone(),
        String::from("Ether net"),
        String::from("Ether\u{7}net"),
    ] {
        assert_invalid(
            config(None, Some(bad.clone())).validate(),
            "network.uplink_name",
            "must be a single-line name or omitted",
        );
        assert_invalid(
            config(Some(bad), None).validate(),
            "network.uplink_guid",
            "must be a single-line name or omitted",
        );
    }
    config(
        Some(String::from("{12345678-9abc-def0-1122-334455667788}")),
        Some("a".repeat(255)),
    )
    .validate()
    .expect("255-byte name and a guid validate");
}

/// A stored target display name is a single-line text of at most 255
/// bytes and no control characters.
#[test]
fn vm_config_rejects_bad_target_display_names() {
    let mut config = VmConfig::new("macos-tahoe");
    for bad in [
        String::new(),
        String::from("   "),
        "a".repeat(256),
        String::from("disp\u{7}lay"),
    ] {
        config.target_display = Some(bad.clone());
        assert_invalid(
            config.validate(),
            "target_display",
            "must be a display name or omitted",
        );
    }
    config.target_display = Some("a".repeat(255));
    config.validate().expect("255-byte display name is valid");
}

/// Provision appearance names parse case-insensitively, padding aside.
#[test]
fn provision_appearance_names_parse() {
    use crate::contracts::ProvisionAppearance;

    for (spelling, expected) in [
        ("auto", ProvisionAppearance::Auto),
        ("Light", ProvisionAppearance::Light),
        (" dark ", ProvisionAppearance::Dark),
    ] {
        assert_eq!(
            ProvisionAppearance::from_name(spelling).expect("appearance name"),
            expected,
            "{spelling:?}"
        );
    }
    assert!(matches!(
        ProvisionAppearance::from_name("sepia"),
        Err(ContractError::UnknownVariant {
            field: "provision.appearance",
            ..
        })
    ));
}

/// The dslocal account shape: a lowercase letter, then up to 31 more
/// lowercase letters, digits, underscores or hyphens (32 bytes total).
#[test]
fn provision_account_names_follow_the_dslocal_shape() {
    use crate::contracts::{ProvisionAppearance, ProvisionState, StoredProvision};

    fn provision(account_name: &str) -> StoredProvision {
        StoredProvision {
            full_name: String::from("Reims Test User"),
            account_name: account_name.to_owned(),
            appearance: ProvisionAppearance::Auto,
            sla_accepted: true,
            state: ProvisionState::Staged,
        }
    }

    for valid in [
        "a",
        "ab",
        "a1",
        "a_b",
        "a-b",
        "a_b-c9",
        "a1234567890123456789012345678901",
    ] {
        provision(valid)
            .validate()
            .unwrap_or_else(|error| panic!("{valid:?} should validate: {error}"));
    }
    assert_eq!("a1234567890123456789012345678901".len(), 32);
    for invalid in [
        "",
        "1abc",
        "Abc",
        "_abc",
        "-abc",
        "a12345678901234567890123456789012",
        "aB",
        "a b",
        "a.b",
        "a@b",
        "a/b",
    ] {
        assert_invalid(
            provision(invalid).validate(),
            "provision.account_name",
            "expected ^[a-z][a-z0-9_-]{0,31}$",
        );
    }
}

/// SMBIOS identity and the cached host profile refuse each missing or
/// malformed required field on its own.
#[test]
fn smbios_and_host_profile_validate_each_required_field() {
    use crate::contracts::{CpuVendor, HostOs, HostProfile, SmbiosConfig, VmBackend};

    let smbios = SmbiosConfig {
        serial: String::from("SERIAL"),
        board_id: String::from("BOARD"),
        ..SmbiosConfig::new()
    };
    smbios.validate().expect("complete smbios identity");
    for empty in ["model", "serial", "board_id"] {
        let mut bad = smbios.clone();
        match empty {
            "model" => bad.model = String::new(),
            "serial" => bad.serial = String::new(),
            _ => bad.board_id = String::new(),
        }
        assert_invalid(
            bad.validate(),
            "smbios",
            &format!("{empty} must be one line of 1..=255 bytes without control characters"),
        );
    }
    // One predicate for every identity string: a newline (or any control
    // character) and an over-long value are refused, not just emptiness.
    for malformed in [
        String::from("iMac\n20,1"),
        String::from("SER\tIAL"),
        String::from("BOARD\u{7}"),
        "X".repeat(256),
    ] {
        let mut bad = smbios.clone();
        bad.model = malformed;
        assert_invalid(
            bad.validate(),
            "smbios",
            "model must be one line of 1..=255 bytes without control characters",
        );
    }
    let mut longest = smbios.clone();
    longest.serial = "S".repeat(255);
    longest.validate().expect("255 bytes is the SMBIOS limit");

    let profile = HostProfile {
        schema_version: crate::contracts::HOST_PROFILE_SCHEMA_VERSION,
        fingerprint: String::from("host-1"),
        os: HostOs::Linux,
        cpu_vendor: CpuVendor::Intel,
        backend: VmBackend::KVM,
        gpu_vid: String::from("10de"),
        gpu_did: String::from("1f95"),
        decoder: String::from("nvdec"),
        probe_done: true,
    };
    profile.validate().expect("complete host profile");
    let mut bad = profile.clone();
    bad.gpu_vid = String::from("10d");
    assert_invalid(
        bad.validate(),
        "gpu_vid",
        "GPU identifiers must be four hex digits",
    );
    let mut bad = profile;
    bad.gpu_did = String::from("zzzz");
    assert_invalid(
        bad.validate(),
        "gpu_vid",
        "GPU identifiers must be four hex digits",
    );
}

/// The stored raw device path reaches QEMU verbatim, so a value the
/// matcher would accept only after trimming is refused: `" /dev/sdb "`
/// must not validate as `/dev/sdb`.
#[test]
fn raw_disk_path_with_surrounding_whitespace_is_rejected() {
    use crate::contracts::DiskKind;

    let mut config = VmConfig::new("macos-tahoe");
    config.disk_kind = DiskKind::Raw;
    config.raw_disk_path = Some(String::from("/dev/sdb"));
    config.validate().expect("a plain device path is valid");

    for padded in [" /dev/sdb", "/dev/sdb ", " /dev/sdb ", "\t/dev/sdb"] {
        let mut bad = config.clone();
        bad.raw_disk_path = Some(String::from(padded));
        assert_invalid(
            bad.validate(),
            "raw_disk_path",
            "must not have surrounding whitespace",
        );
    }
}

/// The bridge posts the stored DoH endpoint string, not a trimmed copy:
/// surrounding whitespace must be refused instead of validated away.
#[test]
fn doh_endpoint_with_surrounding_whitespace_is_rejected() {
    use crate::contracts::{DnsConfig, DnsMode};

    for padded in [
        " https://dns.example.net/query",
        "https://dns.example.net/query ",
        "\thttps://dns.example.net/query",
    ] {
        let mut bad = VmConfig::new("macos-tahoe");
        bad.dns = Some(DnsConfig {
            mode: DnsMode::Doh,
            endpoint: String::from(padded),
        });
        assert_invalid(
            bad.validate(),
            "dns.endpoint",
            "must not have surrounding whitespace",
        );
    }
    // Outside DoH the endpoint is inert, so a leftover padded text stays
    // loadable (the existing per-mode contract).
    let mut system = VmConfig::new("macos-tahoe");
    system.dns = Some(DnsConfig {
        mode: DnsMode::System,
        endpoint: String::from(" https://dns.example.net/query "),
    });
    system.validate().expect("system mode ignores the endpoint");
}

/// An auto-detected display size outside the stored resolution's named
/// ranges falls back to the stored one instead of reaching the guest.
#[test]
fn auto_resolution_outside_the_named_ranges_falls_back_to_stored() {
    use crate::contracts::{RESOLUTION_HEIGHT_RANGE, RESOLUTION_WIDTH_RANGE, effective_resolution};

    let mut config = VmConfig::new("macos-tahoe");
    config.auto_resolution = true;
    for auto in [
        (RESOLUTION_WIDTH_RANGE.start() - 1, 1080),
        (RESOLUTION_WIDTH_RANGE.end() + 1, 1080),
        (1920, RESOLUTION_HEIGHT_RANGE.start() - 1),
        (1920, RESOLUTION_HEIGHT_RANGE.end() + 1),
    ] {
        assert_eq!(
            effective_resolution(&config, Some(auto)),
            config.resolution,
            "{auto:?} is not a valid display size"
        );
    }
    // The range edges themselves are valid display sizes.
    assert_eq!(
        effective_resolution(
            &config,
            Some((
                *RESOLUTION_WIDTH_RANGE.start(),
                *RESOLUTION_HEIGHT_RANGE.start()
            ))
        ),
        Resolution {
            width: *RESOLUTION_WIDTH_RANGE.start(),
            height: *RESOLUTION_HEIGHT_RANGE.start(),
        }
    );
}

proptest! {
    /// Every non-zero `u32` pair round-trips through the `WxH` spelling.
    #[cfg_attr(miri, ignore = "proptest resolves the source path against the cwd for failure persistence, and Miri isolation has no cwd")]
    #[test]
    fn resolution_text_round_trips_every_size(
        width in 1u32..=u32::MAX,
        height in 1u32..=u32::MAX,
    ) {
        use crate::contracts::Resolution;

        let resolution = Resolution { width, height };
        let text = resolution.to_string();
        prop_assert_eq!(text.parse::<Resolution>(), Ok(resolution), "{}", text);
    }
}
