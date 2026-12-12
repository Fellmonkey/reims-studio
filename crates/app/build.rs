//! Embeds the Windows icon and the UTF-8 / longPathAware manifest into the
//! launcher. `embed-resource` links the resources without the classic
//! `rc.exe` resource pipeline, staging the files in `OUT_DIR` (a space-free
//! path) because `rc.exe` misbehaves with spaces.
//!
//! Also stages the prebuilt x86_64 macOS guest binaries (`guest-agent`,
//! `wingeom`, `overlayd`) from `assets-prebuilt/` (gitignored) into
//! `OUT_DIR` for the `include_bytes!` constants in `vm.rs`. The release
//! pipeline downloads the macOS build artifacts there before building the
//! launcher; a missing asset (plain dev build) stages an empty placeholder
//! so compilation succeeds, and `prepare_guest_agent` then fails with a
//! clear "not bundled" error instead of installing silently.

// The resource embedding below is Windows-only. Declaring the expectation
// unconditionally makes Linux CI fail with `unfulfilled_lint_expectations`.
#![cfg_attr(
    windows,
    expect(clippy::expect_used, reason = "build scripts fail loudly")
)]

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
    // Create the (gitignored) dir when absent so the directory watch below
    // exists in a fresh checkout and a later-dropped binary reruns us.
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
    match std::env::var("OUT_DIR") {
        Ok(out) => stage_guest_binaries(&root, &out.replace('\\', "/")),
        Err(error) => {
            println!("cargo:warning=OUT_DIR unavailable ({error}); guest binaries not staged")
        }
    }
}
