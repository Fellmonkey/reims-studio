use std::path::Path;

use crate::contracts::{ContractError, Resolution, Validate, VmConfig, parse_toml};

fn assert_invalid(
    result: Result<(), ContractError>,
    expected_field: &'static str,
    expected_reason: &str,
) {
    match result {
        Err(ContractError::Invalid { field, reason }) => {
            assert_eq!(field, expected_field);
            assert_eq!(reason, expected_reason);
        }
        other => panic!(
            "expected Invalid {{ field: {expected_field:?}, reason: {expected_reason:?} }}, got {other:?}"
        ),
    }
}
/// Stream preferences: absent fields read as their defaults and write
/// nothing, every preference round-trips, and the schema version stays 1.
#[test]
fn vm_config_stream_preferences_default_and_round_trip() {
    use crate::contracts::{
        DefaultViewMode, DisplayProfile, HEADLESS_MAX_RES_HEIGHT_RANGE,
        HEADLESS_MAX_RES_WIDTH_RANGE, POWER_HIBERNATE_AFTER_RANGE, POWER_IDLE_PAUSE_DELAY_RANGE,
        PowerConfig, StreamView, effective_headless_max_res, effective_power_config,
    };

    let mut config = VmConfig::new("macos-tahoe");
    assert_eq!(config.schema_version, 1);
    assert_eq!(config.default_view_mode, DefaultViewMode::Window);
    assert_eq!(
        config.default_view_mode.display_profile(),
        DisplayProfile::Window
    );
    assert_eq!(config.default_view_mode.stream_view(), None);
    assert_eq!(config.power, None);
    assert_eq!(config.headless_max_res, None);
    assert!(!config.pkg_helper);
    let plain = toml::to_string(&config).expect("serialize default config");
    for absent in [
        "default_view_mode",
        "power",
        "headless_max_res",
        "pkg_helper",
    ] {
        assert!(
            !plain.contains(absent),
            "{absent} must stay absent:\n{plain}"
        );
    }

    let default_power = effective_power_config(&config);
    assert_eq!(default_power, PowerConfig::default());
    assert!(default_power.is_default());
    assert!(default_power.idle_pause);
    assert_eq!(default_power.idle_pause_delay_secs, 300);
    assert_eq!(default_power.hibernate_after_secs, None);
    assert!(default_power.wake_on_input);
    assert_eq!(
        effective_headless_max_res(&config),
        Resolution {
            width: 1920,
            height: 1080,
        }
    );

    config.default_view_mode = DefaultViewMode::MacMode;
    config.power = Some(PowerConfig {
        idle_pause: false,
        idle_pause_delay_secs: 120,
        hibernate_after_secs: Some(3600),
        wake_on_input: false,
    });
    config.headless_max_res = Some(Resolution {
        width: *HEADLESS_MAX_RES_WIDTH_RANGE.end(),
        height: *HEADLESS_MAX_RES_HEIGHT_RANGE.end(),
    });
    config.pkg_helper = true;
    config.validate().expect("valid stream preferences");
    assert_eq!(
        config.default_view_mode.display_profile(),
        DisplayProfile::Stream
    );
    assert_eq!(
        config.default_view_mode.stream_view(),
        Some(StreamView::MacMode)
    );
    assert_eq!(
        effective_headless_max_res(&config),
        Resolution {
            width: 5120,
            height: 2160,
        }
    );

    let raw = toml::to_string(&config).expect("serialize stream preferences");
    for present in [
        "default_view_mode = \"mac_mode\"",
        "[power]",
        "idle_pause = false",
        "idle_pause_delay_secs = 120",
        "hibernate_after_secs = 3600",
        "wake_on_input = false",
        "[headless_max_res]",
        "width = 5120",
        "height = 2160",
        "pkg_helper = true",
    ] {
        assert!(raw.contains(present), "{present} missing:\n{raw}");
    }
    let parsed: VmConfig = parse_toml(&raw, Path::new("vm.toml")).expect("parse round trip");
    assert_eq!(parsed, config);
    assert_eq!(parsed.schema_version, 1);

    // The inline-table spelling from the contract reads as the same value.
    let inline = raw
        .replace("[headless_max_res]\nwidth = 5120\nheight = 2160\n", "")
        .replace(
            "pkg_helper = true\n",
            "pkg_helper = true\nheadless_max_res = { width = 5120, height = 2160 }\n",
        );
    assert_ne!(inline, raw, "the serialized headless block changed shape");
    let parsed_inline: VmConfig = parse_toml(&inline, Path::new("vm.toml")).expect("inline table");
    assert_eq!(parsed_inline, config);

    // Three-state view preference: app windows is Stream, window is Window.
    let mut mode = VmConfig::new("macos-tahoe");
    mode.default_view_mode = DefaultViewMode::AppWindows;
    assert_eq!(
        mode.default_view_mode.display_profile(),
        DisplayProfile::Stream
    );
    assert_eq!(
        mode.default_view_mode.stream_view(),
        Some(StreamView::AppWindows)
    );
    assert_eq!(mode.default_view_mode.as_str(), "app_windows");
    assert_eq!(StreamView::from_name("mac_mode"), Some(StreamView::MacMode));
    assert_eq!(
        StreamView::from_name("app_windows"),
        Some(StreamView::AppWindows)
    );
    assert_eq!(StreamView::from_name("unknown"), None);
    assert_eq!(DisplayProfile::Window.as_str(), "window");
    assert_eq!(DisplayProfile::Stream.as_str(), "stream");
    assert_eq!(DefaultViewMode::Window.as_str(), "window");
    assert_eq!(DefaultViewMode::MacMode.as_str(), "mac_mode");
    assert!(DefaultViewMode::Window.is_window());
    assert!(!DefaultViewMode::AppWindows.is_window());

    // A default `[power]` block round-trips and reports itself as default.
    let mut default_block = VmConfig::new("macos-tahoe");
    default_block.power = Some(PowerConfig::default());
    default_block.validate().expect("default power validates");
    assert!(
        default_block
            .power
            .as_ref()
            .is_some_and(PowerConfig::is_default)
    );
    let block_raw = toml::to_string(&default_block).expect("serialize default power");
    assert!(block_raw.contains("[power]"), "{block_raw}");
    assert!(!block_raw.contains("hibernate_after_secs"), "{block_raw}");
    let block_parsed: VmConfig =
        parse_toml(&block_raw, Path::new("vm.toml")).expect("parse default power");
    assert_eq!(block_parsed, default_block);

    // The accepted power ranges are the contract's.
    assert_eq!(*POWER_IDLE_PAUSE_DELAY_RANGE.start(), 60);
    assert_eq!(*POWER_IDLE_PAUSE_DELAY_RANGE.end(), 86_400);
    assert_eq!(*POWER_HIBERNATE_AFTER_RANGE.start(), 60);
    assert_eq!(*POWER_HIBERNATE_AFTER_RANGE.end(), 86_400);
}

