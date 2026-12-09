//! Versioned on-disk contracts shared by the launcher and the engine manager.
//!
//! # Quick start
//!
//! ```no_run
//! use reims_core::contracts::{load_toml, Settings};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let settings: Settings = load_toml(std::path::Path::new("settings.toml"))?;
//! println!("engine channel: {}", settings.channel);
//! # Ok(())
//! # }
//! ```

use std::ops::RangeInclusive;

pub mod engine;
pub mod io;
pub mod settings;
pub mod signatures;
pub mod vm;

pub use engine::{Channel, EngineIndex, EngineManifest, EngineRelease, HostOs};
pub use io::{
    ContractError, IoError, PNG_SIGNATURE, Validate, is_mac_address, is_safe_name, is_sha256,
    load_json, load_toml, parse_json, parse_toml,
};
pub use settings::Settings;
pub use signatures::{CrashSignature, Severity, SignatureCatalog};
pub use vm::{
    CpuVendor, DiskBus, ForwardBind, ForwardProtocol, GraphicsMode, GuestForward, HiDpi,
    HostProfile, KeyBinding, KeymapConfig, KeymapPreset, ModTarget, Resolution, SharedFolder,
    SmbiosConfig, UsbDevice, VmBackend, VmConfig, effective_resolution,
};

#[cfg(test)]
pub(crate) use io::is_safe_relative_path;

/// Schema version of `manifest.json`.
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;
/// Schema version of `index.json`.
pub const INDEX_SCHEMA_VERSION: u32 = 1;
/// Schema version of `settings.toml`.
pub const SETTINGS_SCHEMA_VERSION: u32 = 1;
/// Schema version of `vm.toml`.
pub const VM_SCHEMA_VERSION: u32 = 1;
/// Schema version of `smbios.toml`.
pub const SMBIOS_SCHEMA_VERSION: u32 = 1;
/// Schema version of `host_profiles/<fingerprint>.toml`.
pub const HOST_PROFILE_SCHEMA_VERSION: u32 = 1;
/// Schema version of `signatures.json`.
pub const SIGNATURES_SCHEMA_VERSION: u32 = 1;

/// Guest RAM range accepted in `vm.toml`, in MiB.
pub const RAM_MIB_RANGE: RangeInclusive<u64> = 2048..=262_144;
/// vCPU range accepted in `vm.toml`.
pub const VCPU_RANGE: RangeInclusive<u32> = 1..=64;
/// Display width range accepted in `vm.toml`, in pixels.
pub const RESOLUTION_WIDTH_RANGE: RangeInclusive<u32> = 640..=7680;
/// Display height range accepted in `vm.toml`, in pixels.
pub const RESOLUTION_HEIGHT_RANGE: RangeInclusive<u32> = 480..=4320;
/// `OpenCore` `ScanPolicy` used while macOS installs.
pub const SCAN_POLICY_INSTALL: u32 = 983_811;
/// `OpenCore` `ScanPolicy` used after installation.
pub const SCAN_POLICY_RUNTIME: u32 = 983_299;
/// Default guest RAM for a new VM, in MiB.
pub const DEFAULT_RAM_MIB: u32 = 8192;
/// Default vCPU count for a new VM.
pub const DEFAULT_VCPUS: u32 = 4;
/// Address QEMU user networking (SLIRP) gives the host, as seen from the guest.
pub const SLIRP_GATEWAY: &str = "10.0.2.2";

