//! Tests for the Configure step's macOS version field.

use reims_core::prelude::EngineRelease;

use super::macos_version_options;

fn engine(range: &str) -> EngineRelease {
    let mut engine = reims_testkit::release();
    engine.supported_macos_range = range.to_owned();
    engine
}

fn values(options: &[(String, String)]) -> Vec<String> {
    options.iter().map(|(value, _)| value.clone()).collect()
}

/// The options `shadcn_iced::combobox` renders for `query`, mirroring its
/// filter rule: a label is kept when it contains the trimmed lowercase
/// query, and the filter only applies while the query differs from the
/// selected option's label.
fn listed(options: &[(String, String)], selected: &str, query: &str) -> Vec<String> {
    let selected_label = options
        .iter()
        .find(|(value, _)| value == selected)
        .map(|(_, label)| label.clone());
    let filter = (!query.is_empty() && Some(query.to_owned()) != selected_label)
        .then(|| query.trim().to_lowercase());
    options
        .iter()
        .filter(|(_, label)| {
            filter
                .as_ref()
                .is_none_or(|filter| label.to_lowercase().contains(filter))
        })
        .map(|(value, _)| value.clone())
        .collect()
}

#[test]
fn a_selected_version_lists_every_suggestion() {
    let engine = engine("26.4+");
    let options = macos_version_options(Some(&engine), "26.4");
    let all = values(&options);
    assert!(all.len() >= 12, "{all:?}");
    assert!(all.contains(&String::from("26.5")), "{all:?}");
    assert!(all.contains(&String::from("27.0")), "{all:?}");
    assert!(all.contains(&String::from("latest")), "{all:?}");
    // The field holds "26.4": the open dropdown still shows the full set
    // instead of only the option matching the text.
    assert_eq!(listed(&options, "26.4", "26.4"), all);
}

#[test]
fn free_form_values_keep_the_full_suggestion_set() {
    let engine = engine("26.4+");
    for current in ["latest", "tahoe", "26", "26.4.1", "25G83", "27.0"] {
        let options = macos_version_options(Some(&engine), current);
        let all = values(&options);
        assert!(
            all.contains(&String::from(current)),
            "{current:?} stays in the list: {all:?}"
        );
        assert_eq!(listed(&options, current, current), all, "{current:?}");
        assert!(
            all.len() >= 12,
            "{current:?} keeps the derived releases: {all:?}"
        );
    }
}

#[test]
fn an_empty_field_offers_the_same_full_set() {
    let engine = engine("26.4+");
    let empty = values(&macos_version_options(Some(&engine), ""));
    let selected = values(&macos_version_options(Some(&engine), "26.4"));
    assert_eq!(empty, selected);
}
