//! Guest-tools switch tests, kept in their own test-only sibling so the
//! long-standing `vm/tests.rs` stays under its review cap.

use std::path::Path;

use crate::contracts::{Validate, VmConfig, parse_toml};

/// Guest tools are on by default (release users do nothing), the on value
/// writes nothing into `vm.toml`, and an explicit off round-trips.
#[test]
fn vm_config_guest_tools_defaults_true_and_round_trips() {
    let plain = VmConfig::new("macos-tahoe");
    assert!(plain.guest_tools, "guest tools are on by default");
    let raw = toml::to_string(&plain).expect("serialize vm config");
    assert!(!raw.contains("guest_tools"), "{raw}");
    // A file written before the field existed reads as on.
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert!(parsed.guest_tools);

    let mut off = VmConfig::new("macos-tahoe");
    off.guest_tools = false;
    off.validate().expect("guest tools off is valid");
    let raw = toml::to_string(&off).expect("serialize vm config");
    assert!(raw.contains("guest_tools = false"), "{raw}");
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse vm config");
    assert!(!parsed.guest_tools);
    assert_eq!(parsed, off);
}
