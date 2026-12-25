//! Embeds the Windows icon and the UTF-8 / longPathAware manifest into the
//! launcher. `embed-resource` links the resources without the classic
//! `rc.exe` resource pipeline, staging the files in `OUT_DIR` (a space-free
//! path) because `rc.exe` misbehaves with spaces.
//!
//! Also stages the prebuilt x86_64 macOS guest binaries (`guest-agent`,
//! `wingeom`, `overlayd`) from the committed baseline in `assets-prebuilt/`
//! into `OUT_DIR` for the `include_bytes!` constants in `vm.rs`. Release
//! builds overwrite that baseline with freshly built, signed macOS artifacts
//! before compiling the launcher, so every shipped bundle carries them by
//! default; a checkout with the directory removed stages an empty placeholder
//! so compilation still succeeds, and `prepare_guest_agent` then fails with a
//! clear "not bundled" error instead of installing silently.
//!
//! Finally stamps the `guest-agent` crate's own version into the launcher
//! as `GUEST_AGENT_VERSION` (`crates/app/src/vm/guest.rs` uses it as the
//! version the panel expects the embedded agent to report): the agent is
//! embedded as a prebuilt binary, not linked in, so the launcher's
//! `CARGO_PKG_VERSION` is not its version.

// The resource embedding below is Windows-only. Declaring the expectation
// unconditionally makes Linux CI fail with `unfulfilled_lint_expectations`.
// `not(test)` matters because `src/vm/guest.rs`'s tests include this file
// (a build script has no test target of its own): under `test` `main` is
// compiled out, so no `expect` remains to fulfill the lint.
#![cfg_attr(
    all(windows, not(test)),
    expect(clippy::expect_used, reason = "build scripts fail loudly")
)]
// An included-as-a-module build only uses the manifest parser and its
// fixture tests; the staging helpers are dead there.
#![cfg_attr(test, allow(dead_code))]

/// The guest binaries embedded into the launcher, by `assets-prebuilt/`
/// file name (also the name in `OUT_DIR` and in the guest `share/`).
const GUEST_BINS: [&str; 3] = ["guest-agent", "wingeom", "overlayd"];

/// Copies each `assets-prebuilt/<name>` into `OUT_DIR/<name>` (writing only
/// when the staged bytes would change, so a spurious build-script rerun
/// does not force the app crate to recompile); a missing asset stages an
/// empty placeholder. Intentionally non-panicking: the empty embed is a
/// supported dev-build state surfaced by the launcher at prepare time.
fn stage_guest_binaries(root: &str, out: &str) {
    let assets = format!("{root}/assets-prebuilt");
    // Create the dir when absent so the directory watch below exists in a
    // checkout without the committed baseline and a later-dropped binary
    // reruns us.
    if std::fs::create_dir_all(&assets).is_err() {
        println!("cargo:warning=cannot create {assets}");
    }
    println!("cargo:rerun-if-changed={assets}");
    for name in GUEST_BINS {
        let src = format!("{assets}/{name}");
        let dst = format!("{out}/{name}");
        if std::path::Path::new(&src).is_file() {
            println!("cargo:rerun-if-changed={src}");
        }
        let staged: Vec<u8> = std::fs::read(&src).unwrap_or_default();
        let current: Vec<u8> = std::fs::read(&dst).unwrap_or_default();
        // `!is_file` matters on a fresh OUT_DIR: missing src and missing dst
        // both read as empty, but `include_bytes!` needs the file to exist.
        if (!std::path::Path::new(&dst).is_file() || staged != current)
            && std::fs::write(&dst, &staged).is_err()
        {
            println!("cargo:warning=cannot stage guest binary {name} to {dst}");
        }
        if staged.is_empty() {
            println!(
                "cargo:warning=guest binary {name} not found in {assets}; \
embedding an empty placeholder (the launcher will refuse to prepare a guest \
from this build)"
            );
        }
    }
}

/// How a manifest table declares its `version`.
#[derive(Debug, PartialEq, Eq)]
enum VersionDecl<'a> {
    /// `version = "1.2.3"`.
    Literal(&'a str),
    /// `version.workspace = true` or `version = { workspace = true }`.
    Workspace,
}

/// Whether an inline-table `version` value (`{ workspace = true }`)
/// inherits the workspace version.
fn inherits_workspace(value: &str) -> bool {
    let Some(inner) = value
        .strip_prefix('{')
        .and_then(|value| value.strip_suffix('}'))
    else {
        return false;
    };
    inner.split(',').any(|entry| {
        let Some((key, value)) = entry.split_once('=') else {
            return false;
        };
        key.trim() == "workspace" && value.trim() == "true"
    })
}

/// The `version` declaration of one table (`package` or
/// `workspace.package`) in a `Cargo.toml` text. The manifest shape is
/// fixed by Cargo and a hand parser keeps this build script
/// dependency-free; the fixtures below plus the real-manifest cross-check
/// in `src/vm/guest.rs` (the real TOML parser) catch a misparse.
fn table_version<'a>(cargo_toml: &'a str, table: &str) -> Option<VersionDecl<'a>> {
    let header = format!("[{table}]");
    let mut in_table = false;
    for line in cargo_toml.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_table = line == header;
            continue;
        }
        if !in_table {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.split('#').next().unwrap_or(value).trim();
        if key == "version" {
            if value.starts_with('{') {
                return inherits_workspace(value).then_some(VersionDecl::Workspace);
            }
            return Some(VersionDecl::Literal(
                value.trim_matches(|c| c == '"' || c == '\''),
            ));
        }
        if key == "version.workspace" && value == "true" {
            return Some(VersionDecl::Workspace);
        }
    }
    None
}

