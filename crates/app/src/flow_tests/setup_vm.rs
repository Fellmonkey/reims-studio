//! VM-creation flow test: the setup step writes `vm.toml` and the
//! owner-only bridge token. Split out of `setup.rs` when the owner-only
//! assertion pushed that file past its architecture line cap.

use super::write_manifest;
use crate::Message;
use crate::SetupStep;
use crate::Stage;
use crate::apply_host_settings_sync;
use crate::create_vm;
use crate::test_support::boot_with_root;
use crate::update;
use crate::vm_create_job;
use reims_core::prelude::VmConfig;

#[test]
fn vm_step_writes_vm_and_token() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let id = if cfg!(windows) {
        "win64-master-test"
    } else {
        "linux64-master-test"
    };
    write_manifest(directory.path(), id);
    studio.installed_engine_id = Some(String::from(id));
    studio.stage = Stage::Setup(SetupStep::Configure);
    let _ = update(&mut studio, Message::SetupNext);
    // The real app finishes this on a worker task; drive it synchronously
    // here so the test does not need a iced runtime.
    let job = vm_create_job(&studio).expect("vm job");
    let config = match create_vm(&job) {
        Ok(config) => config,
        Err(error) => {
            // A build without the embedded guest binaries (the empty
            // placeholders staged in dev builds) refuses VM creation at
            // the guest-agent staging step with the explicit error.
            assert!(crate::vm::GUEST_AGENT_BIN.is_empty(), "{error}");
            assert!(
                error.to_string().contains("not bundled in this build"),
                "{error}"
            );
            return;
        }
    };
    // The real app runs this follow-up write off the UI thread after creation.
    apply_host_settings_sync(directory.path(), &config.name).expect("host settings");
    let _ = update(&mut studio, Message::VmCreated(Ok((config, None))));
    let vm_dir = directory.path().join("vms/macos-tahoe");
    assert!(vm_dir.join("vm.toml").exists());
    assert_eq!(
        std::fs::read_to_string(vm_dir.join("bridge.token")).expect("token"),
        studio.bridge.token
    );
    #[cfg(unix)]
    crate::test_support::assert_owner_only(&vm_dir.join("bridge.token"));
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Configure));
    assert!(studio.form.vm_created);
    assert!(studio.form.post_install_applied);
    let _ = update(&mut studio, Message::SetupNext);
    assert_eq!(studio.stage, Stage::Setup(SetupStep::Install));
    assert!(studio.form.modal.is_none());
    let config: VmConfig =
        reims_core::contracts::load_toml(&vm_dir.join("vm.toml")).expect("vm config");
    assert_eq!(config.scan_policy, crate::constants::SCAN_POLICY);
}

/// Autoinstall with the guest-tools switch initially off still stages the
/// tools-only REIMSPROV image, so the root LaunchDaemon is installed natively
/// and activates automatically once the switch is turned on (B2).
#[test]
fn autoinstall_with_guest_tools_off_stages_the_root_daemon_image() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    let id = if cfg!(windows) {
        "win64-master-test"
    } else {
        "linux64-master-test"
    };
    write_manifest(directory.path(), id);
    studio.installed_engine_id = Some(String::from(id));
    studio.form.autoinstall_enabled = true;
    studio.form.autoinstall_sla_accepted = true;
    studio.form.guest_tools = false;
    let job = vm_create_job(&studio).expect("vm job");
    assert!(job.autoinstall.is_some(), "autoinstall intent is set");
    assert!(!job.guest_tools, "guest tools start off");
    let config = match create_vm(&job) {
        Ok(config) => config,
        Err(error) => {
            assert!(crate::vm::GUEST_AGENT_BIN.is_empty(), "{error}");
            return;
        }
    };
    let vm_dir = directory.path().join("vms").join(&config.name);
    assert!(
        crate::provision::has_provision_tools_script(&vm_dir),
        "the tools-only REIMSPROV image carries provision-tools.sh even while guest tools are off"
    );
}
