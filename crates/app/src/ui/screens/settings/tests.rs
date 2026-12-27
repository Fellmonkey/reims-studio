//! Tests for the settings screen renderers.

use reims_core::prelude::GraphicsMode;
use reims_platform::Level;
use std::time::Instant;

use super::ago;
use super::vm_cards::{GRAPHICS_OPTIONS, GraphicsOption, graphics_selector_value};
use crate::i18n::Locale;
use crate::ui::screens::setup::configure::{macos_label_stacks, macos_version_options};

/// Values of the `(value, label)` suggestion pairs.
fn values(options: Vec<(String, String)>) -> Vec<String> {
    options.into_iter().map(|(value, _)| value).collect()
}

#[test]
fn macos_version_options_follow_the_installer_families() {
    let options = values(macos_version_options("26.4"));
    assert_eq!(options.first().map(String::as_str), Some("tahoe"));
    for family in [
        "tahoe",
        "sequoia",
        "sonoma",
        "ventura",
        "monterey",
        "big-sur",
        "catalina",
        "mojave",
        "high-sierra",
    ] {
        assert!(
            options.iter().any(|version| version == family),
            "{family:?}: {options:?}"
        );
    }
    assert!(!options.iter().any(|version| version == "latest"));
    // The engine range is advisory: it never fabricates a newer major.
    assert!(!options.iter().any(|version| version.starts_with("27.")));
    assert_eq!(options.len(), 10, "{options:?}");
    assert_eq!(options.last().map(String::as_str), Some("26.4"));
    let decorated = macos_version_options("sequoia");
    let tahoe_label = decorated
        .iter()
        .find(|(value, _)| value == "tahoe")
        .map(|(_, label)| label.as_str());
    assert_eq!(tahoe_label, Some("tahoe (26)"));
}

#[test]
fn macos_version_options_keep_a_current_value_outside_the_range() {
    let options = values(macos_version_options("tahoe"));
    assert_eq!(
        options.iter().filter(|version| *version == "tahoe").count(),
        1,
        "{options:?}"
    );
    // A real family below the engine's 26.4+ range stays selectable and is
    // listed once.
    let below = values(macos_version_options("15.2"));
    assert!(below.iter().any(|version| version == "15.2"), "{below:?}");
    assert_eq!(below.last().map(String::as_str), Some("15.2"));
    // A current `latest` is kept once as the current value (it is no longer
    // a suggested family).
    let options = values(macos_version_options("latest"));
    assert_eq!(
        options
            .iter()
            .filter(|version| *version == "latest")
            .count(),
        1
    );
    // An uninstallable current value is never offered.
    let invalid = values(macos_version_options("27.0"));
    assert!(
        !invalid.iter().any(|version| version == "27.0"),
        "{invalid:?}"
    );
}

#[test]
fn macos_version_options_handle_empty_and_current_values() {
    let empty = values(macos_version_options(""));
    assert_eq!(empty.len(), 9, "{empty:?}");
    assert_eq!(empty.first().map(String::as_str), Some("tahoe"));
    assert_eq!(empty.last().map(String::as_str), Some("high-sierra"));
    let saved = values(macos_version_options("26.6.2"));
    assert_eq!(saved.len(), 10, "{saved:?}");
    assert!(saved.contains(&String::from("tahoe")), "{saved:?}");
    assert_eq!(saved.last().map(String::as_str), Some("26.6.2"));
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

#[test]
fn stream_card_renders_the_package_helper_toggle() {
    use reims_core::prelude::VmConfig;
    let (_root, mut studio) = crate::test_support::test_studio();
    let theme = studio.theme.theme.clone();
    let name = studio.vm.name.clone();
    let mut config = VmConfig::new(name);
    studio.vm_config = None;
    let _ = super::stream::stream_card(&studio, &theme);
    config.pkg_helper = false;
    studio.vm_config = Some(config.clone());
    let _ = super::stream::stream_card(&studio, &theme);
    config.pkg_helper = true;
    studio.vm_config = Some(config);
    let _ = super::stream::stream_card(&studio, &theme);
}

#[test]
fn stream_and_power_cards_render_with_and_without_a_vm() {
    use reims_core::prelude::VmConfig;

    let (_root, mut studio) = crate::test_support::test_studio();
    let theme = studio.theme.theme.clone();
    // Without a saved VM the cards show the explanation instead of controls.
    let _ = super::stream::stream_card(&studio, &theme);
    let _ = super::stream::power_card(&studio, &theme);
    let name = studio.vm.name.clone();
    studio.vm_config = Some(VmConfig::new(name));
    let _ = super::stream::stream_card(&studio, &theme);
    let _ = super::stream::power_card(&studio, &theme);
    studio.vm.launched = true;
    studio.locale.pin(Locale::from_tag("ar").expect("arabic"));
    let _ = super::stream::stream_card(&studio, &theme);
    let _ = super::stream::power_card(&studio, &theme);
}

#[test]
fn host_integration_status_labels_and_tones_cover_every_status() {
    use super::host_integration::{status_key, status_tone};
    use crate::ui::theme::Tone;
    use reims_platform::host_mutations::MutationStatus;

    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
    for status in [
        MutationStatus::Applied,
        MutationStatus::Present,
        MutationStatus::Missing,
        MutationStatus::Stale,
        MutationStatus::Failed,
    ] {
        let key = status_key(&status);
        assert_ne!(tr.format(key), key, "{key} missing from en.ftl");
        assert_eq!(status_tone(&status, true), Tone::Warning);
    }
    assert_eq!(status_tone(&MutationStatus::Failed, false), Tone::Error);
    assert_eq!(status_tone(&MutationStatus::Applied, false), Tone::Success);
}
