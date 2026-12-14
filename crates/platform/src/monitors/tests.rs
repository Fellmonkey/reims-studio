use super::{
    MonitorInfo, apply_work_area, clipped_work_area, connector_name, enumerate_from_sysfs_root,
    enumerate_monitors, monitor_info_from_fields, monitors_from_connected,
    parse_gsettings_scaling_pair, parse_net_workarea, parse_sysfs_modes, parse_xfconf_dpi_scale,
    parse_xfconf_scaling, parse_xfconf_window_scaling_factor, parse_xft_dpi_scale_opt,
    parse_xrandr_output, pick_target_monitor, recommend_resolution,
};

use proptest::prelude::*;

fn monitor(name: &str, width: u32, height: u32, scale_percent: u32, primary: bool) -> MonitorInfo {
    MonitorInfo {
        name: name.to_owned(),
        width,
        height,
        scale_percent,
        primary,
        x: 0,
        y: 0,
        work_width: width,
        work_height: height,
    }
}

#[test]
fn enumerate_never_panics() {
    // On non-Windows CI this is empty; on a Windows host at least the
    // call itself must succeed. Either way the vector is well-formed.
    for found in enumerate_monitors() {
        assert!(!found.name.is_empty() || found.width == 0);
    }
}

#[test]
fn pick_empty_list_is_none() {
    assert!(pick_target_monitor(&[], None).is_none());
    assert!(pick_target_monitor(&[], Some("primary")).is_none());
    assert!(pick_target_monitor(&[], Some("anything")).is_none());
}

#[test]
fn pick_defaults_to_primary() {
    let monitors = vec![
        monitor("DISPLAY2", 1920, 1080, 100, false),
        monitor("DISPLAY1", 2560, 1440, 100, true),
    ];
    assert_eq!(
        pick_target_monitor(&monitors, None).map(|m| m.name),
        Some(String::from("DISPLAY1"))
    );
    assert_eq!(
        pick_target_monitor(&monitors, Some("primary")).map(|m| m.name),
        Some(String::from("DISPLAY1"))
    );
    assert_eq!(
        pick_target_monitor(&monitors, Some("PRIMARY")).map(|m| m.name),
        Some(String::from("DISPLAY1"))
    );
    assert_eq!(
        pick_target_monitor(&monitors, Some("Auto")).map(|m| m.name),
        Some(String::from("DISPLAY1"))
    );
    assert_eq!(
        pick_target_monitor(&monitors, Some("")).map(|m| m.name),
        Some(String::from("DISPLAY1"))
    );
}

#[test]
fn pick_without_primary_falls_back_to_first() {
    let monitors = vec![
        monitor("DISPLAY2", 1920, 1080, 100, false),
        monitor("DISPLAY3", 1920, 1080, 100, false),
    ];
    assert_eq!(
        pick_target_monitor(&monitors, None).map(|m| m.name),
        Some(String::from("DISPLAY2"))
    );
}

#[test]
fn pick_named_target_matches_exactly_and_falls_back() {
    let monitors = vec![
        monitor("DISPLAY1", 1920, 1080, 100, true),
        monitor("DISPLAY2", 1920, 1080, 100, false),
    ];
    assert_eq!(
        pick_target_monitor(&monitors, Some("DISPLAY2")).map(|m| m.name),
        Some(String::from("DISPLAY2"))
    );
    // Missing name falls back to the primary, documented behaviour.
    assert_eq!(
        pick_target_monitor(&monitors, Some("DISPLAY9")).map(|m| m.name),
        Some(String::from("DISPLAY1"))
    );
    // Case differs: not an exact match, so primary fallback applies.
    assert_eq!(
        pick_target_monitor(&monitors, Some("display2")).map(|m| m.name),
        Some(String::from("DISPLAY1"))
    );
}

