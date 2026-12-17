//! Tests for the settings screen renderers.

use reims_core::prelude::GraphicsMode;
use reims_platform::Level;
use std::time::Instant;

use super::ago;
use super::vm_cards::{GRAPHICS_OPTIONS, GraphicsOption, graphics_selector_value};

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
