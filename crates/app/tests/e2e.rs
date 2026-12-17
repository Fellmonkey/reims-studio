//! End-to-end check: the built launcher must see a built engine bundle.

// Fixture setup failures are test failures; expect is the clearest signal.
#![allow(clippy::expect_used, reason = "test fixture setup")]

use std::path::Path;

use reims_core::prelude::HostArch;

const SETTINGS: &str = include_str!("../../../scripts/fixtures/e2e/settings.toml");
const VM: &str = include_str!("../../../scripts/fixtures/e2e/vm.toml");
const INDEX: &str = include_str!("../../../scripts/fixtures/e2e/index.json");
const MANIFEST: &str = include_str!("../../../scripts/fixtures/e2e/manifest.json");
const ARCHIVE: &[u8] = include_bytes!("../../../scripts/fixtures/e2e/archive.bin");
const ARCHIVE_URL: &str = "https://example.invalid/engine.tar.zst";
const SUPPORTED_MACOS_RANGE: &str = "26.4+";

fn engine_id() -> String {
    if cfg!(windows) {
        String::from("win64-development-e2e")
    } else {
        String::from("linux64-development-e2e")
    }
}

fn os_name() -> &'static str {
    if cfg!(windows) { "windows" } else { "linux" }
}

fn render(template: &str, digest: &str) -> String {
    template
        .replace("__ENGINE_ID__", &engine_id())
        .replace("__OS__", os_name())
        .replace("__ARCH__", &HostArch::current().to_string())
        .replace("__ARCHIVE_SHA256__", digest)
        .replace("__ARCHIVE_SIZE__", &ARCHIVE.len().to_string())
        .replace("__ARCHIVE_URL__", ARCHIVE_URL)
        .replace("__SUPPORTED_MACOS_RANGE__", SUPPORTED_MACOS_RANGE)
}

fn fixture(root: &reims_testkit::TempRoot) {
    let id = engine_id();
    root.write("settings.toml", SETTINGS.as_bytes());
    root.write("vms/macos-tahoe/vm.toml", VM.as_bytes());
    let archive = root.write(format!("cache/{id}.tar.zst"), ARCHIVE);
    let digest = reims_engine_mgr::sha256_file(&archive).expect("hash fixture archive");
    root.write("index.json", render(INDEX, &digest).as_bytes());
    root.write(
        format!("engines/{id}/manifest.json"),
        render(MANIFEST, &digest).as_bytes(),
    );
}

fn run(root: &Path, mode: &str) -> (bool, String) {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_reims-studio"))
        .arg(mode)
        .env("REIMS_PORTABLE_DIR", root)
        .output()
        .expect("run launcher");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr),
    )
}

// The platform adapter only renders the x86_64 QEMU command; on ARM hosts
// the correct product behavior is a refusal (arm64 VMs run through reims-ctl).
#[cfg(target_arch = "x86_64")]
#[test]
fn launcher_sees_the_built_engine() {
    let directory = reims_testkit::temp_root();
    fixture(&directory);

    let (ok, output) = run(directory.path(), "--check");
    assert!(ok, "check failed: {output}");
    assert!(output.contains(&format!("engine: {}", engine_id())));
    assert!(output.contains("abi: 1"));
    assert!(output.contains("channel: development"));
    assert!(output.contains("--check: OK"));

    let (ok, output) = run(directory.path(), "--e2e");
    assert!(ok, "e2e failed: {output}");
    assert!(output.contains("--e2e: OK"));
    assert!(output.contains("bridge_port: 8080"));
}

// The archive check runs after the VM command renders, and rendering is
// x86_64-only: on ARM this test could only fail for the wrong reason.
#[cfg(target_arch = "x86_64")]
#[test]
fn e2e_detects_a_corrupted_archive() {
    let directory = reims_testkit::temp_root();
    fixture(&directory);
    directory.write(format!("cache/{}.tar.zst", engine_id()), b"tampered");

    let (ok, output) = run(directory.path(), "--e2e");
    assert!(!ok, "corrupted archive was accepted: {output}");
    assert!(output.contains("--e2e: FAIL"));

    let (ok, output) = run(directory.path(), "--check");
    assert!(ok, "check should not require the archive: {output}");
}

#[test]
fn check_rejects_manifest_index_disagreement() {
    let directory = reims_testkit::temp_root();
    fixture(&directory);
    let manifest = directory
        .path()
        .join("engines")
        .join(engine_id())
        .join("manifest.json");
    let raw = std::fs::read_to_string(&manifest).expect("read manifest");
    std::fs::write(&manifest, raw.replace("\"development\"", "\"master\""))
        .expect("rewrite manifest");

    let (ok, output) = run(directory.path(), "--check");
    assert!(!ok, "mismatched manifest was accepted: {output}");
    assert!(output.contains("manifest channel master != index development"));
}
