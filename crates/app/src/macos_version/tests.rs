//! Selector parsing, family mapping, offered list and form validation.

use super::{
    MARKETING_NAMES, MacOsVersion, MacOsVersionError, default_vm_name, installable_offline,
    installable_online, marketing_name, name_for_release, newer_than_bundled_supports,
    newest_supported_family, offered_versions, release_for_name, supports_macos_range,
};
use crate::InstallerKind;
use crate::i18n::Locale;

const ALL_FAMILIES: [&str; 9] = [
    "tahoe",
    "sequoia",
    "sonoma",
    "ventura",
    "monterey",
    "big-sur",
    "catalina",
    "mojave",
    "high-sierra",
];

/// `(value, label)` for every family the bundled online installer lists:
/// the values stay raw selectors, the labels carry the family number.
const DECORATED_FAMILIES: [(&str, &str); 9] = [
    ("tahoe", "tahoe (26)"),
    ("sequoia", "sequoia (15)"),
    ("sonoma", "sonoma (14)"),
    ("ventura", "ventura (13)"),
    ("monterey", "monterey (12)"),
    ("big-sur", "big-sur (11)"),
    ("catalina", "catalina (10.15)"),
    ("mojave", "mojave (10.14)"),
    ("high-sierra", "high-sierra (10.13)"),
];

#[test]
fn parses_every_accepted_form_and_normalizes_spelling() {
    let cases = [
        ("latest", "latest"),
        (" LATEST ", "latest"),
        ("tahoe", "tahoe"),
        ("Tahoe", "tahoe"),
        ("  TAhoe  ", "tahoe"),
        ("big-sur", "big-sur"),
        ("BIG-SUR", "big-sur"),
        ("26", "26"),
        (" 26 ", "26"),
        ("026", "26"),
        ("26.4", "26.4"),
        ("26.4.1", "26.4.1"),
        (" 26.04 ", "26.4"),
        ("macOS 26.4", "26.4"),
        ("macos 26.4.1", "26.4.1"),
        ("macOS Tahoe", "tahoe"),
        ("25G83", "25G83"),
        ("26B131", "26B131"),
        ("26AB12", "26AB12"),
    ];
    for (input, expected) in cases {
        assert_eq!(
            MacOsVersion::normalize(input).expect("valid selector"),
            expected,
            "input {input:?}"
        );
    }
}

#[test]
fn build_ids_are_not_confused_with_names_or_releases() {
    assert_eq!(
        MacOsVersion::parse("25G83").expect("build"),
        MacOsVersion::Build(String::from("25G83"))
    );
    assert_eq!(
        MacOsVersion::parse("tahoe").expect("name"),
        MacOsVersion::Name(String::from("tahoe"))
    );
    assert_eq!(
        MacOsVersion::parse("26.4").expect("release"),
        MacOsVersion::Release {
            major: 26,
            minor: 4,
            patch: None,
        }
    );
    assert_eq!(
        MacOsVersion::parse("26.4.1").expect("release"),
        MacOsVersion::Release {
            major: 26,
            minor: 4,
            patch: Some(1),
        }
    );
}

#[test]
fn rejects_malformed_selectors() {
    for input in [
        "",
        "   ",
        "bogus",
        "macos",
        "26.x",
        "26.",
        ".4",
        "26.4.1.2",
        "26-4",
        "26.4+",
        "26.4-Beta",
        "25g83",
        "25G",
        "G83",
        "26G",
        "25G83x",
        "tahoe 26",
        "big sur",
    ] {
        assert!(
            MacOsVersion::parse(input).is_err(),
            "{input:?} must be rejected"
        );
    }
}

#[test]
fn error_names_every_accepted_form() {
    let error = MacOsVersion::parse("bogus").expect_err("invalid");
    let text = error.to_string();
    for form in ["latest", "tahoe", "26", "26.4", "26.4.1", "25G83", "bogus"] {
        assert!(text.contains(form), "{text}");
    }
}

