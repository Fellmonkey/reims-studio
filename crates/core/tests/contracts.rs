//! Integration checks for the versioned contract fixtures.

// Integration tests are not covered by clippy's `allow-expect-in-tests`.
#![allow(clippy::expect_used)]

use std::path::{Path, PathBuf};

use proptest::prelude::*;
use reims_core::contracts::{
    ContractError, EngineIndex, EngineManifest, HostProfile, Settings, SignatureCatalog,
    SmbiosConfig, Validate, VmConfig, load_json, load_toml, parse_json, parse_toml,
};
use serde::de::DeserializeOwned;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn fixture_text(name: &str) -> String {
    std::fs::read_to_string(fixture(name)).expect("read fixture")
}

#[derive(Clone, Copy, Debug)]
enum Format {
    Toml,
    Json,
}

fn parse<T>(raw: &str, name: &str, format: Format) -> Result<T, ContractError>
where
    T: DeserializeOwned + Validate + std::fmt::Debug,
{
    let path = Path::new(name);
    match format {
        Format::Toml => parse_toml(raw, path),
        Format::Json => parse_json(raw, path),
    }
}

#[test]
fn every_contract_fixture_loads() {
    let manifest: EngineManifest = load_json(&fixture("manifest.json")).expect("manifest");
    assert_eq!(manifest.abi_version, 1);
    assert_eq!(manifest.guest_kexts.len(), 3);

    let index: EngineIndex = load_json(&fixture("index.json")).expect("index");
    assert_eq!(index.engines.len(), 2);

    let settings: Settings = load_toml(&fixture("settings.toml")).expect("settings");
    assert_eq!(settings.bridge_port, 8080);

    let vm: VmConfig = load_toml(&fixture("vm.toml")).expect("vm config");
    assert_eq!(vm.scan_policy, 983_811);

    let smbios: SmbiosConfig = load_toml(&fixture("smbios.toml")).expect("smbios");
    assert_eq!(smbios.model, "iMac20,1");

    let profile: HostProfile = load_toml(&fixture("host_profile.toml")).expect("host profile");
    assert!(profile.probe_done);

    let catalog: SignatureCatalog = load_json(&fixture("signatures.json")).expect("catalog");
    assert_eq!(catalog.signatures.len(), 3);
}

fn assert_schema_version_is_enforced<T>(name: &str, format: Format)
where
    T: DeserializeOwned + Validate + std::fmt::Debug,
{
    let raw = fixture_text(name);
    let tampered = match format {
        Format::Toml => raw.replace("schema_version = 1", "schema_version = 99"),
        Format::Json => raw.replace("\"schema_version\": 1", "\"schema_version\": 99"),
    };
    assert_ne!(raw, tampered, "{name} has no schema_version to bump");
    match parse::<T>(&tampered, name, format) {
        Err(ContractError::Invalid {
            field: "schema_version",
            reason,
        }) => assert!(reason.contains("99"), "{name} reason: {reason}"),
        other => panic!("{name} accepted a foreign schema version: {other:?}"),
    }
}

#[test]
fn schema_version_mismatch_is_rejected_for_every_contract() {
    assert_schema_version_is_enforced::<EngineManifest>("manifest.json", Format::Json);
    assert_schema_version_is_enforced::<EngineIndex>("index.json", Format::Json);
    assert_schema_version_is_enforced::<Settings>("settings.toml", Format::Toml);
    assert_schema_version_is_enforced::<VmConfig>("vm.toml", Format::Toml);
    assert_schema_version_is_enforced::<SmbiosConfig>("smbios.toml", Format::Toml);
    assert_schema_version_is_enforced::<HostProfile>("host_profile.toml", Format::Toml);
    assert_schema_version_is_enforced::<SignatureCatalog>("signatures.json", Format::Json);
}

#[test]
fn broken_toml_and_json_report_typed_errors() {
    let settings: Result<Settings, _> = parse_toml("bridge_port = ", Path::new("settings.toml"));
    assert!(matches!(settings, Err(ContractError::Toml { .. })));

    let index: Result<EngineIndex, _> = parse_json("{", Path::new("index.json"));
    assert!(matches!(index, Err(ContractError::Json { .. })));

    let missing: Result<Settings, _> = load_toml(Path::new("missing/settings.toml"));
    match missing {
        Err(error @ ContractError::Io(_)) => {
            assert!(error.to_string().contains("missing/settings.toml"));
        }
        other => panic!("expected an Io error, got {other:?}"),
    }
}