#[cfg(test)]
mod tests {
    use crate::contracts::CrashSignature;
    use crate::contracts::ForwardBind;
    use crate::contracts::ForwardProtocol;
    use crate::contracts::GraphicsMode;
    use crate::contracts::GuestForward;
    use crate::contracts::INDEX_SCHEMA_VERSION;
    use crate::contracts::MANIFEST_SCHEMA_VERSION;
    use crate::contracts::RAM_MIB_RANGE;
    use crate::contracts::RESOLUTION_HEIGHT_RANGE;
    use crate::contracts::RESOLUTION_WIDTH_RANGE;
    use crate::contracts::Resolution;
    use crate::contracts::SCAN_POLICY_RUNTIME;
    use crate::contracts::SIGNATURES_SCHEMA_VERSION;
    use crate::contracts::Severity;
    use crate::contracts::VCPU_RANGE;
    use crate::contracts::Validate;
    use crate::contracts::is_mac_address;
    use crate::contracts::is_safe_name;
    use crate::contracts::is_safe_relative_path;
    use crate::prelude::Channel;
    use crate::prelude::ContractError;
    use crate::prelude::EngineIndex;
    use crate::prelude::EngineManifest;
    use crate::prelude::EngineRelease;
    use crate::prelude::HostOs;
    use crate::prelude::Settings;
    use crate::prelude::SignatureCatalog;
    use crate::prelude::VmConfig;
    use crate::prelude::is_sha256;
    use crate::prelude::parse_json;
    use crate::prelude::parse_toml;
    use std::collections::BTreeMap;
    use std::path::Path;

    use proptest::prelude::*;

    fn sha(letter: char) -> String {
        letter.to_string().repeat(64)
    }

    #[test]
    fn settings_defaults_follow_the_host() {
        assert_eq!(Settings::for_host(HostOs::Windows).channel, Channel::Master);
        assert_eq!(Settings::for_host(HostOs::Linux).channel, Channel::Master);
    }