#[test]
fn range_comparison_covers_releases_majors_exact_and_prerelease() {
    let cases = [
        ("26.4+", "26.4", true),
        ("26.4+", "26.4.0", true),
        ("26.4+", "26.4.1", true),
        ("26.4+", "26.3", false),
        ("26.4+", "26", false),
        ("26.4+", "27.1", true),
        ("26.4.1+", "26.4", false),
        ("26.4.1+", "26.4.1", true),
        ("26.4.1+", "26.4.2", true),
        ("26.4", "26.4", true),
        ("26.4", "26.4.1", false),
        ("26.4", "26.4.0", false),
        ("26.4", "26.5", false),
        ("26", "26", true),
        ("26", "26.0", false),
        ("26.4.1", "26.4.1", true),
        ("26.4.1", "26.4", false),
        ("26.4-Beta", "26.4-beta", true),
        ("26.4-Beta", "26.4", false),
        ("26.4-Beta", "26.4.1", false),
        ("26.4-beta.1", "26.4-beta.1", true),
        ("26.4-beta.1", "26.4-beta", false),
        ("26.4-beta.1", "26.4", false),
        ("garbage+", "26.4", false),
        ("garbage", "26.4", false),
        ("garbage", "latest", false),
        ("garbage+", "tahoe", false),
        ("", "latest", false),
        ("26.4+", "garbage", false),
    ];
    for (range, version, expected) in cases {
        assert_eq!(
            supports_macos_range(range, version),
            expected,
            "range {range:?} version {version:?}"
        );
    }
}

#[test]
fn opaque_selectors_pass_through_range_checks() {
    for range in ["26.4+", "26.4", "26.4-Beta"] {
        for version in ["latest", "tahoe", "Tahoe", "25G83"] {
            assert!(
                supports_macos_range(range, version),
                "range {range:?} version {version:?}"
            );
        }
    }
}

#[test]
fn a_marketing_name_is_checked_against_its_release_family() {
    let cases = [
        ("26.4+", "tahoe", true),
        ("26.4+", "catalina", false),
        ("26.4+", "sequoia", false),
        ("15+", "tahoe", true),
        ("15+", "sequoia", true),
        ("26.4", "tahoe", true),
        ("26.4", "sequoia", false),
        ("26", "tahoe", true),
        ("10.15", "catalina", true),
        ("10.14", "catalina", false),
        ("10", "catalina", true),
        ("26.4-Beta", "tahoe", true),
        ("26.4-Beta", "big-sur", false),
        ("10.15+", "mojave", false),
        ("10.13+", "catalina", true),
    ];
    for (range, version, expected) in cases {
        assert_eq!(
            supports_macos_range(range, version),
            expected,
            "range {range:?} version {version:?}"
        );
    }
}

#[test]
fn the_name_tables_agree_in_both_directions() {
    for name in MARKETING_NAMES {
        let known = release_for_name(name).unwrap_or_else(|| panic!("{name:?}"));
        assert_eq!(name_for_release(known.major, known.minor), Some(*name));
    }
}

fn range_engine(range: &str) -> reims_core::prelude::EngineRelease {
    let mut engine = reims_testkit::release();
    engine.supported_macos_range = range.to_owned();
    engine
}

#[test]
fn engine_range_predicate_uses_full_x_y_z_comparison() {
    let plus = range_engine("26.4+");
    assert!(supports_macos_range(&plus.supported_macos_range, "26.4"));
    assert!(supports_macos_range(&plus.supported_macos_range, "26.4.1"));
    assert!(supports_macos_range(&plus.supported_macos_range, "27.1"));
    assert!(!supports_macos_range(&plus.supported_macos_range, "26.3"));
    assert!(supports_macos_range(&plus.supported_macos_range, "tahoe"));
    assert!(supports_macos_range(&plus.supported_macos_range, "latest"));
    assert!(supports_macos_range(&plus.supported_macos_range, "25G83"));
    let exact = range_engine("26.4");
    assert!(supports_macos_range(&exact.supported_macos_range, "26.4"));
    assert!(!supports_macos_range(
        &exact.supported_macos_range,
        "26.4.1"
    ));
    assert!(!supports_macos_range(&exact.supported_macos_range, "26.5"));
    let prerelease = range_engine("26.4-Beta");
    assert!(supports_macos_range(
        &prerelease.supported_macos_range,
        "26.4-beta"
    ));
    assert!(!supports_macos_range(
        &prerelease.supported_macos_range,
        "26.4"
    ));
    assert!(!supports_macos_range(
        &prerelease.supported_macos_range,
        "garbage"
    ));
}

fn values(offered: &[(String, String)]) -> Vec<String> {
    offered.iter().map(|(value, _)| value.clone()).collect()
}

fn count(values: &[String], wanted: &str) -> usize {
    values
        .iter()
        .filter(|value| value.as_str() == wanted)
        .count()
}