#[test]
fn unknown_fields_are_rejected_by_the_parsers() {
    let vm = format!("{}\nunknown_key = true\n", fixture_text("vm.toml"));
    assert!(matches!(
        parse::<VmConfig>(&vm, "vm.toml", Format::Toml),
        Err(ContractError::Toml { .. })
    ));

    let manifest = fixture_text("manifest.json").replacen('{', "{\"unknown_key\": true,", 1);
    assert!(matches!(
        parse::<EngineManifest>(&manifest, "manifest.json", Format::Json),
        Err(ContractError::Json { .. })
    ));

    let settings = fixture_text("settings.toml").replace(
        "schema_version = 1",
        "schema_version = 1\nunknown_key = true",
    );
    assert!(matches!(
        parse::<Settings>(&settings, "settings.toml", Format::Toml),
        Err(ContractError::Toml { .. })
    ));
}

/// `deny_unknown_fields` holds inside nested tables too, not only at the
/// top level covered by [`unknown_fields_are_rejected_by_the_parsers`].
#[test]
fn vm_config_denies_unknown_keys_nested_too() {
    // `[resolution]` last so the extra key stays inside that table.
    let vm = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\
         [resolution]\nwidth = 1920\nheight = 1080\nunknown_key = 1\n";
    match parse::<VmConfig>(vm, "vm.toml", Format::Toml) {
        Err(error) => assert!(error.to_string().contains("unknown_key"), "{error}"),
        Ok(_) => panic!("a nested unknown key must be denied"),
    }
}

proptest! {
    /// A generated valid `VmConfig` round-trips through TOML: the serializer
    /// writes every non-default field under its key and the parser reads the
    /// same value back, defaults and skip rules included.
    #[test]
    fn vm_config_round_trips_through_toml(
        name in "[A-Za-z0-9_-][A-Za-z0-9_.-]{0,30}",
        ram_mib in 2_048u64..=262_144,
        disk_size_gib in 32u64..=16_384,
        vcpus in 1u32..=64,
        disk_bus_index in 0usize..2,
        graphics_index in 0usize..3,
        disk_cache_index in 0usize..4,
        width in 640u32..=7_680,
        height in 480u32..=4_320,
        displays in 1u32..=4,
        hidpi_two_x in any::<bool>(),
        audio in any::<bool>(),
        verbose in any::<bool>(),
        auto_resolution in any::<bool>(),
        lock_aspect_ratio in any::<bool>(),
        ime_bridge in any::<bool>(),
    ) {
        use reims_core::contracts::{DiskBus, DiskCache, GraphicsMode, HiDpi, Resolution};

        let mut config = VmConfig::new(name);
        config.ram_mib = ram_mib;
        config.disk_size_gib = disk_size_gib;
        config.vcpus = vcpus;
        config.disk_bus = [DiskBus::Nvme, DiskBus::SataLegacy][disk_bus_index];
        config.graphics = [GraphicsMode::Reims, GraphicsMode::SvgaSafe, GraphicsMode::Lavapipe][graphics_index];
        config.disk_cache = [
            DiskCache::Default,
            DiskCache::Writeback,
            DiskCache::None,
            DiskCache::Unsafe,
        ][disk_cache_index];
        config.resolution = Resolution { width, height };
        config.displays = displays;
        config.hidpi = if hidpi_two_x { HiDpi::TwoX } else { HiDpi::OneX };
        config.audio = audio;
        config.verbose = verbose;
        config.auto_resolution = auto_resolution;
        config.lock_aspect_ratio = lock_aspect_ratio;
        config.ime_bridge = ime_bridge;
        if config.graphics == GraphicsMode::SvgaSafe {
            // Safe mode caps the resolution and supports one display.
            config.resolution.width = config.resolution.width.min(1920);
            config.resolution.height = config.resolution.height.min(1080);
            config.displays = 1;
        }
        config.validate().expect("generated config is valid");
        let raw = toml::to_string(&config).expect("serialize vm config");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        prop_assert_eq!(parsed, config);
    }
}

#[test]
fn contracts_round_trip_through_their_formats() {
    let settings: Settings = load_toml(&fixture("settings.toml")).expect("settings");
    let raw = toml::to_string(&settings).expect("serialize settings");
    let parsed: Settings = parse_toml(&raw, Path::new("settings.toml")).expect("parse settings");
    assert_eq!(parsed, settings);

    let manifest: EngineManifest = load_json(&fixture("manifest.json")).expect("manifest");
    let raw = serde_json::to_string(&manifest).expect("serialize manifest");
    let parsed: EngineManifest =
        parse_json(&raw, Path::new("manifest.json")).expect("parse manifest");
    assert_eq!(parsed, manifest);

    let index: EngineIndex = load_json(&fixture("index.json")).expect("index");
    let raw = serde_json::to_string(&index).expect("serialize index");
    let parsed: EngineIndex = parse_json(&raw, Path::new("index.json")).expect("parse index");
    assert_eq!(parsed, index);
}
