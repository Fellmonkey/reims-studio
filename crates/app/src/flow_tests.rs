//! Internal flow tests that need the launcher state.
//! Split by area into `delete`, `snapshots`, `bridge_clipboard`,
//! `setup` and `engine`; the catalog fixtures shared by `setup`
//! and `engine` stay here.

mod boot_prefs;
mod bridge_clipboard;
mod bridge_clipboard_host;
mod bridge_clipboard_loop;
mod delete;
mod engine;
mod setup;
mod setup_names;
mod setup_vm;
mod snapshots;

use crate::Studio;
use crate::catalog;
use reims_core::prelude::Channel;
use reims_core::prelude::EngineManifest;
use reims_core::prelude::HostArch;
use reims_core::prelude::HostOs;
use reims_core::prelude::load_json;

fn install_selected_engine(studio: &mut Studio) {
    write_index(&studio.portable_root);
    let engines = catalog::load(&studio.portable_root.join("index.json")).expect("index");
    let id = engines[0].engine_id.clone();
    write_manifest(&studio.portable_root, &id);
    studio.installed_engine_id = Some(id);
    studio.engines = engines;
    studio.selected_engine = Some(0);
}

fn write_index(root: &std::path::Path) {
    let prefix = if cfg!(windows) { "win64" } else { "linux64" };
    let mut engine = reims_testkit::release();
    engine.engine_id = format!("{prefix}-master-test");
    engine.os = if cfg!(windows) {
        HostOs::Windows
    } else {
        HostOs::Linux
    };
    engine.channel = Channel::Master;
    // The catalog only shows bundles built for this host's architecture.
    engine.arch = Some(HostArch::current());
    engine.archive_sha256 = "a".repeat(64);
    engine.archive_size = 14;
    engine.url = String::from("https://example.invalid/a.tar.zst");
    let index = reims_core::prelude::EngineIndex {
        schema_version: 1,
        engines: vec![engine],
    };
    let content = serde_json::to_string(&index).expect("index json");
    std::fs::write(root.join("index.json"), content).expect("write index");
}

fn write_manifest(root: &std::path::Path, engine_id: &str) {
    let mut manifest = reims_testkit::manifest();
    manifest.engine_id = String::from(engine_id);
    manifest.os = if cfg!(windows) {
        HostOs::Windows
    } else {
        HostOs::Linux
    };
    manifest.channel = Channel::Master;
    manifest.arch = Some(HostArch::current());
    manifest.source_revision = String::from("test");
    manifest.qemu_revision = String::from("test");
    manifest.va_driver_name = None;
    manifest.va_drivers_relpath = None;
    manifest.files = std::collections::BTreeMap::new();
    manifest.guest_kexts = Vec::new();
    let content = serde_json::to_string(&manifest).expect("manifest json");
    let path = reims_engine_mgr::engine_dir(root, engine_id).join("manifest.json");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("manifest dir");
    }
    std::fs::write(&path, content).expect("write manifest");
    let _: EngineManifest = load_json(&path).expect("valid manifest fixture");
    let firmware = reims_engine_mgr::engine_dir(root, engine_id).join("firmware");
    std::fs::create_dir_all(&firmware).expect("firmware dir");
    for name in ["OpenCore.qcow2", "OVMF_VARS.fd", "OVMF_CODE.fd"] {
        std::fs::write(firmware.join(name), b"fixture").expect("firmware fixture");
    }
}