/// The guest agent's version: `package_manifest`'s `[package] version`,
/// resolving a workspace inheritance from `[workspace.package]` in
/// `workspace_manifest` when one is supplied. `Err` names exactly what is
/// missing so the build fails with an actionable message.
fn resolve_package_version(
    package_manifest: &str,
    workspace_manifest: Option<&str>,
) -> Result<String, String> {
    match table_version(package_manifest, "package") {
        Some(VersionDecl::Literal(version)) => Ok(version.to_owned()),
        Some(VersionDecl::Workspace) => {
            let workspace = workspace_manifest
                .ok_or("version inherits the workspace, but the workspace manifest was not read")?;
            match table_version(workspace, "workspace.package") {
                Some(VersionDecl::Literal(version)) => Ok(version.to_owned()),
                Some(VersionDecl::Workspace) => Err(String::from(
                    "[workspace.package] version cannot itself inherit the workspace",
                )),
                None => Err(String::from("[workspace.package] has no version")),
            }
        }
        None => Err(String::from("[package] has no version")),
    }
}

/// Reads the guest agent's `[package]` version from its manifest and emits
/// it as `cargo:rustc-env=GUEST_AGENT_VERSION`, plus the
/// `rerun-if-changed` entries that re-stamp when the agent version (or the
/// workspace version it inherits) is bumped alone. Outside a full
/// workspace checkout the manifest is absent: fall back to the launcher's
/// own version with a warning instead of failing a packaged build.
fn stamp_guest_agent_version(root: &str) {
    let manifest = format!("{root}/../guest-agent/Cargo.toml");
    println!("cargo:rerun-if-changed={manifest}");
    let text = match std::fs::read_to_string(&manifest) {
        Ok(text) => text,
        Err(error) => {
            println!(
                "cargo:warning=cannot read {manifest} ({error}); \
                 GUEST_AGENT_VERSION falls back to the launcher version"
            );
            println!(
                "cargo:rustc-env=GUEST_AGENT_VERSION={}",
                std::env::var("CARGO_PKG_VERSION").unwrap_or_default()
            );
            return;
        }
    };
    let workspace_manifest = format!("{root}/../../Cargo.toml");
    let workspace = std::fs::read_to_string(&workspace_manifest).ok();
    if workspace.is_some() {
        println!("cargo:rerun-if-changed={workspace_manifest}");
    }
    match resolve_package_version(&text, workspace.as_deref()) {
        Ok(version) => println!("cargo:rustc-env=GUEST_AGENT_VERSION={version}"),
        Err(error) => panic!("cannot read the guest-agent version from {manifest}: {error}"),
    }
}

#[cfg(not(test))]
fn main() {
    #[cfg(windows)]
    {
        let root = env!("CARGO_MANIFEST_DIR").replace('\\', "/");
        let out = std::env::var("OUT_DIR").expect("OUT_DIR");
        let out = out.replace('\\', "/");

        std::fs::copy(
            format!("{root}/assets/reims-studio.ico"),
            format!("{out}/app.ico"),
        )
        .expect("copy icon.ico");
        std::fs::copy(
            format!("{root}/../../scripts/app.manifest"),
            format!("{out}/app.manifest"),
        )
        .expect("copy app.manifest");

        let rc_path = format!("{out}/app.rc");
        std::fs::write(
            &rc_path,
            format!("1 ICON \"{out}/app.ico\"\n1 24 \"{out}/app.manifest\"\n"),
        )
        .expect("write app.rc");
        embed_resource::compile(&rc_path, embed_resource::NONE)
            .manifest_optional()
            .expect("embed app resources");
    }

    let root = env!("CARGO_MANIFEST_DIR").replace('\\', "/");
    stamp_guest_agent_version(&root);
    match std::env::var("OUT_DIR") {
        Ok(out) => stage_guest_binaries(&root, &out.replace('\\', "/")),
        Err(error) => {
            println!("cargo:warning=OUT_DIR unavailable ({error}); guest binaries not staged")
        }
    }
}

/// Fixture tests for the manifest parser. They execute through the app
/// crate's test binary: `src/vm/guest.rs` includes this file with
/// `#[path]`, because `cargo test` never runs a build script's own tests.
#[cfg(test)]
mod tests {
    use super::resolve_package_version;

    fn package(version_line: &str) -> String {
        format!("[package]\nname = \"reims-guest-agent\"\n{version_line}\n")
    }

    #[test]
    fn literal_version_is_read() {
        assert_eq!(
            resolve_package_version(&package("version = \"1.2.3\" # pinned"), None),
            Ok(String::from("1.2.3"))
        );
    }

    #[test]
    fn workspace_inheritance_resolves_from_the_workspace_manifest() {
        let workspace = "[workspace.package]\nedition = \"2024\"\nversion = \"2.0.0\"\n";
        for inherited in ["version.workspace = true", "version = { workspace = true }"] {
            assert_eq!(
                resolve_package_version(&package(inherited), Some(workspace)),
                Ok(String::from("2.0.0")),
                "{inherited}"
            );
        }
    }

    #[test]
    fn unresolvable_versions_are_clear_errors() {
        assert_eq!(
            resolve_package_version("[package]\nname = \"x\"\n", None),
            Err(String::from("[package] has no version"))
        );
        assert_eq!(
            resolve_package_version(&package("version.workspace = true"), None),
            Err(String::from(
                "version inherits the workspace, but the workspace manifest was not read"
            ))
        );
        assert_eq!(
            resolve_package_version(
                &package("version = { workspace = true }"),
                Some("[workspace]\nmembers = []\n")
            ),
            Err(String::from("[workspace.package] has no version"))
        );
    }
}
