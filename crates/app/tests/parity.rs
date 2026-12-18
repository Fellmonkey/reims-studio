//! Declared platform parity: OS/architecture divergence, pure functions
//! hidden behind `cfg` gates and duplicated gated bodies.
//!
//! The manifest at the workspace root is the source of truth: every
//! intentional divergence carries a reason, and the pure-gated function
//! budget is an exact count. The report printed on failure names the file
//! and line for each finding.

fn workspace_root() -> std::path::PathBuf {
    reims_testkit::workspace_root(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn platform_parity_is_declared() {
    let report = reims_testkit::parity::check(&workspace_root());
    assert!(report.is_clean(), "{report}");
}