/// Round-trips every offered value through the wizard's online request:
/// `installer_version` must produce a VERSION the bundled `reims-util`
/// accepts (`latest`, a listed name, or a numeric release inside a listed
/// family). A fabricated `27.x` or an online build id fails here.
fn assert_online_round_trip(offered: &[String]) {
    for value in offered {
        let requested = crate::installer::installer_version(value);
        assert!(
            installable_online(&requested),
            "{value:?} reaches online-installer as {requested:?}, which reims-util refuses"
        );
        assert!(
            requested != "27.0" && !requested.starts_with("27."),
            "{value:?} reaches online-installer as {requested:?}"
        );
    }
}

#[test]
fn offered_versions_list_every_family_decorated_and_round_trip() {
    assert_eq!(MARKETING_NAMES, ALL_FAMILIES);
    for current in ["26.4", "15.2", "sequoia", "latest", ""] {
        let offered = offered_versions(current);
        let offered_values = values(&offered);
        for (family, label) in DECORATED_FAMILIES {
            assert_eq!(
                count(&offered_values, family),
                1,
                "family {family:?} missing or duplicated for {current:?}: {offered_values:?}"
            );
            let shown = offered
                .iter()
                .find(|(value, _)| value == family)
                .map(|(_, label)| label.as_str());
            assert_eq!(shown, Some(label), "label for {family:?}");
        }
        // `latest` is accepted input but no longer suggested; it only shows
        // when it is the current value.
        assert_eq!(
            count(&offered_values, "latest"),
            usize::from(current == "latest"),
            "{offered_values:?}"
        );
        assert!(
            offered_values
                .iter()
                .all(|value| value != "27.0" && !value.starts_with("27.")),
            "no fabricated major: {offered_values:?}"
        );
        // The engine's old `26.4` minimum entry is gone: 26.4 appears only
        // as the kept current value, never as a seeded suggestion.
        let empty = values(&offered_versions(""));
        assert_eq!(empty.len(), 9, "{empty:?}");
        assert!(
            !empty.contains(&String::from("26.4")),
            "no engine-minimum entry: {empty:?}"
        );
        assert!(offered[..9].iter().all(|(value, label)| value != label));
        assert_eq!(
            offered,
            offered_versions(current),
            "deterministic for {current:?}"
        );
        assert_online_round_trip(&offered_values);
    }
}

#[test]
fn offered_versions_never_include_a_saved_value_outside_the_families() {
    for current in ["27.0", "27.5", "10.12", "10", "25G83", "bogus", "  "] {
        let offered = offered_versions(current);
        let offered_values = values(&offered);
        assert_eq!(
            offered_values.len(),
            9,
            "current {current:?}: {offered_values:?}"
        );
        let normalized = current.trim().to_ascii_lowercase();
        assert!(
            !offered_values.contains(&normalized),
            "current {current:?} must not be offered: {offered_values:?}"
        );
        for (family, label) in DECORATED_FAMILIES {
            assert_eq!(count(&offered_values, family), 1, "{offered_values:?}");
            let shown = offered
                .iter()
                .find(|(value, _)| value == family)
                .map(|(_, label)| label.as_str());
            assert_eq!(shown, Some(label));
        }
        assert_online_round_trip(&offered_values);
    }
}

#[test]
fn offered_versions_keep_an_installable_current_value_once() {
    let offered = offered_versions(" 15.2 ");
    let offered_values = values(&offered);
    assert_eq!(count(&offered_values, "15.2"), 1, "{offered_values:?}");
    assert_eq!(offered_values.last().map(String::as_str), Some("15.2"));
    assert_eq!(
        offered.last().map(|(_, label)| label.as_str()),
        Some("15.2")
    );
    assert_eq!(offered_values.len(), 10, "{offered_values:?}");

    for (current, normalized) in [
        ("tahoe", "tahoe"),
        (" Tahoe ", "tahoe"),
        ("26", "26"),
        ("26.4.1", "26.4.1"),
        ("latest", "latest"),
        ("10.15.7", "10.15.7"),
    ] {
        let offered = values(&offered_versions(current));
        assert_eq!(
            count(&offered, normalized),
            1,
            "current {current:?}: {offered:?}"
        );
        assert_online_round_trip(&offered);
    }
    // A build id is offline-only, so the online list omits it.
    let build = values(&offered_versions("25G83"));
    assert_eq!(count(&build, "25G83"), 0, "{build:?}");
    assert_online_round_trip(&build);
}

