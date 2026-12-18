//! Channel and prerelease-version tests for the launcher updater.
//!
//! A sibling file (declared `#[cfg(test)] mod channel_tests;` in `mod.rs`)
//! keeps the inline test module under the 600-line review ratchet.

use reims_core::prelude::{HostArch, HostOs};

use super::pure::{UpdateChannel, candidate_from_releases, compare_versions, parse_releases};

#[test]
fn prerelease_versions_rank_below_their_release() {
    use std::cmp::Ordering;
    assert_eq!(
        compare_versions("0.7.0-alpha.1", "0.7.0"),
        Some(Ordering::Less)
    );
    assert_eq!(
        compare_versions("0.7.0-alpha.1", "0.7.0-alpha.2"),
        Some(Ordering::Less)
    );
    assert_eq!(
        compare_versions("0.7.0-alpha", "0.7.0-alpha.1"),
        Some(Ordering::Less)
    );
    assert_eq!(
        compare_versions("0.7.0-alpha.2", "0.7.0-beta"),
        Some(Ordering::Less)
    );
    assert_eq!(
        compare_versions("0.7.0", "0.6.9-alpha"),
        Some(Ordering::Greater)
    );
    // Build metadata is ignored, so the two spellings are equal.
    assert_eq!(
        compare_versions("0.7.0+build", "0.7.0"),
        Some(Ordering::Equal)
    );
    assert_eq!(compare_versions("0.10", "0.9.9"), Some(Ordering::Greater));
    assert_eq!(compare_versions("0.7.0-", "0.7.0"), None);
}

#[test]
fn channels_classify_release_tags() {
    assert_eq!(UpdateChannel::of_tag("v0.7.0"), Some(UpdateChannel::Stable));
    assert_eq!(
        UpdateChannel::of_tag("v0.7.0-alpha.1"),
        Some(UpdateChannel::Alpha)
    );
    assert_eq!(
        UpdateChannel::of_tag("0.7.0-dev.20261218"),
        Some(UpdateChannel::Dev)
    );
    // A suffix no channel serves is never offered.
    assert_eq!(UpdateChannel::of_tag("v0.7.0-rc.1"), None);
    assert!(UpdateChannel::Alpha.accepts("v0.7.0-alpha.1"));
    assert!(!UpdateChannel::Stable.accepts("v0.7.0-alpha.1"));
    assert_eq!(
        UpdateChannel::parse(" Development "),
        Some(UpdateChannel::Dev)
    );
    assert_eq!(UpdateChannel::parse("nightly"), None);
    assert_eq!(UpdateChannel::Stable.as_str(), "stable");
    assert_eq!(UpdateChannel::Stable.label(), "Stable");
    assert_eq!(UpdateChannel::Alpha.label(), "Alpha");
}

#[test]
fn release_list_selection_respects_channel_and_orders_prereleases() {
    let assets = serde_json::json!([
        {"name": "reims-studio-windows-x64.exe", "browser_download_url": "https://example.invalid/app.exe", "size": 1},
        {"name": "SHA256SUMS", "browser_download_url": "https://example.invalid/SHA256SUMS", "size": 2}
    ]);
    let release = |tag: &str, extra: serde_json::Value| {
        let mut value = serde_json::json!({"tag_name": tag, "assets": assets});
        value
            .as_object_mut()
            .expect("object")
            .extend(extra.as_object().expect("extra object").clone());
        value
    };
    let releases = serde_json::Value::Array(vec![
        release("v0.8.0", serde_json::json!({"prerelease": false})),
        release("v0.9.0-alpha.1", serde_json::json!({"prerelease": true})),
        release("v0.9.0-alpha.10", serde_json::json!({"prerelease": true})),
        release("v0.9.0-dev.1", serde_json::json!({"prerelease": true})),
        release("v0.9.1-rc.1", serde_json::json!({"prerelease": true})),
        release(
            "v0.10.0-alpha.1",
            serde_json::json!({"prerelease": true, "draft": true}),
        ),
    ]);
    let pick = |channel| {
        candidate_from_releases(
            &releases,
            channel,
            HostOs::Windows,
            HostArch::X86_64,
            "0.7.0",
        )
        .map(|candidate| candidate.version)
    };
    assert_eq!(pick(UpdateChannel::Stable), Some(String::from("0.8.0")));
    assert_eq!(
        pick(UpdateChannel::Alpha),
        Some(String::from("0.9.0-alpha.10"))
    );
    assert_eq!(pick(UpdateChannel::Dev), Some(String::from("0.9.0-dev.1")));
    // Nothing on the channel is newer than the running version.
    assert_eq!(
        candidate_from_releases(
            &releases,
            UpdateChannel::Stable,
            HostOs::Windows,
            HostArch::X86_64,
            "0.8.0"
        )
        .map(|candidate| candidate.version),
        None
    );
    assert!(
        parse_releases("[]", UpdateChannel::Stable, "windows", "x86_64", "0.1.0")
            .expect("valid list")
            .is_none()
    );
    assert!(
        parse_releases(
            "not json",
            UpdateChannel::Alpha,
            "windows",
            "x86_64",
            "0.1.0"
        )
        .is_err()
    );
}
