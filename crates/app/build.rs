//! Embeds the Windows icon and the UTF-8 / longPathAware manifest into the
//! launcher. `embed-resource` links the resources without the classic
//! `rc.exe` resource pipeline, staging the files in `OUT_DIR` (a space-free
//! path) because `rc.exe` misbehaves with spaces.

// The resource embedding below is Windows-only. Declaring the expectation
// unconditionally makes Linux CI fail with `unfulfilled_lint_expectations`.
#![cfg_attr(
    windows,
    expect(clippy::expect_used, reason = "build scripts fail loudly")
)]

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
}