#[test]
fn online_and_offline_installable_rules_follow_each_installer() {
    for value in [
        "latest",
        "tahoe",
        "big-sur",
        "high-sierra",
        "26",
        "26.4",
        "26.4.1",
        "15",
        "15.2",
        "10.15",
        "10.15.7",
        "10.14",
        "10.13",
    ] {
        assert!(installable_online(value), "{value:?} online");
    }
    for value in [
        "11", "11.7.10", "12.0", "15.2", "25", "25.0", "26", "26.4", "26.4.1",
    ] {
        assert!(installable_offline(value), "{value:?} offline");
    }
    // 10.13-10.15 are online-only; the tool's offline help documents 11-26,
    // and it accepts `latest` and family names for those families.
    for value in [
        "high-sierra",
        "10.15",
        "10.15.7",
        "10.14",
        "10.13",
        "27.0",
        "27.5",
        "10.12",
        "10",
        "bogus",
        "",
    ] {
        assert!(!installable_offline(value), "{value:?} offline");
    }
    for value in ["latest", "tahoe", "sequoia", "big-sur"] {
        assert!(installable_offline(value), "{value:?} offline");
    }
    assert!(installable_online("10.15"));
    assert!(!installable_offline("10.15"));
    assert!(!installable_online("25G83"));
    assert!(installable_offline("25G83"));
    assert!(installable_offline("26B131"));
    for value in ["27.0", "27.5", "10.12", "10", "25", "25G83", "bogus", ""] {
        assert!(!installable_online(value), "{value:?} online");
    }
}

#[test]
fn form_validation_checks_installability_not_the_engine_range() {
    let online = InstallerKind::Online;
    for value in [
        "26.4", "26.4.1", "26.3", "15.2", "sequoia", "catalina", "10.15", "latest",
    ] {
        assert!(
            crate::vm::macos_version_supported(online, value),
            "{value:?} must stay selectable"
        );
        assert!(
            crate::vm::macos_version_error(online, value, Locale::ENGLISH).is_none(),
            "{value:?} must not be a form error"
        );
    }
    for value in ["27.0", "27.5", "10.12", "25", "25G83"] {
        assert!(
            !crate::vm::macos_version_supported(online, value),
            "{value:?} is not installable online"
        );
    }
    // 15.2 stays selectable below the engine's advisory 26.4+ range.
    assert!(crate::vm::macos_version_supported(online, "15.2"));
    let error = crate::vm::macos_version_error(online, "27.0", Locale::ENGLISH)
        .expect("27.0 is a form error");
    assert!(error.contains("27.0"), "{error}");
    assert!(error.contains("Apple Silicon"), "{error}");
    assert!(error.contains(&newest_supported_family()), "{error}");
    assert!(error.contains("tahoe (26)"), "{error}");
    assert!(!error.contains("does not exist"), "{error}");

    let build_error = crate::vm::macos_version_error(online, "25G83", Locale::ENGLISH)
        .expect("build id online is a form error");
    assert!(build_error.contains("25G83"), "{build_error}");
    assert!(build_error.contains("offline"), "{build_error}");
    assert!(build_error.contains("tahoe (26)"), "{build_error}");
}

#[test]
fn newer_than_bundled_supports_names_only_real_releases_past_the_newest_family() {
    for newer in ["27", "27.0", "27.5", "28.1"] {
        assert!(newer_than_bundled_supports(newer), "{newer:?}");
    }
    for listed in [
        "26", "26.4", "26.4.1", "15.2", "10.13", "tahoe", "latest", "25G83",
    ] {
        assert!(!newer_than_bundled_supports(listed), "{listed:?}");
    }
}

#[test]
fn form_validation_accepts_build_ids_offline_and_keeps_their_case() {
    let offline = InstallerKind::Offline;
    for value in ["25G83", "26B131", "11", "15.2", "26", "26.4", "26.4.1"] {
        assert!(
            crate::vm::macos_version_supported(offline, value),
            "{value:?} offline"
        );
        assert!(
            crate::vm::macos_version_error(offline, value, Locale::ENGLISH).is_none(),
            "{value:?} offline"
        );
    }
    // 10.15 and the other 10.x releases are online-only; the tool's offline
    // help documents 11-26. Names and latest resolve inside that range.
    assert!(crate::vm::macos_version_supported(
        InstallerKind::Online,
        "10.15"
    ));
    for value in ["10.15", "10.14", "10.13"] {
        assert!(
            !crate::vm::macos_version_supported(offline, value),
            "{value:?} offline"
        );
    }
    for value in ["tahoe", "sequoia", "latest"] {
        assert!(
            crate::vm::macos_version_supported(offline, value),
            "{value:?} offline"
        );
    }
    assert!(!crate::vm::macos_version_supported(offline, "27.0"));
    let error = crate::vm::macos_version_error(offline, "27.0", Locale::ENGLISH)
        .expect("27.0 is a form error offline");
    assert!(error.contains("27.0"), "{error}");
    assert!(error.contains("Apple Silicon"), "{error}");
    assert!(error.contains("tahoe (26)"), "{error}");
    assert!(!error.contains("does not exist"), "{error}");
    assert_eq!(crate::installer::installer_version("25G83"), "25G83");

    // Empty and malformed values stay on the generic form reason.
    for value in ["", "  ", "bogus", "25g83"] {
        assert!(
            !crate::vm::macos_version_supported(offline, value),
            "{value:?}"
        );
        assert!(
            crate::vm::macos_version_error(offline, value, Locale::ENGLISH).is_none(),
            "{value:?}"
        );
    }
    // A custom image accepts any parsed selector, whatever it names.
    for value in ["26.4", "tahoe", "latest", "10.15", "25G83", "27.0"] {
        assert!(
            crate::vm::macos_version_supported(InstallerKind::Custom, value),
            "{value:?} custom"
        );
    }
    assert!(crate::vm::macos_version_supported(
        InstallerKind::ExistingDisk,
        ""
    ));
}