#[test]
fn recommend_caps_at_3840x2160_preserving_aspect() {
    let advice = recommend_resolution(&monitor("M", 5120, 2880, 100, true));
    assert_eq!((advice.width, advice.height), (3840, 2160));
    let ultrawide = recommend_resolution(&monitor("M", 5120, 1440, 100, true));
    assert_eq!((ultrawide.width, ultrawide.height), (3840, 1080));
    let small = recommend_resolution(&monitor("M", 1920, 1080, 100, true));
    assert_eq!((small.width, small.height), (1920, 1080));
}

#[test]
fn recommend_rounds_down_to_even() {
    let advice = recommend_resolution(&monitor("M", 1921, 1081, 100, true));
    assert_eq!((advice.width, advice.height), (1920, 1080));
}

#[test]
fn recommend_hidpi_threshold_boundary() {
    assert!(!recommend_resolution(&monitor("M", 1920, 1080, 174, true)).hidpi_two_x);
    assert!(recommend_resolution(&monitor("M", 1920, 1080, 175, true)).hidpi_two_x);
    assert!(recommend_resolution(&monitor("M", 1920, 1080, 200, true)).hidpi_two_x);
}

#[test]
fn recommend_zero_size_defaults() {
    let advice = recommend_resolution(&monitor("M", 0, 0, 250, true));
    assert_eq!((advice.width, advice.height), (1920, 1080));
    assert!(!advice.hidpi_two_x);
    let zero_height = recommend_resolution(&monitor("M", 1920, 0, 100, true));
    assert_eq!((zero_height.width, zero_height.height), (1920, 1080));
}

#[test]
fn sysfs_modes_first_valid_line_wins() {
    assert_eq!(
        parse_sysfs_modes("1920x1080\n1280x720\n"),
        Some((1920, 1080))
    );
    // Preferred-mode garbage ahead of a real mode is skipped.
    assert_eq!(
        parse_sysfs_modes("bogus\n0x0\n2560x1440\n"),
        Some((2560, 1440))
    );
    assert_eq!(parse_sysfs_modes(" 3840x2160 \n"), Some((3840, 2160)));
    assert_eq!(parse_sysfs_modes(""), None);
    assert_eq!(parse_sysfs_modes("no modes here\n"), None);
    assert_eq!(parse_sysfs_modes("0x1080\n"), None);
}

#[test]
fn connector_name_strips_card_prefix() {
    assert_eq!(
        connector_name("card0-HDMI-A-1").as_deref(),
        Some("HDMI-A-1")
    );
    assert_eq!(connector_name("card1-eDP-1").as_deref(), Some("eDP-1"));
    assert_eq!(connector_name("card0"), None);
    assert_eq!(connector_name("version"), None);
    assert_eq!(connector_name("card0-"), None);
}

#[test]
fn monitors_from_connected_sorts_stacks_and_marks_primary() {
    let monitors = monitors_from_connected(
        vec![
            (String::from("eDP-1"), (1920, 1080)),
            (String::from("DP-1"), (2560, 1440)),
            (String::from("DP-1"), (800, 600)),
        ],
        100,
    );
    assert_eq!(monitors.len(), 2, "duplicate names collapse");
    assert_eq!(monitors[0].name, "DP-1");
    assert!(monitors[0].primary);
    assert_eq!((monitors[0].x, monitors[0].y), (0, 0));
    assert_eq!(
        (monitors[0].work_width, monitors[0].work_height),
        (2560, 1440)
    );
    assert_eq!(monitors[0].scale_percent, 100);
    assert_eq!(monitors[1].name, "eDP-1");
    assert!(!monitors[1].primary);
    assert_eq!(monitors[1].x, 2560);
    assert!(monitors_from_connected(Vec::new(), 100).is_empty());
}

