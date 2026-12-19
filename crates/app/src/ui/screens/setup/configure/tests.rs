//! Tests for the Configure step's macOS version field.

use crate::state::Dropdown;
use crate::test_support::boot_with_root;
use crate::{Field, Message, update};

use super::macos_version_options;

/// `(value, label)` for every family the bundled online installer lists:
/// raw selectors as values, numbered labels for display.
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

fn values(options: &[(String, String)]) -> Vec<String> {
    options.iter().map(|(value, _)| value.clone()).collect()
}

#[test]
fn option_list_contains_the_nine_decorated_families() {
    let options = macos_version_options("");
    assert_eq!(options.len(), 9, "{options:?}");
    for (index, (value, label)) in DECORATED_FAMILIES.iter().enumerate() {
        assert_eq!(options[index].0.as_str(), *value, "{options:?}");
        assert_eq!(options[index].1.as_str(), *label, "{options:?}");
    }
    let offered = values(&options);
    assert!(
        !offered
            .iter()
            .any(|value| value == "26.4" || value == "latest" || value.starts_with("27.")),
        "no 26.4 or latest entry and no 27.x: {offered:?}"
    );
}

#[test]
fn saved_current_values_are_kept_only_when_the_online_installer_accepts_them() {
    let numeric = macos_version_options(" 15.2 ");
    assert_eq!(numeric.len(), 10, "{numeric:?}");
    assert_eq!(numeric[9].0, "15.2");
    assert_eq!(numeric[9].1, "15.2");

    // A current family is already in the list; it is not duplicated.
    let family = macos_version_options("Tahoe");
    assert_eq!(family.len(), 9, "{family:?}");
    assert_eq!(
        family[0],
        (String::from("tahoe"), String::from("tahoe (26)"))
    );

    for current in ["27.0", "27.5", "25G83", "10.12", "bogus"] {
        let options = macos_version_options(current);
        assert_eq!(options.len(), 9, "current {current:?}: {options:?}");
        assert!(
            !values(&options).iter().any(|value| value == current),
            "current {current:?} must not be offered: {options:?}"
        );
    }
}

#[test]
fn fresh_install_seeds_tahoe() {
    let directory = tempfile::tempdir().expect("temp dir");
    let studio = boot_with_root(directory.path());
    assert_eq!(studio.form.macos_version, "tahoe");
    assert_eq!(studio.vm.name, "macos-tahoe");
}

#[test]
fn toggle_opens_the_inline_list_and_picking_a_row_stores_the_raw_value() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    assert_eq!(studio.theme.open_dropdown, None);
    let _ = update(&mut studio, Message::ToggleDropdown(Dropdown::MacOsVersion));
    assert_eq!(studio.theme.open_dropdown, Some(Dropdown::MacOsVersion));

    // The row label is decorated (`sequoia (15)`); the value is raw.
    let (raw, label) = macos_version_options(&studio.form.macos_version)
        .into_iter()
        .find(|(value, _)| value == "sequoia")
        .expect("sequoia offered");
    assert_eq!(label, "sequoia (15)");
    let _ = update(&mut studio, Message::Edit(Field::MacVersion, raw.clone()));
    assert_eq!(studio.form.macos_version, raw);
    assert_eq!(studio.form.macos_version, "sequoia");
    assert_eq!(studio.vm.name, "macos-sequoia");
    assert_eq!(studio.theme.open_dropdown, None);
}