#[test]
fn marketing_name_maps_releases_names_and_leaves_the_rest_unnamed() {
    let cases = [
        ("26", Some("tahoe")),
        ("26.4", Some("tahoe")),
        ("26.4.1", Some("tahoe")),
        ("macOS 26.6.2", Some("tahoe")),
        ("Tahoe", Some("tahoe")),
        ("15.3", Some("sequoia")),
        ("14", Some("sonoma")),
        ("13.7.1", Some("ventura")),
        ("12.0", Some("monterey")),
        ("11.7.10", Some("big-sur")),
        ("10.15", Some("catalina")),
        ("10.15.7", Some("catalina")),
        ("10.14.6", Some("mojave")),
        ("10.13", Some("high-sierra")),
        ("big-sur", Some("big-sur")),
        ("latest", None),
        ("25G83", None),
        ("27.0", None),
        ("10", None),
        ("10.12", None),
        ("bogus", None),
        ("", None),
    ];
    for (input, expected) in cases {
        assert_eq!(marketing_name(input), expected, "input {input:?}");
    }
}

#[test]
fn marketing_names_agree_with_the_installer_slug_table() {
    // Both tables name the same majors: `installer_version` produces the
    // `reims-util online-installer` slug, `marketing_name` the VM-name
    // suffix, and neither may drift from the other.
    for (version, slug) in [
        ("26.4", "tahoe"),
        ("26.4.1", "tahoe"),
        ("15", "sequoia"),
        ("15.5", "sequoia"),
        ("14.2", "sonoma"),
        ("13.0", "ventura"),
        ("12.1", "monterey"),
        ("11.6", "big-sur"),
        ("10.15", "catalina"),
        ("10.15.7", "catalina"),
        ("10.14", "mojave"),
        ("10.14.6", "mojave"),
        ("10.13", "high-sierra"),
    ] {
        assert_eq!(crate::installer::installer_version(version), slug);
        assert_eq!(marketing_name(version), Some(slug), "{version:?}");
    }
}

#[test]
fn default_vm_name_follows_the_marketing_name() {
    for (version, expected) in [
        ("26.4", "macos-tahoe"),
        ("26.4.1", "macos-tahoe"),
        ("tahoe", "macos-tahoe"),
        ("15.2", "macos-sequoia"),
        ("14", "macos-sonoma"),
        ("10.15.7", "macos-catalina"),
        ("11", "macos-big-sur"),
        ("27.0", "macos"),
        ("latest", "macos"),
        ("25G83", "macos"),
        ("", "macos"),
        ("bogus", "macos"),
    ] {
        assert_eq!(default_vm_name(version), expected, "version {version:?}");
    }
    // The wizard's seeded `tahoe` names the same VM the launcher's
    // default points at, so an untouched name reads as the default.
    assert_eq!(default_vm_name("tahoe"), reims_engine_mgr::DEFAULT_VM);
}

#[test]
fn default_selector_spelling_is_canonical() {
    assert_eq!(
        MacOsVersion::normalize(" Tahoe ").expect("default selector"),
        "tahoe"
    );
    assert_eq!(
        MacOsVersion::normalize("macOS 26.4").expect("release spelling"),
        "26.4"
    );
}

#[test]
fn error_type_is_std_error() {
    fn assert_error<T: std::error::Error + Send + Sync + 'static>() {}
    assert_error::<MacOsVersionError>();
}
