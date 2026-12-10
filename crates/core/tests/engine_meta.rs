//! Consistency guard for the engine/launcher version gate.
//!
//! `engine-meta.toml` is the source of the `min_launcher_version` every
//! published bundle carries, and the same version is quoted in the
//! `Unreleased` gating bullet of `CHANGELOG.md` and in `docs/ENGINE.md`.
//! Those three spellings drifted once (the meta file still named the
//! previous release while the docs already named the next one), so this
//! always-on test reads all three workspace files the way
//! `regressions.rs` reads the registry and pins them together.

// Integration tests are not covered by clippy's `allow-expect-in-tests`.
#![allow(clippy::expect_used)]

fn read_workspace_file(relative: &str) -> String {
    let root = reims_testkit::workspace_root(env!("CARGO_MANIFEST_DIR"));
    let path = root.join(relative);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

/// The value after `needle` up to `terminator`, searched from `start`.
fn extract_after(text: &str, needle: &str, terminator: char, start: usize) -> String {
    let haystack = &text[start..];
    let at = haystack
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not found after byte {start}"));
    let value_start = at + needle.len();
    let rest = &haystack[value_start..];
    let value_end = rest
        .find(terminator)
        .unwrap_or_else(|| panic!("{needle:?} is not terminated by {terminator:?}"));
    rest[..value_end].to_owned()
}

#[test]
fn min_launcher_version_agrees_across_meta_changelog_and_engine_docs() {
    let meta = read_workspace_file("engine-meta.toml");
    let meta_version = extract_after(&meta, "min_launcher_version = \"", '"', 0);
    assert!(
        !meta_version.is_empty(),
        "engine-meta.toml must set min_launcher_version"
    );

    let changelog = read_workspace_file("CHANGELOG.md");
    let unreleased_at = changelog
        .find("## Unreleased")
        .expect("CHANGELOG.md keeps an Unreleased section");
    let gating_at = unreleased_at
        + changelog[unreleased_at..]
            .find("min_launcher_version")
            .expect("the Unreleased gating bullet names min_launcher_version");
    let changelog_version = extract_after(&changelog, "currently `", '`', gating_at);

    let engine_docs = read_workspace_file("docs/ENGINE.md");
    let docs_version = extract_after(&engine_docs, "min_launcher_version = \"", '"', 0);

    assert_eq!(
        changelog_version, meta_version,
        "CHANGELOG.md Unreleased gating bullet must name the engine-meta.toml min_launcher_version"
    );
    assert_eq!(
        docs_version, meta_version,
        "docs/ENGINE.md must name the engine-meta.toml min_launcher_version"
    );
}