/// An old `vm.toml` written before the Stream preference fields existed
/// still parses and validates unchanged.
#[test]
fn old_vm_toml_without_stream_fields_still_parses() {
    use crate::contracts::{DefaultViewMode, PowerConfig};

    let raw = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
         [resolution]\nwidth = 1920\nheight = 1080\n";
    let parsed: VmConfig = parse_toml(raw, Path::new("vm.toml")).expect("parse old vm.toml");
    parsed.validate().expect("old config still validates");
    assert_eq!(parsed.schema_version, 1);
    assert_eq!(parsed.default_view_mode, DefaultViewMode::Window);
    assert_eq!(parsed.power, None);
    assert_eq!(parsed.headless_max_res, None);
    assert!(!parsed.pkg_helper);
    assert_eq!(
        parsed.power.clone().unwrap_or_default(),
        PowerConfig::default()
    );
}

/// Invalid Stream preference values are refused with the named field and,
/// for the headless cap, the contract's sentence.
#[test]
fn vm_config_stream_preferences_validate_and_reject_bad_values() {
    use crate::contracts::{DefaultViewMode, PowerConfig};

    let mut base = VmConfig::new("macos-tahoe");
    base.default_view_mode = DefaultViewMode::AppWindows;
    base.pkg_helper = true;
    base.headless_max_res = Some(Resolution {
        width: 640,
        height: 360,
    });
    base.power = Some(PowerConfig {
        idle_pause: true,
        idle_pause_delay_secs: 60,
        hibernate_after_secs: Some(60),
        wake_on_input: false,
    });
    base.validate().expect("boundary values validate");

    // `wake_on_input = false` is allowed by the contract even though v0 UI
    // keeps it on; every view mode is valid without a capability check here.
    for mode in [
        DefaultViewMode::Window,
        DefaultViewMode::AppWindows,
        DefaultViewMode::MacMode,
    ] {
        let mut config = VmConfig::new("macos-tahoe");
        config.default_view_mode = mode;
        config.validate().expect("view mode preference validates");
    }

    for (width, height, reason) in [
        (5121, 1080, "headless resolution exceeds 5120x2160"),
        (1920, 2161, "headless resolution exceeds 5120x2160"),
        (639, 720, "expected 640x360..5120x2160"),
        (1920, 359, "expected 640x360..5120x2160"),
    ] {
        let mut config = VmConfig::new("macos-tahoe");
        config.headless_max_res = Some(Resolution { width, height });
        assert_invalid(config.validate(), "headless_max_res", reason);
    }

    for delay in [59, 86_401] {
        let mut config = VmConfig::new("macos-tahoe");
        config.power = Some(PowerConfig {
            idle_pause_delay_secs: delay,
            ..PowerConfig::default()
        });
        let error = config
            .validate()
            .expect_err("out-of-range delay is refused");
        assert!(
            matches!(
                error,
                ContractError::Invalid {
                    field: "power.idle_pause_delay_secs",
                    ..
                }
            ),
            "{error:?}"
        );
    }

    for seconds in [0, 59, 86_401] {
        let mut config = VmConfig::new("macos-tahoe");
        config.power = Some(PowerConfig {
            hibernate_after_secs: Some(seconds),
            ..PowerConfig::default()
        });
        let error = config
            .validate()
            .expect_err("out-of-range hibernate delay is refused");
        assert!(
            matches!(
                error,
                ContractError::Invalid {
                    field: "power.hibernate_after_secs",
                    ..
                }
            ),
            "{error:?}"
        );
    }

    // Unknown keys inside `[power]` stay refused like every other table.
    let unknown = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\n\
         [resolution]\nwidth = 1920\nheight = 1080\n\n[power]\nfuture_key = 1\n";
    assert!(parse_toml::<VmConfig>(unknown, Path::new("vm.toml")).is_err());

    let bad_mode = "schema_version = 1\nname = \"macos-tahoe\"\nram_mib = 8192\nvcpus = 4\n\
         disk_bus = \"nvme\"\ninstaller_attached = false\ngraphics = \"reims\"\n\
         audio = true\nverbose = false\nhidpi = \"1x\"\n\
         mac = \"52:54:00:11:22:33\"\nusb_devices = []\nscan_policy = 983299\n\
         default_view_mode = \"future_mode\"\n\n[resolution]\nwidth = 1920\nheight = 1080\n";
    assert!(parse_toml::<VmConfig>(bad_mode, Path::new("vm.toml")).is_err());
}
