//! Engine fixtures shared by the update reducer tests: a catalog release and
//! a recorded bundle, both targeting this host's architecture.

use super::*;

pub(super) fn engine_release_at(
    id: &str,
    channel: Channel,
    built_at: &str,
) -> reims_core::prelude::EngineRelease {
    let mut engine = reims_testkit::release();
    engine.engine_id = String::from(id);
    engine.channel = channel;
    engine.built_at = Some(String::from(built_at));
    // Engine updates only consider bundles built for this host's architecture.
    engine.arch = Some(reims_core::prelude::HostArch::current());
    engine
}

/// Writes a minimal valid bundle plus `engine.id`, the way a previous
/// session's provisioning left them on disk.
pub(super) fn record_engine(root: &std::path::Path, vm_name: &str, id: &str, channel: Channel) {
    let bundle = root.join("engines").join(id);
    let firmware = bundle.join("firmware");
    std::fs::create_dir_all(&firmware).expect("bundle firmware dir");
    let mut manifest = reims_testkit::manifest();
    manifest.engine_id = String::from(id);
    manifest.channel = channel;
    manifest.arch = Some(reims_core::prelude::HostArch::current());
    manifest.video_prop_name = None;
    manifest.ovmf_code_size = 1;
    manifest.va_driver_name = None;
    manifest.va_drivers_relpath = None;
    manifest.files = std::collections::BTreeMap::from([(String::from("bin/qemu"), "a".repeat(64))]);
    manifest.guest_kexts = Vec::new();
    std::fs::write(
        bundle.join("manifest.json"),
        serde_json::to_string(&manifest).expect("manifest json"),
    )
    .expect("write manifest");
    std::fs::write(firmware.join("OpenCore.qcow2"), b"opencore").expect("opencode");
    std::fs::write(firmware.join("OVMF_VARS.fd"), b"vars").expect("ovmf vars");
    let vm_dir = root.join("vms").join(vm_name);
    std::fs::create_dir_all(&vm_dir).expect("vm dir");
    std::fs::write(vm_dir.join("engine.id"), format!("{id}\n")).expect("engine.id");
    let config = VmConfig::new(vm_name);
    fsutil::write_toml(&vm_dir.join("vm.toml"), &config).expect("vm.toml");
}