#[test]
fn sysfs_fake_tree_enumerates_connected_only() {
    // No tempfile dev-dependency in this crate (Cargo.toml is owned
    // elsewhere), so the fixture tree is built by hand under the
    // shared temp dir and removed afterwards.
    let root = std::env::temp_dir().join(format!(
        "reims-platform-monitors-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let make = |connector: &str, status: &str, modes: &str| {
        let dir = root.join(format!("card0-{connector}"));
        std::fs::create_dir_all(&dir).expect("connector dir");
        std::fs::write(dir.join("status"), status).expect("status file");
        std::fs::write(dir.join("modes"), modes).expect("modes file");
    };
    make("eDP-1", "connected\n", "1920x1080\n1280x720\n");
    make("HDMI-A-1", "disconnected\n", "2560x1440\n");
    make("DP-1", "connected\n", "bogus\n2560x1440\n");
    std::fs::create_dir_all(root.join("card0")).expect("card dir");
    std::fs::write(root.join("version"), "1").expect("version file");

    // The caller-resolved scale reaches every sysfs row: the
    // fallback must not report 100% on a scaled (e.g. Wayland)
    // desktop just because `xrandr` was unavailable.
    let monitors = enumerate_from_sysfs_root(&root, 200);
    let _ = std::fs::remove_dir_all(&root);

    assert_eq!(monitors.len(), 2);
    assert!(
        monitors.iter().all(|monitor| monitor.scale_percent == 200),
        "sysfs rows carry the caller's scale"
    );
    assert_eq!(monitors[0].name, "DP-1");
    assert!(monitors[0].primary);
    assert_eq!((monitors[0].width, monitors[0].height), (2560, 1440));
    assert_eq!(monitors[0].x, 0);
    assert_eq!(monitors[1].name, "eDP-1");
    assert_eq!((monitors[1].width, monitors[1].height), (1920, 1080));
    assert_eq!(monitors[1].x, 2560);
}

#[test]
fn sysfs_missing_root_is_empty_not_panic() {
    let missing = std::env::temp_dir().join("reims-platform-no-such-drm-tree");
    assert!(enumerate_from_sysfs_root(&missing, 100).is_empty());
}

#[test]
fn xrandr_parser_handles_geometry_mode_lines_and_disconnected() {
    // Raw string: the leading spaces of the mode lines are load-bearing.
    let text = r#"Screen 0: minimum 320 x 200, current 3840 x 1080, maximum 16384 x 16384
eDP-1 connected primary 1920x1080+0+0 (normal left inverted right x axis y axis) 344mm x 193mm
   1920x1080     60.00*+  59.93
   1280x720      60.00
HDMI-1 connected 1920x1080+1920+0 (normal left inverted right x axis y axis) 527mm x 296mm
   1920x1080     59.96*+
DP-1 disconnected (normal left inverted right x axis y axis)
USB-C-1 connected (normal left inverted right x axis y axis)
   1600x900      60.00*
"#;
    let monitors = parse_xrandr_output(text, 100);
    assert_eq!(monitors.len(), 3);
    assert_eq!(monitors[0].name, "eDP-1");
    assert!(monitors[0].primary);
    assert_eq!((monitors[0].width, monitors[0].height), (1920, 1080));
    assert_eq!((monitors[0].x, monitors[0].y), (0, 0));
    assert_eq!(monitors[1].name, "HDMI-1");
    assert!(!monitors[1].primary);
    assert_eq!(monitors[1].x, 1920);
    // No geometry token on the output line: size came from the
    // current (`*`) mode line below it.
    assert_eq!(monitors[2].name, "USB-C-1");
    assert_eq!((monitors[2].width, monitors[2].height), (1600, 900));
    assert_eq!(monitors[2].scale_percent, 100);
}

#[test]
fn xrandr_parser_marks_first_primary_and_rejects_garbage() {
    let monitors = parse_xrandr_output("HDMI-1 connected 800x600+0+0 (normal)\n", 100);
    assert_eq!(monitors.len(), 1);
    assert!(monitors[0].primary);
    assert!(parse_xrandr_output("", 100).is_empty());
    assert!(parse_xrandr_output("not xrandr output\n", 100).is_empty());
    assert!(
        parse_xrandr_output("DP-9 connected (normal)\n", 100).is_empty(),
        "connected without any mode is dropped"
    );
}

#[test]
fn xrandr_parser_applies_the_given_scale() {
    // The caller passes the Xft.dpi-derived scale; every retained row
    // (geometry or mode-line sized) carries it.
    // Raw string: the leading spaces of the mode line are load-bearing.
    let text = r#"eDP-1 connected 1920x1080+0+0 (normal)
USB-C-1 connected (normal)
   1600x900      60.00*
"#;
    let monitors = parse_xrandr_output(text, 150);
    assert_eq!(monitors.len(), 2);
    assert!(monitors.iter().all(|monitor| monitor.scale_percent == 150));
}

#[test]
fn xft_dpi_maps_to_scale_percent() {
    // The `_opt` parser is the production path (its `None` is the
    // caller's keep-the-fallback signal, exercised below).
    assert_eq!(parse_xft_dpi_scale_opt("Xft.dpi:\t96\n"), Some(100));
    assert_eq!(parse_xft_dpi_scale_opt("Xft.dpi: 144\n"), Some(150));
    assert_eq!(parse_xft_dpi_scale_opt("Xft.dpi: 192\n"), Some(200));
    // Other resources around it do not matter; the first Xft.dpi wins.
    assert_eq!(
        parse_xft_dpi_scale_opt("Xft.antialias: 1\nXft.dpi: 168\nXft.rgba: rgb\n"),
        Some(175)
    );
    assert_eq!(
        parse_xft_dpi_scale_opt("Xft.dpi: 96\nXft.dpi: 192\n"),
        Some(100)
    );
}

#[test]
fn xft_dpi_clamps_and_falls_back() {
    // Clamped to 96..=384 DPI (100%..400%).
    assert_eq!(parse_xft_dpi_scale_opt("Xft.dpi: 48\n"), Some(100));
    assert_eq!(parse_xft_dpi_scale_opt("Xft.dpi: 768\n"), Some(400));
    // Missing, garbage, or non-finite values are `None` (the
    // caller's signal to keep its 100% fallback).
    assert_eq!(parse_xft_dpi_scale_opt(""), None);
    assert_eq!(parse_xft_dpi_scale_opt("Xft.antialias: 1\n"), None);
    assert_eq!(parse_xft_dpi_scale_opt("Xft.dpi: bogus\n"), None);
    assert_eq!(parse_xft_dpi_scale_opt("Xft.dpi: NaN\n"), None);
    assert_eq!(parse_xft_dpi_scale_opt("no colon here\n"), None);
}

#[test]
fn xft_dpi_opt_distinguishes_absent_from_explicit_100() {
    // The gsettings fallback keys off this: an explicit 96 DPI is a
    // real 100% answer, while a missing/garbage value is `None`.
    assert_eq!(parse_xft_dpi_scale_opt("Xft.dpi:\t96\n"), Some(100));
    assert_eq!(parse_xft_dpi_scale_opt("Xft.dpi: 144\n"), Some(150));
    assert_eq!(parse_xft_dpi_scale_opt(""), None);
    assert_eq!(parse_xft_dpi_scale_opt("Xft.antialias: 1\n"), None);
    assert_eq!(parse_xft_dpi_scale_opt("Xft.dpi: bogus\n"), None);
}

#[test]
fn gsettings_scaling_parses_integer_and_uint32_forms() {
    // A lone scaling factor is the pair parser with no text
    // factor (the production path).
    assert_eq!(parse_gsettings_scaling_pair("1", None), Some(100));
    assert_eq!(parse_gsettings_scaling_pair("2", None), Some(200));
    assert_eq!(parse_gsettings_scaling_pair("3\n", None), Some(300));
    assert_eq!(parse_gsettings_scaling_pair("uint32 2", None), Some(200));
    assert_eq!(
        parse_gsettings_scaling_pair(" uint32 2 \n", None),
        Some(200)
    );
    // Past the 400% cap shared with the Xft.dpi path.
    assert_eq!(parse_gsettings_scaling_pair("uint32 8", None), Some(400));
}

#[test]
fn gsettings_scaling_parses_text_factor_floats() {
    assert_eq!(parse_gsettings_scaling_pair("1.25", None), Some(125));
    assert_eq!(parse_gsettings_scaling_pair("1.0", None), Some(100));
    assert_eq!(parse_gsettings_scaling_pair("0.5", None), Some(50));
}

#[test]
fn gsettings_scaling_rejects_garbage() {
    assert_eq!(parse_gsettings_scaling_pair("", None), None);
    assert_eq!(parse_gsettings_scaling_pair("bogus", None), None);
    assert_eq!(parse_gsettings_scaling_pair("uint32", None), None);
    assert_eq!(parse_gsettings_scaling_pair("uint32 bogus", None), None);
    assert_eq!(parse_gsettings_scaling_pair("0", None), None);
    assert_eq!(parse_gsettings_scaling_pair("-1", None), None);
    assert_eq!(parse_gsettings_scaling_pair("NaN", None), None);
    assert_eq!(parse_gsettings_scaling_pair("inf", None), None);
}

#[test]
fn gsettings_scaling_pair_combines_base_and_text_factors() {
    // round(base * text * 100), rounding once on the combined value.
    assert_eq!(
        parse_gsettings_scaling_pair("uint32 2", Some("1.25")),
        Some(250)
    );
    assert_eq!(parse_gsettings_scaling_pair("2", Some("1.25")), Some(250));
    assert_eq!(parse_gsettings_scaling_pair("1", Some("1.333")), Some(133));
    assert_eq!(parse_gsettings_scaling_pair("2", Some("0.5")), Some(100));
}

#[test]
fn gsettings_scaling_pair_defaults_text_factor_and_rejects_bad_base() {
    // Absent/unusable text factor reads as 1.0; an unusable base
    // factor is the caller's keep-100% signal.
    assert_eq!(parse_gsettings_scaling_pair("2", None), Some(200));
    assert_eq!(parse_gsettings_scaling_pair("2", Some("bogus")), Some(200));
    assert_eq!(parse_gsettings_scaling_pair("2", Some("0")), Some(200));
    assert_eq!(parse_gsettings_scaling_pair("bogus", Some("1.25")), None);
    assert_eq!(parse_gsettings_scaling_pair("", None), None);
}

#[test]
fn xfconf_dpi_scale_reuses_xft_clamping() {
    // `96` is the live-verified Xubuntu `/Xft/DPI` value.
    assert_eq!(parse_xfconf_dpi_scale("96\n"), Some(100));
    assert_eq!(parse_xfconf_dpi_scale("144"), Some(150));
    assert_eq!(parse_xfconf_dpi_scale("192\n"), Some(200));
    // Same 96..=384 clamp as the Xft.dpi path (100%..400%).
    assert_eq!(parse_xfconf_dpi_scale("48"), Some(100));
    assert_eq!(parse_xfconf_dpi_scale("768"), Some(400));
    // Empty/garbage/non-finite invent nothing.
    assert_eq!(parse_xfconf_dpi_scale(""), None);
    assert_eq!(parse_xfconf_dpi_scale("bogus"), None);
    assert_eq!(parse_xfconf_dpi_scale("NaN"), None);
    assert_eq!(parse_xfconf_dpi_scale("inf"), None);
}

#[test]
fn xfconf_window_scaling_factor_only_above_one() {
    assert_eq!(parse_xfconf_window_scaling_factor("2"), Some(200));
    assert_eq!(parse_xfconf_window_scaling_factor("2\n"), Some(200));
    assert_eq!(parse_xfconf_window_scaling_factor(" 3 "), Some(300));
    // Capped at 400% like the gsettings path.
    assert_eq!(parse_xfconf_window_scaling_factor("8"), Some(400));
    // Unscaled, zero, negative, and garbage invent nothing; the
    // property is an integer, so a fractional text is not read.
    assert_eq!(parse_xfconf_window_scaling_factor("1"), None);
    assert_eq!(parse_xfconf_window_scaling_factor("0"), None);
    assert_eq!(parse_xfconf_window_scaling_factor("-1"), None);
    assert_eq!(parse_xfconf_window_scaling_factor("1.5"), None);
    assert_eq!(parse_xfconf_window_scaling_factor(""), None);
    assert_eq!(parse_xfconf_window_scaling_factor("bogus"), None);
}

#[test]
fn xfconf_scaling_combines_dpi_and_window_factor() {
    // (dpi text, window-scaling-factor text, expected percent)
    let cases: [(Option<&str>, Option<&str>, Option<u32>); 14] = [
        // Live Xfce sample: baseline DPI 96, factor 2 -> 200.
        (Some("96"), Some("2"), Some(200)),
        // Baseline DPI with no usable >1 factor stands at 100.
        (Some("96"), Some("1"), Some(100)),
        (Some("96"), None, Some(100)),
        (Some("96"), Some("0"), Some(100)),
        // A DPI above 100 wins outright over the factor.
        (Some("144"), Some("2"), Some(150)),
        (Some("192"), Some("1"), Some(200)),
        // Clamped-max DPI wins too.
        (Some("768"), Some("2"), Some(400)),
        // Absent DPI: a >1 factor supplies the scale (capped 400).
        (None, Some("2"), Some(200)),
        (None, Some("8"), Some(400)),
        // Clamped-to-baseline DPI lets the factor override.
        (Some("48"), Some("3"), Some(300)),
        // Garbage DPI reads as absent; the factor still applies.
        (Some("bogus"), Some("2"), Some(200)),
        // Nothing usable invents nothing: keep the next fallback.
        (None, Some("1"), None),
        (None, None, None),
        (Some(""), Some("bogus"), None),
    ];
    for (dpi, factor, expected) in cases {
        assert_eq!(
            parse_xfconf_scaling(dpi, factor),
            expected,
            "case: dpi={dpi:?} factor={factor:?}"
        );
    }
}

#[test]
fn net_workarea_parses_desktop_zero() {
    assert_eq!(
        parse_net_workarea("_NET_WORKAREA(CARDINAL) = 0, 0, 1920, 1040\n"),
        Some((0, 0, 1920, 1040))
    );
    // One quadruple per desktop: only desktop 0 is used.
    assert_eq!(
        parse_net_workarea("_NET_WORKAREA(CARDINAL) = 0, 0, 1920, 1040, 0, 0, 1920, 1040\n"),
        Some((0, 0, 1920, 1040))
    );
    // Negative origins are CARDINALs wrapping a signed coordinate
    // (xprop prints the unsigned value).
    assert_eq!(
        parse_net_workarea("_NET_WORKAREA(CARDINAL) = 4294965376, 0, 1920, 1040\n"),
        Some((-1920, 0, 1920, 1040))
    );
}

#[test]
fn net_workarea_garbage_is_none() {
    assert_eq!(parse_net_workarea(""), None);
    assert_eq!(parse_net_workarea("_NET_WORKAREA:  not found.\n"), None);
    assert_eq!(parse_net_workarea("_NET_WORKAREA(CARDINAL) = 1, 2\n"), None);
    assert_eq!(
        parse_net_workarea("_NET_WORKAREA(CARDINAL) = 1, 2, x, 4\n"),
        None
    );
    assert_eq!(
        parse_net_workarea("_NET_WORKAREA(CARDINAL) = 0, 0, 0, 1040\n"),
        None
    );
}

#[test]
fn work_area_clips_to_the_monitor_mode() {
    let left = monitor("LEFT", 1920, 1080, 100, true);
    let right = MonitorInfo {
        x: 1920,
        ..monitor("RIGHT", 1920, 1080, 100, false)
    };
    // Taskbar at the bottom of a single 1920x1080 screen.
    assert_eq!(clipped_work_area(&left, (0, 0, 1920, 1040)), (1920, 1040));
    // A work area larger than the mode clamps to the mode.
    assert_eq!(clipped_work_area(&left, (0, 0, 3840, 2160)), (1920, 1080));
    // Global work area spanning both screens: each keeps its overlap.
    assert_eq!(clipped_work_area(&right, (0, 0, 3840, 1040)), (1920, 1040));
    assert_eq!(clipped_work_area(&right, (0, 0, 3000, 1040)), (1080, 1040));
    // No overlap keeps the full-mode fallback.
    assert_eq!(clipped_work_area(&right, (0, 0, 1920, 1040)), (1920, 1080));
}

#[test]
fn apply_work_area_replaces_or_keeps_the_full_mode() {
    let mut monitors = vec![
        monitor("LEFT", 1920, 1080, 100, true),
        MonitorInfo {
            x: 1920,
            ..monitor("RIGHT", 1920, 1080, 100, false)
        },
    ];
    apply_work_area(&mut monitors, Some((0, 0, 3840, 1040)));
    assert_eq!(
        (monitors[0].work_width, monitors[0].work_height),
        (1920, 1040)
    );
    assert_eq!(
        (monitors[1].work_width, monitors[1].work_height),
        (1920, 1040)
    );
    // No work area: the full mode stays as parsed.
    apply_work_area(&mut monitors, None);
    assert_eq!(
        (monitors[0].work_width, monitors[0].work_height),
        (1920, 1040)
    );
}

/// The pure Windows field mapping (`monitor_info_from_fields`) is
/// table-tested on every host: device-name NUL handling, current-mode
/// winning over the rect span, negative origins kept, zero/negative
/// spans clamped to 0, and the DPI scale (`round(* 100 / 96)`,
/// 0 -> 100%).
#[test]
fn windows_monitor_mapping_spans_names_and_scale() {
    let device = |name: &str| name.encode_utf16().collect::<Vec<u16>>();
    let mut nul_terminated = device(r"\\.\DISPLAY1");
    nul_terminated.push(0);
    nul_terminated.extend(device("ignored-after-nul"));
    struct Case {
        label: &'static str,
        device_name: Vec<u16>,
        monitor_rect: (i32, i32, i32, i32),
        work_rect: (i32, i32, i32, i32),
        primary: bool,
        dpi_x: u32,
        current_mode: Option<(u32, u32)>,
        expected: MonitorInfo,
    }
    let cases = [
        Case {
            label: "primary, negative origin, mode wins, 144dpi -> 150%",
            device_name: nul_terminated,
            monitor_rect: (-1920, -1080, 0, 0),
            work_rect: (-1920, -1080, 0, -40),
            primary: true,
            dpi_x: 144,
            current_mode: Some((3840, 2160)),
            expected: MonitorInfo {
                name: r"\\.\DISPLAY1".to_owned(),
                width: 3840,
                height: 2160,
                scale_percent: 150,
                primary: true,
                x: -1920,
                y: -1080,
                work_width: 1920,
                work_height: 1040,
            },
        },
        Case {
            label: "no mode falls back to span, no NUL, dpi 0 -> 100%",
            device_name: device(r"\\.\DISPLAY2"),
            monitor_rect: (1920, 0, 3840, 1080),
            work_rect: (1920, 0, 3840, 1080),
            primary: false,
            dpi_x: 0,
            current_mode: None,
            expected: MonitorInfo {
                name: r"\\.\DISPLAY2".to_owned(),
                width: 1920,
                height: 1080,
                scale_percent: 100,
                primary: false,
                x: 1920,
                y: 0,
                work_width: 1920,
                work_height: 1080,
            },
        },
        Case {
            label: "zero and negative spans clamp to 0, empty name, 96dpi -> 100%",
            device_name: vec![0, u16::from(b'A')],
            monitor_rect: (100, 200, 100, 200),
            work_rect: (500, 500, 400, 300),
            primary: false,
            dpi_x: 96,
            current_mode: None,
            expected: MonitorInfo {
                name: String::new(),
                width: 0,
                height: 0,
                scale_percent: 100,
                primary: false,
                x: 100,
                y: 200,
                work_width: 0,
                work_height: 0,
            },
        },
        Case {
            label: "unicode name survives lossy decode, 100dpi rounds to 104%",
            device_name: device(r"\\.\DISPLAYé😀"),
            monitor_rect: (0, 0, 2560, 1440),
            work_rect: (0, 0, 2560, 1400),
            primary: true,
            dpi_x: 100,
            current_mode: None,
            expected: MonitorInfo {
                name: r"\\.\DISPLAYé😀".to_owned(),
                width: 2560,
                height: 1440,
                scale_percent: 104,
                primary: true,
                x: 0,
                y: 0,
                work_width: 2560,
                work_height: 1400,
            },
        },
        Case {
            label: "110dpi rounds to 115% (same rule as the Linux Xft.dpi path)",
            device_name: device(r"\\.\DISPLAY4"),
            monitor_rect: (0, 0, 1920, 1080),
            work_rect: (0, 0, 1920, 1080),
            primary: false,
            dpi_x: 110,
            current_mode: None,
            expected: MonitorInfo {
                name: r"\\.\DISPLAY4".to_owned(),
                width: 1920,
                height: 1080,
                scale_percent: 115,
                primary: false,
                x: 0,
                y: 0,
                work_width: 1920,
                work_height: 1080,
            },
        },
        Case {
            label: "saturating dpi scale does not wrap",
            device_name: device(r"\\.\DISPLAY3"),
            monitor_rect: (0, 0, 1920, 1080),
            work_rect: (0, 0, 1920, 1080),
            primary: false,
            dpi_x: u32::MAX,
            current_mode: None,
            expected: MonitorInfo {
                name: r"\\.\DISPLAY3".to_owned(),
                width: 1920,
                height: 1080,
                scale_percent: u32::MAX / 96,
                primary: false,
                x: 0,
                y: 0,
                work_width: 1920,
                work_height: 1080,
            },
        },
    ];
    for case in cases {
        let mapped = monitor_info_from_fields(
            &case.device_name,
            case.monitor_rect,
            case.work_rect,
            case.primary,
            case.dpi_x,
            case.current_mode,
        );
        assert_eq!(mapped, case.expected, "case: {}", case.label);
    }
}

// Property test for the pure clipping behind `apply_work_area`
// (`clipped_work_area` itself): the clipped work area never exceeds
// the monitor mode, disjoint rectangles keep the full-mode fallback,
// and a positive overlap yields exactly the overlap size. Rectangles
// are generated as bounded tuples so negative origins, zero sizes and
// disjoint layouts all occur.
proptest! {
    #[test]
    fn clipped_work_area_stays_in_bounds_and_falls_back_when_disjoint(
        (mx, my, mw, mh, wx, wy, ww, wh) in (
            -3000..=3000i32,
            -3000..=3000i32,
            0..=3000u32,
            0..=3000u32,
            -3000..=3000i32,
            -3000..=3000i32,
            0..=3000u32,
            0..=3000u32
        ),
    ) {
        let mon = MonitorInfo {
            name: String::new(),
            width: mw,
            height: mh,
            scale_percent: 100,
            primary: false,
            x: mx,
            y: my,
            work_width: mw,
            work_height: mh,
        };
        let (cw, ch) = clipped_work_area(&mon, (wx, wy, ww, wh));
        prop_assert!(cw <= mw);
        prop_assert!(ch <= mh);
        // Independent overlap computation in i64 (bounded inputs, so
        // every sum fits easily and converts back to u32 below).
        let left = i64::from(mx).max(i64::from(wx));
        let top = i64::from(my).max(i64::from(wy));
        let right = (i64::from(mx) + i64::from(mw)).min(i64::from(wx) + i64::from(ww));
        let bottom = (i64::from(my) + i64::from(mh)).min(i64::from(wy) + i64::from(wh));
        let overlap_w = right.saturating_sub(left).max(0);
        let overlap_h = bottom.saturating_sub(top).max(0);
        if overlap_w == 0 || overlap_h == 0 {
            prop_assert_eq!((cw, ch), (mw, mh));
        } else {
            prop_assert!(cw > 0 && ch > 0);
            prop_assert_eq!(cw, u32::try_from(overlap_w).unwrap_or(u32::MAX));
            prop_assert_eq!(ch, u32::try_from(overlap_h).unwrap_or(u32::MAX));
        }
    }
}