    #[test]
    fn settings_rejects_zero_ports() {
        let mut settings = Settings::for_host(HostOs::Windows);
        settings.validate().expect("default ports are valid");

        settings.bridge_port = 0;
        assert_invalid(settings.validate(), "bridge_port", "must not be 0");

        settings.bridge_port = 8080;
        settings.qmp_port = 0;
        assert_invalid(settings.validate(), "qmp_port", "must not be 0");

        settings.qmp_port = 4444;
        settings.validate().expect("non-zero ports are valid");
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

    #[test]
    fn catalog_round_trips_through_json() {
        let catalog = SignatureCatalog {
            schema_version: SIGNATURES_SCHEMA_VERSION,
            signatures: vec![CrashSignature {
                id: String::from("device_lost"),
                pattern: String::from("VK_DEVICE_LOST"),
                advice: String::from("Check the GPU driver."),
                severity: Severity::Critical,
            }],
        };
        let raw = serde_json::to_string(&catalog).expect("serialize catalog");
        let parsed: SignatureCatalog =
            parse_json(&raw, Path::new("signatures.json")).expect("parse catalog");
        assert_eq!(parsed, catalog);
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let raw = r#"{"schema_version":1,"channel":"master","bridge_port":8080,"qmp_port":4444,"extra":true}"#;
        let result: Result<Settings, _> = serde_json::from_str(raw);
        assert!(result.is_err());
    }

    #[test]
    fn manifest_rejects_unsafe_rom_name() {
        let mut manifest = fixture_manifest();
        manifest.rom_filename = String::from("../escape.rom");
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn manifest_requires_paired_va_api_fields() {
        let mut manifest = fixture_manifest();
        manifest.va_driver_name = Some(String::from("nvidia"));
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn index_rejects_duplicate_engine_ids() {
        let release = EngineRelease {
            engine_id: String::from("linux64-master-abc"),
            os: HostOs::Linux,
            channel: Channel::Master,
            abi_version: 1,
            archive_sha256: sha('a'),
            archive_size: 1,
            url: String::from("https://example.invalid/engine.tar.zst"),
            supported_macos_range: String::from("26.4+"),
            changelog: None,
            built_at: None,
            source_revision: None,
            qemu_revision: None,
        };
        let index = EngineIndex {
            schema_version: INDEX_SCHEMA_VERSION,
            engines: vec![release.clone(), release],
        };
        assert!(index.validate().is_err());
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

    #[test]
    fn catalog_rejects_invalid_regex() {
        let catalog = SignatureCatalog {
            schema_version: SIGNATURES_SCHEMA_VERSION,
            signatures: vec![CrashSignature {
                id: String::from("broken"),
                pattern: String::from("("),
                advice: String::from("unused"),
                severity: Severity::Info,
            }],
        };
        assert!(catalog.validate().is_err());
    }

    #[test]
    fn require_reports_the_field_and_reason() {
        ContractError::require(true, "port", "unused").expect("true passes");
        match ContractError::require(false, "port", "must not be 0") {
            Err(ContractError::Invalid { field, reason }) => {
                assert_eq!(field, "port");
                assert_eq!(reason, "must not be 0");
            }
            other => panic!("expected an Invalid error, got {other:?}"),
        }
    }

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
    fn require_name_accepts_safe_components() {
        let longest = "a".repeat(255);
        for name in ["a", "macos-tahoe", "ReimsGraphics.rom", "ВМ-1", &longest] {
            ContractError::require_name("engine_id", name, "unsafe folder name")
                .unwrap_or_else(|error| panic!("{name:?} should be safe: {error}"));
        }
    }

    #[test]
    fn require_name_rejects_unsafe_components_and_reports_the_field() {
        let too_long = "a".repeat(256);
        let long_unicode = "я".repeat(128);
        for name in [
            "",
            ".",
            "..",
            ".hidden",
            "../escape",
            "a/b",
            "a\\b",
            "a\0b",
            "bell\u{7}",
            "new\nline",
            too_long.as_str(),
            long_unicode.as_str(),
        ] {
            assert_invalid(
                ContractError::require_name("rom_filename", name, "unsafe folder name"),
                "rom_filename",
                "unsafe folder name",
            );
        }
    }

    #[test]
    fn require_port_accepts_every_non_zero_port() {
        for port in [1_u16, 80, 8080, u16::MAX] {
            ContractError::require_port("bridge_port", port).expect("non-zero port is valid");
        }
    }

    #[test]
    fn require_port_rejects_zero_and_reports_the_field() {
        assert_invalid(
            ContractError::require_port("qmp_port", 0),
            "qmp_port",
            "must not be 0",
        );
    }

    #[test]
    fn require_sha256_accepts_lowercase_and_uppercase_digests() {
        for digest in [sha('a'), sha('0'), sha('f'), sha('A'), sha('F')] {
            ContractError::require_sha256("archive_sha256", &digest, "must be a SHA256 digest")
                .unwrap_or_else(|error| panic!("{digest} should be a digest: {error}"));
        }
    }

    #[test]
    fn require_sha256_rejects_malformed_digests_and_reports_the_field() {
        let short = "a".repeat(63);
        let long = "a".repeat(65);
        let non_hex = format!("{}g", "a".repeat(63));
        let all_non_hex = "x".repeat(64);
        for digest in [
            "",
            short.as_str(),
            long.as_str(),
            non_hex.as_str(),
            all_non_hex.as_str(),
        ] {
            assert_invalid(
                ContractError::require_sha256("archive_sha256", digest, "must be a SHA256 digest"),
                "archive_sha256",
                "must be a SHA256 digest",
            );
        }
    }

    #[test]
    fn require_sha256_keeps_the_reason_of_the_call_site() {
        let path = "firmware/OVMF_CODE.fd";
        assert_invalid(
            ContractError::require_sha256(
                "files",
                "not-a-digest",
                format!("{path} has no SHA256 digest"),
            ),
            "files",
            "firmware/OVMF_CODE.fd has no SHA256 digest",
        );
    }

    #[test]
    fn safe_names_accept_ordinary_components() {
        let longest = "a".repeat(255);
        for name in [
            "a",
            "macos-tahoe",
            "ReimsGraphics.rom",
            "ВМ-1",
            "name.with.dots",
            longest.as_str(),
        ] {
            assert!(is_safe_name(name), "{name:?} should be safe");
        }
    }

    #[test]
    fn safe_names_reject_dangerous_components() {
        let too_long = "a".repeat(256);
        let long_unicode = "я".repeat(128);
        for name in [
            "",
            ".",
            "..",
            ".hidden",
            "../escape",
            "a/b",
            "a\\b",
            "a\0b",
            "bell\u{7}",
            "new\nline",
            too_long.as_str(),
            long_unicode.as_str(),
        ] {
            assert!(!is_safe_name(name), "{name:?} should be unsafe");
        }
    }

    #[test]
    fn manifest_accepts_a_case_insensitive_rom_extension() {
        let mut manifest = fixture_manifest();
        manifest.rom_filename = String::from("ReimsGraphics.ROM");
        manifest.validate().expect("uppercase extension");
        manifest.rom_filename = String::from("ReimsGraphics.rom.exe");
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn enumeration_parsing_uses_contract_errors() {
        assert_eq!("windows".parse::<HostOs>().expect("host"), HostOs::Windows);
        assert_eq!("linux".parse::<HostOs>().expect("host"), HostOs::Linux);
        assert_eq!(
            "patched".parse::<Channel>().expect("channel"),
            Channel::Patched
        );
        assert!(matches!(
            "macos".parse::<HostOs>(),
            Err(ContractError::UnknownVariant { field: "os", .. })
        ));
        assert!(matches!(
            "nightly".parse::<Channel>(),
            Err(ContractError::UnknownVariant {
                field: "channel",
                ..
            })
        ));
    }

    fn fixture_manifest() -> EngineManifest {
        EngineManifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            abi_version: 1,
            engine_id: String::from("linux64-master-abc"),
            os: HostOs::Linux,
            channel: Channel::Master,
            source_revision: String::from("abc"),
            qemu_revision: String::from("def"),
            rom_filename: String::from("ReimsGraphics.rom"),
            video_prop_name: Some(String::from("disable-video")),
            ovmf_code_size: 2_097_152,
            supported_macos_range: String::from("26.4+"),
            va_driver_name: None,
            va_drivers_relpath: None,
            files: BTreeMap::new(),
            guest_kexts: Vec::new(),
            capabilities: Vec::new(),
        }
    }

    #[test]
    fn manifest_capabilities_are_optional_and_validated() {
        let mut manifest = fixture_manifest();
        manifest.validate().expect("no capabilities is valid");
        manifest.capabilities = vec![String::from("vm-suspend")];
        manifest.validate().expect("vm-suspend is valid");
        let raw = serde_json::to_string(&manifest).expect("serialize");
        assert!(raw.contains("\"vm-suspend\""), "{raw}");
        let parsed: EngineManifest = serde_json::from_str(&raw).expect("parse");
        assert_eq!(parsed.capabilities, vec![String::from("vm-suspend")]);

        manifest.capabilities = vec![String::from("Not A Capability!")];
        assert!(manifest.validate().is_err());
    }

    proptest! {
        #[test]
        fn sha256_validator_accepts_hex_strings(value in "[0-9a-f]{64}") {
            prop_assert!(is_sha256(&value));
        }

        #[test]
        fn mac_addresses_round_trip(bytes in prop::array::uniform6(any::<u8>())) {
            let text = format!(
                "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
            );
            prop_assert!(is_mac_address(&text));
        }

        #[test]
        fn safe_names_are_single_normal_components(value in "[A-Za-z0-9_-]{1,255}") {
            prop_assert!(is_safe_name(&value));
            prop_assert!(value.len() <= 255);
            prop_assert!(value != "." && value != "..");
            prop_assert!(!value.starts_with('.'));
            prop_assert!(!value.chars().any(|c| matches!(c, '/' | '\\' | '\0')));
            prop_assert!(!value.chars().any(char::is_control));
            let components: Vec<_> = Path::new(&value).components().collect();
            prop_assert_eq!(components.len(), 1);
            prop_assert!(matches!(components[0], std::path::Component::Normal(_)));
            prop_assert!(!Path::new(&value).is_absolute());
        }

        #[test]
        fn safe_names_never_pass_separators_or_hidden_prefixes(
            body in ".*",
            separator in prop::sample::select(vec!['/', '\\', '\0', '\u{7}', '\n']),
        ) {
            let embedded = format!("a{body}{separator}b");
            prop_assert!(!is_safe_name(&embedded));
            let hidden = format!(".{body}");
            prop_assert!(!is_safe_name(&hidden));
        }

        #[test]
        fn safe_names_and_paths_property(body in ".*") {
            for value in ["", ".", "..", "./x", "a/../b", "a//b", "/x", "\\x", "C:\\x"] {
                prop_assert!(!is_safe_name(value));
                prop_assert!(!is_safe_relative_path(value));
            }
            for separator in ['/', '\\', '\0'] {
                let name = format!("a{body}{separator}b");
                prop_assert!(!is_safe_name(&name));
            }
            let nul_path = format!("a{body}\0b");
            prop_assert!(!is_safe_relative_path(&nul_path));
        }
    }
}
