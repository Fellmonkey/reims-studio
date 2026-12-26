use std::path::Path;

use crate::contracts::{ContractError, Validate, VmConfig, parse_toml};

/// Per-VM storage folder: absent from old files and from a default VM's
/// serialization; an absolute path round-trips; empty, padded, relative,
/// control-bearing and parent-traversal spellings are refused.
#[test]
fn vm_config_storage_dir_round_trips_and_validates() {
    let plain = VmConfig::new("macos-tahoe");
    assert_eq!(plain.storage_dir, None);
    let raw = toml::to_string(&plain).expect("serialize vm config");
    assert!(!raw.contains("storage_dir"), "{raw}");

    for path in [
        "D:/ReimsVMs",
        r"C:\ReimsVMs\disks",
        "/Volumes/Data/ReimsVMs",
        r"\\server\share\ReimsVMs",
    ] {
        let mut config = VmConfig::new("macos-tahoe");
        config.storage_dir = Some(String::from(path));
        config.validate().expect("absolute storage path is valid");
        let raw = toml::to_string(&config).expect("serialize vm config");
        assert!(raw.contains("storage_dir"), "{raw}");
        let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
        assert_eq!(parsed.storage_dir.as_deref(), Some(path));
        assert_eq!(parsed, config);
    }

    for path in [
        "",
        " ",
        "relative/dir",
        "../escape",
        "D:/parent/../escape",
        " D:/padded",
        "D:/padded ",
        "D:/bad\u{7}dir",
    ] {
        let mut bad = VmConfig::new("macos-tahoe");
        bad.storage_dir = Some(String::from(path));
        match bad.validate() {
            Err(ContractError::Invalid { field, .. }) => {
                assert_eq!(field, "storage_dir", "{path:?}");
            }
            other => panic!("expected Invalid storage_dir for {path:?}, got {other:?}"),
        }
    }
}
