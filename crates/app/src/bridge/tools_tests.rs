//! Guest-tools lifecycle tests kept in their own sibling so `bridge/tests.rs`
//! stays under its architecture line cap.

/// Editing or regenerating `vms/<name>/bridge.token` records the last served
/// token so the bridge can let the installed root daemon and user agent
/// reconcile their confs to the new token (never widening other routes).
#[test]
fn token_rotation_records_the_previous_served_token() {
    let directory = tempfile::tempdir().expect("temp dir");
    let vm_dir = directory.path().join("vms").join("macos-tahoe");
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    std::fs::write(vm_dir.join("bridge.token"), "old-token\n").expect("initial token");
    assert_eq!(
        super::served_bridge_token(&vm_dir, "fallback"),
        (String::from("old-token"), Vec::new())
    );
    // Host replaces the token while the launcher is stopped.
    std::fs::write(vm_dir.join("bridge.token"), "new-token\n").expect("rotated token");
    assert_eq!(
        super::served_bridge_token(&vm_dir, "fallback"),
        (String::from("new-token"), vec![String::from("old-token")])
    );
    #[cfg(unix)]
    {
        crate::test_support::assert_owner_only(&vm_dir.join("bridge.last-token"));
        crate::test_support::assert_owner_only(&vm_dir.join("bridge.previous-tokens"));
    }
}

/// A missing source `bridge.token` on clone gets a fresh token; the source's
/// last served token is remembered so the cloned guest tools can still reach
/// the clone's bridge and reconcile.
#[test]
fn cloning_without_a_source_token_remembers_the_last_served_token() {
    let directory = tempfile::tempdir().expect("temp dir");
    let clone_dir = directory.path().join("clone");
    std::fs::create_dir_all(&clone_dir).expect("clone dir");
    super::remember_previous_bridge_token(&clone_dir, " source-last-token \n");
    let (token, previous) = super::served_bridge_token(&clone_dir, "");
    assert_ne!(token, "source-last-token");
    assert_eq!(previous, vec![String::from("source-last-token")]);
}

/// Toggling guest tools while the bridge is running flips the live switch and
/// refreshes the staged payload immediately, so `/tools` and `/bootstrap`
/// never disagree with `vm.toml` until the VM restarts.
#[test]
fn live_guest_tools_toggle_reconfigures_the_running_bridge_and_staged_conf() {
    let (_dir, mut studio) = crate::test_support::test_studio();
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm.name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    crate::fsutil::write_toml(
        &vm_dir.join("vm.toml"),
        &reims_core::prelude::VmConfig::new(&studio.vm.name),
    )
    .expect("vm.toml");
    std::fs::write(vm_dir.join("bridge.token"), "tok-123\n").expect("bridge token");
    let handle = std::sync::Arc::new(std::sync::RwLock::new(true));
    studio.bridge.guest_tools_handle = Some(std::sync::Arc::clone(&handle));
    studio.bridge.served_port = Some(18080);
    studio.form.guest_tools = true;
    if !crate::vm::GUEST_AGENT_BIN.is_empty() {
        crate::vm::set_vm_guest_tools(&mut studio, false).expect("save off");
        assert!(!*handle.read().expect("handle"), "live switch flipped off");
        let conf = std::fs::read_to_string(
            crate::vm::guest_tools_dir(&studio.portable_root, &studio.vm.name)
                .join(crate::vm::GUEST_TOOLS_CONF_FILE),
        )
        .expect("staged conf");
        assert!(conf.contains("enabled=false\n"), "{conf}");
        crate::vm::set_vm_guest_tools(&mut studio, true).expect("save on");
        assert!(*handle.read().expect("handle"), "live switch flipped on");
        let conf = std::fs::read_to_string(
            crate::vm::guest_tools_dir(&studio.portable_root, &studio.vm.name)
                .join(crate::vm::GUEST_TOOLS_CONF_FILE),
        )
        .expect("staged conf");
        assert!(conf.contains("enabled=true\n"), "{conf}");
    } else {
        // Dev build without embedded macOS artifacts: the live switch still
        // flips even though staging is skipped.
        crate::vm::set_vm_guest_tools(&mut studio, false).expect("save off");
        assert!(!*handle.read().expect("handle"), "live switch flipped off");
    }
}
