//! Checks the named regression registry required by change acceptance.
//!
//! `tests/regressions.tsv` maps every recorded regression id to the reason it
//! exists and to the concrete test that guards it. This file verifies the
//! registry format and proves that every mapped test name is really defined
//! somewhere in the workspace, so a renamed or deleted guard fails the build.

// Integration tests are not covered by clippy's `allow-expect-in-tests`.
#![allow(clippy::expect_used)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use reims_core::contracts::{
    EngineIndex, EngineManifest, Settings, Validate, VmConfig, load_json, load_toml, parse_json,
};

/// Columns shared by every registry row: id, reason and mapped test.
const REGISTRY_COLUMNS: usize = 3;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root above crates/core")
        .to_path_buf()
}

struct Source {
    path: PathBuf,
    text: String,
}

fn rust_sources() -> Vec<Source> {
    let mut sources = Vec::new();
    collect_sources(&workspace_root().join("crates"), &mut sources);
    sources
}

fn collect_sources(dir: &Path, sources: &mut Vec<Source>) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|error| panic!("read {}: {error}", dir.display()));
    for entry in entries {
        let entry =
            entry.unwrap_or_else(|error| panic!("read entry of {}: {error}", dir.display()));
        let path = entry.path();
        if path.is_dir() {
            let skipped = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| matches!(name, "target" | "node_modules"));
            if !skipped {
                collect_sources(&path, sources);
            }
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
            sources.push(Source { path, text });
        }
    }
}

/// Returns the file that defines `fn name(`, if any.
fn defining_source<'a>(sources: &'a [Source], name: &str) -> Option<&'a Path> {
    let needle = format!("fn {name}(");
    sources
        .iter()
        .find(|source| source.text.contains(&needle))
        .map(|source| source.path.as_path())
}

fn is_rust_identifier(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|first: char| first.is_ascii_digit())
        && name
            .chars()
            .all(|character| character == '_' || character.is_ascii_alphanumeric())
}

#[test]
fn every_entry_has_a_matching_test() {
    let path = workspace_root().join("tests/regressions.tsv");
    let raw = std::fs::read_to_string(&path).expect("read regression registry");
    let mut ids = BTreeSet::new();
    let mut rows = Vec::new();
    for (index, line) in raw.lines().enumerate() {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(
            fields.len(),
            REGISTRY_COLUMNS,
            "line {} of regressions.tsv must hold an id, a reason and a test",
            index + 1
        );
        let [id, reason, test] = [fields[0].trim(), fields[1].trim(), fields[2].trim()];
        assert!(
            !id.is_empty(),
            "empty regression name on line {}",
            index + 1
        );
        assert!(
            !reason.is_empty(),
            "empty regression reason on line {}",
            index + 1
        );
        assert!(
            !test.is_empty(),
            "regression {id} on line {} has no mapped test",
            index + 1
        );
        assert!(ids.insert(id), "duplicate regression name: {id}");
        rows.push((id.to_owned(), test.to_owned()));
    }
    for id in ["local/001", "local/002", "local/003"] {
        assert!(ids.contains(id), "regressions.tsv lost {id}");
    }

    let sources = rust_sources();
    // A broken scan would silently pass every row, so pin the scanner itself.
    assert!(
        defining_source(&sources, "every_entry_has_a_matching_test").is_some(),
        "the source scan found {} files and missed this test",
        sources.len()
    );
    for (id, test) in &rows {
        assert!(
            is_rust_identifier(test),
            "regression {id} maps to `{test}`, which is not a Rust test name"
        );
        assert!(
            defining_source(&sources, test).is_some(),
            "regression {id} maps to `{test}`, but no `fn {test}` exists under crates/"
        );
    }
}

/// `reims-ctl` owns the VM lifecycle: a local QMP client or `vm.lock` used to
/// drift from upstream's protocol, so the launcher must not grow a second one.
///
/// The scan skips this file, which names the forbidden symbols on purpose.
#[test]
fn launcher_does_not_reimplement_the_vm_lifecycle() {
    for source in rust_sources() {
        if source.path.ends_with("regressions.rs") {
            continue;
        }
        for forbidden in ["QmpClient", "VmLock"] {
            assert!(
                !source.text.contains(forbidden),
                "{} reimplements {forbidden}; reims-ctl owns the VM lifecycle",
                source.path.display()
            );
        }
        assert!(
            !contains_bare_vm_lock(&source.text),
            "{} reimplements vm.lock; reims-ctl owns the VM lifecycle",
            source.path.display()
        );
    }
}

/// Whether `text` mentions the bare `vm.lock` token. A field access like
/// `vm.lock_aspect_ratio` is not the lifecycle lock file this guard exists
/// for, so the match must not be followed by an identifier character.
fn contains_bare_vm_lock(text: &str) -> bool {
    text.match_indices("vm.lock").any(|(index, _)| {
        let after = text[index + "vm.lock".len()..].chars().next();
        !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

#[test]
fn testkit_fixtures_round_trip_through_the_contracts() {
    let root = reims_testkit::temp_root();

    let manifest = reims_testkit::manifest();
    manifest.validate().expect("testkit manifest");
    let path = root.write("engine/manifest.json", reims_testkit::manifest_json());
    let loaded: EngineManifest = load_json(&path).expect("load manifest");
    assert_eq!(loaded, manifest);

    let index = reims_testkit::index();
    index.validate().expect("testkit index");
    let loaded: EngineIndex =
        parse_json(&reims_testkit::index_json(), Path::new("index.json")).expect("parse index");
    assert_eq!(loaded, index);

    let settings = reims_testkit::settings();
    settings.validate().expect("testkit settings");
    let path = root.write("settings.toml", reims_testkit::settings_toml());
    let loaded: Settings = load_toml(&path).expect("load settings");
    assert_eq!(loaded, settings);

    let vm = reims_testkit::vm_config();
    vm.validate().expect("testkit vm");
    let path = root.write("vms/macos-tahoe/vm.toml", reims_testkit::vm_toml());
    let loaded: VmConfig = load_toml(&path).expect("load vm");
    assert_eq!(loaded, vm);

    // Each manifest digest is the real SHA-256 of the bundle-relative path.
    for (relative, digest) in &manifest.files {
        assert_eq!(digest, &reims_testkit::sha256(relative), "{relative}");
    }
}
