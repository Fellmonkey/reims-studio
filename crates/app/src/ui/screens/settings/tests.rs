//! Tests for the settings screen renderers.

use reims_core::prelude::GraphicsMode;
use reims_platform::Level;
use std::time::Instant;

use super::ago;
use super::vm_cards::{GRAPHICS_OPTIONS, GraphicsOption, graphics_selector_value};
use crate::i18n::Locale;
use crate::ui::screens::setup::configure::{macos_label_stacks, macos_version_options};

fn macos_engine(range: &str) -> reims_core::prelude::EngineRelease {
    let mut engine = reims_testkit::release();
    engine.supported_macos_range = range.to_owned();
    engine
}

/// Values of the `(value, label)` suggestion pairs.
fn values(options: Vec<(String, String)>) -> Vec<String> {
    options.into_iter().map(|(value, _)| value).collect()
}

#[test]
fn macos_version_options_follow_the_engine_range() {
    let engine = macos_engine("26.4+");
    let options = values(macos_version_options(Some(&engine), "26.4"));
    assert_eq!(options.first().map(String::as_str), Some("26.4"));
    assert!(options.iter().any(|version| version == "26.5"));
    assert!(options.iter().any(|version| version == "27.0"));
    assert!(options.iter().any(|version| version == "latest"));
    assert!(options.len() <= 13, "{options:?}");
    assert_eq!(options.last().map(String::as_str), Some("latest"));
}

#[test]
fn macos_version_options_keep_a_current_value_outside_the_range() {
    let engine = macos_engine("26.4+");
    let options = values(macos_version_options(Some(&engine), "tahoe"));
    assert!(
        options.iter().any(|version| version == "tahoe"),
        "{options:?}"
    );
    assert_eq!(options.last().map(String::as_str), Some("tahoe"));
    // A current value already covered by the derived list is not duplicated.
    let options = values(macos_version_options(Some(&engine), "latest"));
    assert_eq!(
        options
            .iter()
            .filter(|version| *version == "latest")
            .count(),
        1
    );
}

#[test]
fn macos_version_options_handle_exact_ranges_and_no_engine() {
    let engine = macos_engine("26.4");
    assert_eq!(
        values(macos_version_options(Some(&engine), "")),
        vec![String::from("26.4"), String::from("latest")]
    );
    assert_eq!(
        values(macos_version_options(None, "26.6.2")),
        vec![String::from("latest"), String::from("26.6.2")]
    );
}

#[test]
fn macos_version_label_stacks_above_the_input_in_rtl() {
    let arabic = Locale::from_tag("ar").expect("arabic registered");
    assert!(arabic.is_rtl());
    assert!(macos_label_stacks(arabic.is_rtl()));
    assert!(!macos_label_stacks(Locale::ENGLISH.is_rtl()));
}

#[test]
fn disk_cache_windows_warning_fires_only_on_windows_without_native_aio() {
    use super::disk_cache_windows_warning;

    assert!(disk_cache_windows_warning(false, true));
    assert!(!disk_cache_windows_warning(true, true));
    assert!(!disk_cache_windows_warning(false, false));
    assert!(!disk_cache_windows_warning(true, false));
}

#[test]
fn ages_are_readable_and_never_negative() {
    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    assert_eq!(ago(None, &tr), "not run yet");
    assert_eq!(ago(Some(Instant::now()), &tr), "just now");
    assert_eq!(
        ago(
            Some(Instant::now() - std::time::Duration::from_secs(125)),
            &tr
        ),
        "2 min ago"
    );
    assert_eq!(
        ago(
            Some(Instant::now() - std::time::Duration::from_secs(7_300)),
            &tr
        ),
        "2 h ago"
    );
}

#[test]
fn finding_levels_are_counted_once() {
    let report = reims_platform::PreflightReport {
        findings: vec![reims_platform::Finding {
            code: "gpu",
            level: Level::Warning,
            variant: "",
            params: Vec::new(),
            message: String::from("warning"),
        }],
        disable_video_decode: false,
        allow_wgpu: true,
        gpu_selection: reims_platform::GpuSelection::Default,
    };
    let (blockers, warnings, passed) = report.counts();
    assert_eq!((blockers, warnings, passed), (0, 1, 0));
}

#[test]
fn graphics_selector_never_masks_lavapipe_as_reims() {
    // The highlighted value is the saved mode verbatim: a saved
    // lavapipe highlights the lavapipe tab, not Reims.
    for mode in [
        GraphicsMode::Reims,
        GraphicsMode::SvgaSafe,
        GraphicsMode::Lavapipe,
    ] {
        assert_eq!(graphics_selector_value(mode), mode, "{mode:?}");
    }
}

#[test]
fn graphics_options_offer_only_the_modes_the_engine_accepts() {
    let modes: Vec<GraphicsMode> = GRAPHICS_OPTIONS
        .iter()
        .map(|option: &GraphicsOption| option.mode)
        .collect();
    assert_eq!(
        modes,
        vec![
            GraphicsMode::Reims,
            GraphicsMode::SvgaSafe,
            GraphicsMode::Lavapipe
        ]
    );
    // Exactly the two modes with a `reims-ctl --graphics` value
    // are selectable; lavapipe (no ctl value) is indicator-only.
    let selectable: Vec<GraphicsMode> = GRAPHICS_OPTIONS
        .iter()
        .filter(|option| option.selectable)
        .map(|option| option.mode)
        .collect();
    assert_eq!(
        selectable,
        vec![GraphicsMode::Reims, GraphicsMode::SvgaSafe]
    );
    for option in &GRAPHICS_OPTIONS {
        assert_eq!(
            option.selectable,
            option.mode.ctl_value().is_some(),
            "{:?} selectable iff the engine accepts it end to end",
            option.mode
        );
    }
}
