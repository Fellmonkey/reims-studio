//! End-to-end check: the built launcher must see a built engine bundle.

// Fixture setup failures are test failures; expect is the clearest signal.
#![allow(clippy::expect_used, reason = "test fixture setup")]

use std::path::Path;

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

fn write(path: &Path, content: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create fixture directory");
    }
    std::fs::write(path, content).expect("write fixture");
}

fn render(template: &str, digest: &str) -> String {
    template
        .replace("__ENGINE_ID__", &engine_id())
        .replace("__OS__", os_name())
        .replace("__ARCHIVE_SHA256__", digest)
        .replace("__ARCHIVE_SIZE__", &ARCHIVE.len().to_string())
        .replace("__ARCHIVE_URL__", ARCHIVE_URL)
        .replace("__SUPPORTED_MACOS_RANGE__", SUPPORTED_MACOS_RANGE)
}

fn fixture(root: &Path) {
    let id = engine_id();
    let archive = root.join("cache").join(format!("{id}.tar.zst"));
    write(&root.join("settings.toml"), SETTINGS.as_bytes());
    write(&root.join("vms/macos-tahoe/vm.toml"), VM.as_bytes());
    write(&archive, ARCHIVE);
    let digest = reims_engine_mgr::sha256_file(&archive).expect("hash fixture archive");
    write(&root.join("index.json"), render(INDEX, &digest).as_bytes());
    write(
        &root.join("engines").join(&id).join("manifest.json"),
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

#[test]
fn launcher_sees_the_built_engine() {
    let directory = tempfile::tempdir().expect("temp dir");
    fixture(directory.path());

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

#[test]
fn e2e_detects_a_corrupted_archive() {
    let directory = tempfile::tempdir().expect("temp dir");
    fixture(directory.path());
    write(
        &directory
            .path()
            .join("cache")
            .join(format!("{}.tar.zst", engine_id())),
        b"tampered",
    );

    let (ok, output) = run(directory.path(), "--e2e");
    assert!(!ok, "corrupted archive was accepted: {output}");
    assert!(output.contains("--e2e: FAIL"));

    let (ok, output) = run(directory.path(), "--check");
    assert!(ok, "check should not require the archive: {output}");
}

#[test]
fn check_rejects_manifest_index_disagreement() {
    let directory = tempfile::tempdir().expect("temp dir");
    fixture(directory.path());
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
