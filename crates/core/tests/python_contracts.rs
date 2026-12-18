//! Cross-validation between the Python release scripts and the Rust contracts.
//!
//! `scripts/make_manifest.py` and `scripts/make_index.py` write the JSON that the
//! launcher parses at runtime. The tests already use hand-written fixtures, so a
//! field rename in either side used to surface only for users. This test runs the
//! real scripts and parses their output with `reims_core::contracts`.
//!
//! It needs Python 3.11+ and is opt-in, because a developer machine without
//! Python should still get a green run:
//!
//! ```text
//! REIMS_PYTHON_CONTRACTS=1 cargo test -p reims-core --test python_contracts
//! ```
//!
//! CI sets `REIMS_PYTHON_CONTRACTS=1` (see `.github/workflows/ci.yml`).

use std::path::Path;
use std::process::Command;

use reims_core::contracts::{EngineIndex, EngineManifest, Validate, load_json};
use reims_core::prelude::{Channel, HostOs};

const ENGINE_ID: &str = "win64-master-0123456789abcdef0123456789abcdef01234567";
const REVISION: &str = "0123456789abcdef0123456789abcdef01234567";

fn enabled() -> bool {
    std::env::var_os("REIMS_PYTHON_CONTRACTS").is_some()
}

fn python() -> Option<String> {
    for candidate in ["python3", "python"] {
        let ok = Command::new(candidate)
            .args(["-c", "import tomllib"])
            .output()
            .is_ok_and(|output| output.status.success());
        if ok {
            return Some(candidate.to_owned());
        }
    }
    None
}

fn run(root: &Path, program: &str, args: &[&str]) -> String {
    let output = Command::new(program)
        .args(args)
        .current_dir(root)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap_or_else(|error| panic!("cannot run {program}: {error}"));
    assert!(
        output.status.success(),
        "{program} {:?} failed:\n{}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn python_release_scripts_match_rust_contracts() {
    if !enabled() {
        eprintln!("skipping: set REIMS_PYTHON_CONTRACTS=1 to run the Python contract check");
        return;
    }
    let python = python().expect("REIMS_PYTHON_CONTRACTS is set but Python 3.11+ is missing");
    let root = reims_testkit::workspace_root(env!("CARGO_MANIFEST_DIR"));
    let workspace = reims_testkit::temp_root();

    let bundle = workspace.join("bundle");
    std::fs::create_dir_all(bundle.join("firmware")).expect("bundle dir");
    workspace.write("bundle/firmware/OVMF_CODE.fd", b"ovmf");
    workspace.write("bundle/firmware/ReimsGraphics.rom", b"rom");

    let manifest_path = workspace.join("manifest.json");
    run(
        &root,
        &python,
        &[
            "scripts/make_manifest.py",
            "--bundle",
            bundle.to_str().expect("utf-8 path"),
            "--output",
            manifest_path.to_str().expect("utf-8 path"),
            "--engine-id",
            ENGINE_ID,
            "--os",
            "windows",
            "--channel",
            "master",
            "--source-revision",
            REVISION,
            "--qemu-revision",
            REVISION,
            "--rom-filename",
            "ReimsGraphics.rom",
            "--video-prop-name",
            "video-disable",
            "--ovmf-size",
            "4",
        ],
    );
    let manifest: EngineManifest =
        load_json(&manifest_path).expect("launcher accepts the generated manifest");
    assert_eq!(manifest.engine_id, ENGINE_ID);
    assert_eq!(manifest.abi_version, 1);
    assert!(manifest.files.contains_key("firmware/OVMF_CODE.fd"));

    let assets = workspace.join("assets");
    std::fs::create_dir_all(&assets).expect("assets dir");
    std::fs::write(
        assets.join(format!("{ENGINE_ID}.tar.zst")),
        b"engine archive",
    )
    .expect("archive");
    let index_path = workspace.join("index.json");
    run(
        &root,
        &python,
        &[
            "scripts/make_index.py",
            "--assets",
            assets.to_str().expect("utf-8 path"),
            "--base-url",
            "https://example.com/engines",
            "--output",
            index_path.to_str().expect("utf-8 path"),
        ],
    );
    let index: EngineIndex = load_json(&index_path).expect("launcher accepts the generated index");
    index.validate().expect("generated index is valid");
    assert_eq!(index.engines.len(), 1);
    assert_eq!(index.engines[0].engine_id, ENGINE_ID);
    assert_eq!(index.engines[0].abi_version, manifest.abi_version);
    // Both scripts take the value from engine-meta.toml, so the generated
    // manifest and the generated index entry must agree on it (and carry
    // it, now that the meta file sets it).
    assert_eq!(
        index.engines[0].min_launcher_version, manifest.min_launcher_version,
        "manifest and index min_launcher_version parity"
    );
    assert!(
        manifest.min_launcher_version.is_some(),
        "engine-meta.toml sets min_launcher_version, so generated files carry it"
    );
}

/// Shared constants are duplicated between `scripts/release_tools.py` and
/// the Rust contracts (channels, OS prefixes, the min-launcher version
/// grammar). This pins the two copies together instead of trusting comments.
#[test]
fn python_shared_constants_match_rust_contracts() {
    if !enabled() {
        eprintln!("skipping: set REIMS_PYTHON_CONTRACTS=1 to run the Python contract check");
        return;
    }
    let python = python().expect("REIMS_PYTHON_CONTRACTS is set but Python 3.11+ is missing");
    let root = reims_testkit::workspace_root(env!("CARGO_MANIFEST_DIR"));
    // Values both sides classify: valid dotted versions, an overflow, a
    // prefix, a space, an empty string and garbage.
    let corpus = [
        "0.6.0",
        "1",
        "1.2.3.4",
        "0.6.0.0.0",
        "v0.6",
        "01.2",
        "1..2",
        "",
        "4294967296.0",
        "0.6.x",
    ];
    let snippet = format!(
        "import sys; sys.path.insert(0, 'scripts'); import release_tools as rt\n\
         print(','.join(rt.CHANNELS))\n\
         print(','.join(sorted(rt.OS_PREFIXES.values())))\n\
         print(','.join('1' if rt.is_valid_min_launcher_version(v) else '0' for v in {corpus:?}))"
    );
    let output = run(&root, &python, &["-c", &snippet]);
    let mut lines = output.lines();
    let python_channels = lines.next().unwrap_or_default();
    let python_os = lines.next().unwrap_or_default();
    let python_valid: Vec<bool> = lines
        .next()
        .unwrap_or_default()
        .split(',')
        .map(|bit| bit == "1")
        .collect();

    let rust_channels = [Channel::Master, Channel::Development, Channel::Patched]
        .map(|channel| channel.to_string())
        .join(",");
    assert_eq!(python_channels, rust_channels, "engine channel names");
    let mut rust_os = [HostOs::Windows.to_string(), HostOs::Linux.to_string()];
    rust_os.sort();
    assert_eq!(python_os, rust_os.join(","), "engine id OS prefixes");

    // `launcher_too_old` refuses a malformed stored value and compares a
    // valid one: at an absurd app version, "accepted" means "well-formed".
    assert_eq!(python_valid.len(), corpus.len());
    let manifest = reims_testkit::manifest();
    for (value, python_accepts) in corpus.iter().zip(python_valid) {
        let mut probe = manifest.clone();
        probe.min_launcher_version = Some((*value).to_owned());
        let rust_accepts = !probe.launcher_too_old("9999.0.0");
        assert_eq!(
            rust_accepts, python_accepts,
            "min_launcher_version grammar disagrees for {value:?}"
        );
    }
}
