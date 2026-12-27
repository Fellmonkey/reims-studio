//! Guest-tools payload tests kept in their own test-only sibling so the
//! long-standing `vm/tests.rs` stays under its review cap.

use super::{
    DAEMON_CONF_FILE, GUEST_AGENT_VERSION_FILE, GUEST_TOOLS_CONF_FILE, guest_tools_conf,
    prepare_guest_agent, render_guest_plist,
};
use reims_core::prelude::NetworkMode;

/// The policy text limit rides the conf (whatever its value, raised or
/// lowered), never the static plist: changing it needs no plist reload.
#[test]
fn guest_conf_carries_the_text_cap_and_the_plist_never_does() {
    for cap in [2 * 1024 * 1024_u64, 1024, 1_048_576] {
        let conf = guest_tools_conf("token-123", "10.0.2.2", 8091, cap, true);
        assert!(
            conf.contains(&format!("clipboard_max_bytes={cap}\n")),
            "{conf}"
        );
        assert!(!conf.contains('\r'));
        let plist = render_guest_plist();
        assert!(!plist.contains("REIMS_CLIPBOARD_MAX_BYTES"), "{plist}");
        assert!(!plist.contains("8091"), "{plist}");
    }
    let off = guest_tools_conf("token-123", "10.0.2.2", 8091, 0, false);
    assert!(off.contains("enabled=false\n"), "{off}");
}

/// The host stages a manifest-covered root-daemon conf carrying the current
/// bridge address/credential and no baked-in off switch: the root daemon
/// reconciles its own root-only conf from it, and the bridge's 403 enforces
/// `guest_tools=false`.
#[test]
fn prepare_serves_a_verified_daemon_conf_without_baking_the_switch_off() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    if !super::missing_guest_binaries().is_empty() {
        return;
    }
    prepare_guest_agent(
        root,
        "vm-a",
        "tok-123",
        "8080",
        1024,
        NetworkMode::Nat,
        false,
        false,
    )
    .expect("prepare guest agent");
    let tools = super::guest_tools_dir(root, "vm-a");
    let daemon_conf = std::fs::read_to_string(tools.join(DAEMON_CONF_FILE)).expect("daemon conf");
    assert!(daemon_conf.contains("host=10.0.2.2\n"), "{daemon_conf}");
    assert!(daemon_conf.contains("port=8080\n"), "{daemon_conf}");
    assert!(daemon_conf.contains("token=tok-123\n"), "{daemon_conf}");
    assert!(daemon_conf.contains("min_uid=500\n"), "{daemon_conf}");
    assert!(daemon_conf.contains("pkg_helper=0\n"), "{daemon_conf}");
    assert!(!daemon_conf.contains("enabled="), "{daemon_conf}");
    // The package-helper opt-in flips the served conf flag.
    prepare_guest_agent(
        root,
        "vm-a",
        "tok-123",
        "8080",
        1024,
        NetworkMode::Nat,
        false,
        true,
    )
    .expect("prepare guest agent with pkg helper");
    let daemon_conf = std::fs::read_to_string(tools.join(DAEMON_CONF_FILE)).expect("daemon conf");
    assert!(daemon_conf.contains("pkg_helper=1\n"), "{daemon_conf}");
    let user_conf = std::fs::read_to_string(tools.join(GUEST_TOOLS_CONF_FILE)).expect("user conf");
    assert!(user_conf.contains("enabled=false\n"), "{user_conf}");
    let manifest = std::fs::read_to_string(tools.join(GUEST_AGENT_VERSION_FILE)).expect("manifest");
    let line = manifest
        .lines()
        .find(|line| line.starts_with(&format!("file={DAEMON_CONF_FILE} ")))
        .expect("daemon conf is covered by the manifest");
    assert!(
        line.contains(&format!("size={}", daemon_conf.len())),
        "{line}"
    );
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(daemon_conf.as_bytes());
    let hash: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    assert!(line.contains(&format!("sha256={hash}")), "{line}");
}

/// Two consecutive port changes keep both previous ports in the served conf
/// and in the daemon conf, so a root daemon still dialing the original port
/// can reach the bridge and migrate itself.
#[test]
fn two_consecutive_port_changes_keep_every_previous_port_in_the_payload() {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path();
    if !super::missing_guest_binaries().is_empty() {
        return;
    }
    prepare_guest_agent(
        root,
        "vm-a",
        "tok",
        "8080",
        1024,
        NetworkMode::Nat,
        true,
        false,
    )
    .expect("first prepare");
    prepare_guest_agent(
        root,
        "vm-a",
        "tok",
        "9090",
        1024,
        NetworkMode::Nat,
        true,
        false,
    )
    .expect("second prepare");
    prepare_guest_agent(
        root,
        "vm-a",
        "tok",
        "7070",
        1024,
        NetworkMode::Nat,
        true,
        false,
    )
    .expect("third prepare");
    let tools = super::guest_tools_dir(root, "vm-a");
    for name in [GUEST_TOOLS_CONF_FILE, DAEMON_CONF_FILE] {
        let conf = std::fs::read_to_string(tools.join(name)).expect("conf");
        assert!(conf.contains("port=7070\n"), "{name}: {conf}");
        assert!(conf.contains("legacy_port=9090\n"), "{name}: {conf}");
        assert!(conf.contains("legacy_port=8080\n"), "{name}: {conf}");
    }
    assert_eq!(
        crate::settings::guest_agent_ports_in(root, "vm-a"),
        vec![7070, 9090, 8080]
    );
    assert_eq!(
        crate::settings::guest_agent_legacy_ports_in(root, "vm-a"),
        vec![9090, 8080]
    );
}
