//! Integration checks for the versioned contract fixtures.

// Integration tests are not covered by clippy's `allow-expect-in-tests`.
#![allow(clippy::expect_used)]

use std::path::{Path, PathBuf};

use reims_core::contracts::{
    ContractError, EngineIndex, EngineManifest, HostProfile, Settings, SignatureCatalog,
    SmbiosConfig, Validate, VmConfig, load_json, load_toml, parse_json, parse_toml,
};
use reims_core::crash::CrashDecoder;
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

#[test]
fn fixture_catalog_decodes_a_fatal_line() {
    let catalog: SignatureCatalog = load_json(&fixture("signatures.json")).expect("catalog");
    let decoder = CrashDecoder::new(&catalog).expect("decoder");
    let decoded = decoder
        .decode("reims-vgpu: fatal: VK_DEVICE_LOST on device 0")
        .expect("decoded crash");
    assert_eq!(decoded.signature_id, "device_lost");
    assert!(decoded.advice.contains("GPU isolation"));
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
        Err(error @ ContractError::Io { .. }) => {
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
