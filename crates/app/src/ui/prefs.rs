//! Persisted UI appearance preferences (`ui_settings.toml`).

use iced::Theme;
use shadcn_iced::prelude::Mode;

use super::appearance::detect_system_mode;

/// Persisted appearance choices: mode, base color, accent and radius.
#[derive(Debug, Clone, PartialEq)]
pub struct UiPrefs {
    /// Dark or light.
    pub mode: Mode,
    /// Follow the OS appearance instead of a stored choice. The default
    /// until the user picks a theme explicitly; while set, no `theme` key
    /// is persisted, so the choice re-resolves at every launch.
    pub follow_system: bool,
    /// shadcn base color (zinc, neutral, stone, ...).
    pub base: shadcn_iced::theme::BaseColor,
    /// Accent color for primary actions, or `None` for the base color.
    pub accent: Option<shadcn_iced::theme::Accent>,
    /// Corner radius preset.
    pub radius: shadcn_iced::theme::Radius,
    /// Periodic GitHub-release update checks (kill-switch). Defaults to
    /// `true` when the persisted file predates the setting.
    pub autoupdate: bool,
    /// Launcher release channel used by update checks (`stable`, `alpha`
    /// or `dev`), persisted as `update_channel`. Absent means `stable`.
    pub update_channel: crate::update_check::UpdateChannel,
    /// Hide to the system tray instead of quitting when the window
    /// closes (minimizing to the taskbar where true hide is
    /// unavailable). Defaults to `true` when the persisted file
    /// predates it; files written by the former `tray_minimize` key
    /// migrate onto this field on load (see [`load_ui_prefs`]).
    pub tray_hide: bool,
    /// Launch the app hidden at login via a Startup shortcut /
    /// autostart desktop entry (the `--background` flag). Defaults to
    /// `false`.
    pub autostart_app: bool,
    /// Start (or resume) the VM once when the app launches, on the
    /// Dashboard. Defaults to `false`.
    pub autostart_vm: bool,
    /// Explicit interface language, or `None` to follow the system
    /// language (re-resolved at every launch, like the theme).
    pub language: Option<crate::i18n::Locale>,
    /// VM the dashboard was bound to when preferences were last saved.
    /// Boot prefers it among several running VMs and keeps it when none
    /// runs; absent means no previous binding (boot falls back to the
    /// default VM).
    pub active_vm: Option<String>,
    /// Engine channels whose updates the user subscribes to, persisted as
    /// the comma-separated `engine_update_channels` string. Absent from
    /// the file means Master only; an empty string means no offers.
    pub engine_update_channels: Vec<reims_core::prelude::Channel>,
    /// Dashboard log pane height in pixels, or `None` for the default.
    /// Persisted as `log_height_px`; clamped to 120..=520 when loaded.
    pub log_height_px: Option<f32>,
    /// Whether the fullscreen hotkey is armed. Defaults to `false` when
    /// the persisted file predates the setting (or holds an invalid
    /// chord — see [`load_ui_prefs`]).
    pub fullscreen_hotkey_enabled: bool,
    /// The fullscreen chord as typed (`Ctrl+Shift+F`), or the default
    /// when the stored value does not parse.
    pub fullscreen_hotkey: String,
    /// Finding ids (`code` or `code:variant`) of the last *completed*
    /// Doctor run's non-passing findings, or `None` when no Doctor run
    /// has completed yet (a prefs file written before this setting
    /// existed, or before the first run). The next run diffs against
    /// this list to tell genuinely new warnings from the ones already
    /// known; `Some(vec![])` means the last completed run was clean.
    pub doctor_finding_ids: Option<Vec<String>>,
    /// Whether the user already starred the project on GitHub (clicked
    /// through from the persistent header star or the popup). Once true
    /// the popup never shows again. Defaults to `false` when the
    /// persisted file predates the setting.
    pub github_starred: bool,
    /// Unix time the star popup last showed (refreshed on dismiss), or
    /// `0` when it never showed. The popup's 7-day cooldown runs from
    /// this stamp. Defaults to `0` when the persisted file predates
    /// the setting.
    pub star_popup_dismissed_unix: u64,
}

/// Smallest persisted log pane height.
pub const LOG_HEIGHT_MIN: f32 = 120.0;
/// Largest persisted log pane height.
pub const LOG_HEIGHT_MAX: f32 = 520.0;
/// Default log pane height in pixels.
pub const LOG_HEIGHT_DEFAULT: f32 = 220.0;

/// Clamps a log pane height into the supported range (NaN → default).
#[must_use]
pub fn clamp_log_height(height: f32) -> f32 {
    if height.is_nan() {
        LOG_HEIGHT_DEFAULT
    } else {
        height.clamp(LOG_HEIGHT_MIN, LOG_HEIGHT_MAX)
    }
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            mode: Mode::Dark,
            follow_system: true,
            base: shadcn_iced::theme::BaseColor::Zinc,
            accent: Some(shadcn_iced::theme::Accent::Blue),
            radius: shadcn_iced::theme::Radius::Default,
            autoupdate: true,
            update_channel: crate::update_check::UpdateChannel::Stable,
            tray_hide: true,
            autostart_app: false,
            autostart_vm: false,
            language: None,
            active_vm: None,
            engine_update_channels: vec![reims_core::prelude::Channel::Master],
            log_height_px: None,
            fullscreen_hotkey_enabled: false,
            fullscreen_hotkey: String::from(reims_platform::DEFAULT_FULLSCREEN_HOTKEY),
            doctor_finding_ids: None,
            github_starred: false,
            star_popup_dismissed_unix: 0,
        }
    }
}

#[derive(serde::Deserialize)]
struct UiPreferences {
    theme: Option<String>,
    base: Option<String>,
    accent: Option<String>,
    radius: Option<String>,
    autoupdate: Option<bool>,
    update_channel: Option<String>,
    tray_hide: Option<bool>,
    /// Pre-rename key, read only as the load-time fallback for
    /// `tray_hide`; never written any more.
    tray_minimize: Option<bool>,
    autostart_app: Option<bool>,
    autostart_vm: Option<bool>,
    language: Option<String>,
    active_vm: Option<String>,
    engine_update_channels: Option<String>,
    log_height_px: Option<f32>,
    fullscreen_hotkey_enabled: Option<bool>,
    fullscreen_hotkey: Option<String>,
    /// Absent (pre-setting files, or no completed Doctor run yet)
    /// reads as `None` — the next completed run is a first run.
    doctor_finding_ids: Option<Vec<String>>,
    github_starred: Option<bool>,
    star_popup_dismissed_unix: Option<u64>,
}

/// Engine channels in subscription order: the canonical order the
/// `engine_update_channels` preference is written and read back in.
pub(crate) const ENGINE_UPDATE_CHANNEL_ORDER: [reims_core::prelude::Channel; 3] = [
    reims_core::prelude::Channel::Master,
    reims_core::prelude::Channel::Development,
    reims_core::prelude::Channel::Patched,
];

/// Parses the comma-separated `engine_update_channels` preference.
///
/// Absent means the default subscription (Master only); a present-but-empty
/// string means the user unsubscribed from everything. Unknown tokens are
/// ignored and the result is deduplicated into canonical channel order.
pub(crate) fn parse_engine_update_channels(raw: Option<&str>) -> Vec<reims_core::prelude::Channel> {
    use std::str::FromStr;
    let Some(raw) = raw else {
        return vec![reims_core::prelude::Channel::Master];
    };
    let mut subscribed = Vec::new();
    for token in raw.split(',') {
        let token = token.trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        if let Ok(channel) = reims_core::prelude::Channel::from_str(&token)
            && !subscribed.contains(&channel)
        {
            subscribed.push(channel);
        }
    }
    ENGINE_UPDATE_CHANNEL_ORDER
        .iter()
        .copied()
        .filter(|channel| subscribed.contains(channel))
        .collect()
}

/// Formats a channel subscription as the canonical comma-separated string
/// stored in `engine_update_channels` (empty when subscribed to nothing).
pub(crate) fn format_engine_update_channels(channels: &[reims_core::prelude::Channel]) -> String {
    ENGINE_UPDATE_CHANNEL_ORDER
        .iter()
        .copied()
        .filter(|channel| channels.contains(channel))
        .map(|channel| channel.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// Whether the fullscreen hotkey is effectively armed. A stored `true`
/// carried over from a Windows folder means nothing where the service
/// cannot run (the platform capability const gates it), so it loads as
/// off there; the stored chord is kept so moving back to Windows
/// restores the setting.
fn effective_fullscreen_hotkey_enabled(stored: bool, supported: bool) -> bool {
    stored && supported
}

/// Reads the persisted appearance preferences; missing or unknown values
/// fall back to the defaults (dark zinc with a blue accent).
pub fn load_ui_prefs(root: &std::path::Path) -> UiPrefs {
    let raw = std::fs::read_to_string(root.join("ui_settings.toml")).unwrap_or_default();
    let stored = toml::from_str::<UiPreferences>(&raw).unwrap_or(UiPreferences {
        theme: None,
        base: None,
        accent: None,
        radius: None,
        autoupdate: None,
        update_channel: None,
        tray_hide: None,
        tray_minimize: None,
        autostart_app: None,
        autostart_vm: None,
        language: None,
        active_vm: None,
        engine_update_channels: None,
        log_height_px: None,
        fullscreen_hotkey_enabled: None,
        fullscreen_hotkey: None,
        doctor_finding_ids: None,
        github_starred: None,
        star_popup_dismissed_unix: None,
    });
    let (mode, follow_system) = match stored.theme.as_deref() {
        Some("light") => (Mode::Light, false),
        Some("dark") => (Mode::Dark, false),
        _ => (detect_system_mode(), true),
    };
    let base = stored
        .base
        .as_deref()
        .and_then(|name| {
            shadcn_iced::theme::BaseColor::ALL
                .iter()
                .find(|base| base.name() == name)
                .copied()
        })
        .unwrap_or(shadcn_iced::theme::BaseColor::Zinc);
    let accent = match stored.accent.as_deref() {
        Some("none") => None,
        Some(name) => shadcn_iced::theme::Accent::ALL
            .iter()
            .find(|accent| accent.name() == name)
            .copied()
            .or(Some(shadcn_iced::theme::Accent::Blue)),
        None => Some(shadcn_iced::theme::Accent::Blue),
    };
    let radius = stored
        .radius
        .as_deref()
        .and_then(|name| {
            shadcn_iced::theme::Radius::ALL
                .iter()
                .find(|radius| radius.to_string().eq_ignore_ascii_case(name))
                .copied()
        })
        .unwrap_or_default();
    // An invalid stored chord falls back to the default chord with the
    // hotkey disabled: a chord that does not parse must never arm the
    // registration service, and the next save rewrites it clean.
    let (fullscreen_hotkey, fullscreen_hotkey_enabled) = match stored.fullscreen_hotkey.as_deref() {
        Some(raw) => match reims_platform::parse_hotkey_chord(raw) {
            Ok(chord) => (
                chord.canonical(),
                stored.fullscreen_hotkey_enabled.unwrap_or(false),
            ),
            Err(_) => (
                String::from(reims_platform::DEFAULT_FULLSCREEN_HOTKEY),
                false,
            ),
        },
        None => (
            String::from(reims_platform::DEFAULT_FULLSCREEN_HOTKEY),
            stored.fullscreen_hotkey_enabled.unwrap_or(false),
        ),
    };
    UiPrefs {
        mode,
        follow_system,
        base,
        accent,
        radius,
        autoupdate: stored.autoupdate.unwrap_or(true),
        update_channel: stored
            .update_channel
            .as_deref()
            .and_then(crate::update_check::UpdateChannel::parse)
            .unwrap_or_default(),
        // The pre-rename `tray_minimize` key migrates onto `tray_hide`;
        // the new key wins when both are present.
        tray_hide: stored.tray_hide.or(stored.tray_minimize).unwrap_or(true),
        autostart_app: stored.autostart_app.unwrap_or(false),
        autostart_vm: stored.autostart_vm.unwrap_or(false),
        // An unknown or unshipped tag means "follow the system", never a
        // bundle that does not exist.
        language: stored
            .language
            .as_deref()
            .and_then(crate::i18n::Locale::from_tag),
        // The remembered VM is joined into the portable root's paths at
        // boot, so an unsafe name (a separator, `..`, a NUL) is dropped
        // instead of ever reaching `ctl_vm_dir`.
        active_vm: stored
            .active_vm
            .filter(|name| reims_core::contracts::is_safe_name(name)),
        engine_update_channels: parse_engine_update_channels(
            stored.engine_update_channels.as_deref(),
        ),
        log_height_px: stored.log_height_px.map(clamp_log_height),
        fullscreen_hotkey_enabled: effective_fullscreen_hotkey_enabled(
            fullscreen_hotkey_enabled,
            reims_platform::FULLSCREEN_HOTKEY_SUPPORTED,
        ),
        fullscreen_hotkey,
        // Absent key (file predates the setting, no run completed
        // yet) stays `None`: the first completed run after this
        // update reports counts only, never "new". Present-but-empty
        // is a real previous clean run and stays `Some(vec![])`.
        doctor_finding_ids: stored.doctor_finding_ids,
        github_starred: stored.github_starred.unwrap_or(false),
        star_popup_dismissed_unix: stored.star_popup_dismissed_unix.unwrap_or(0),
    }
}

/// On-disk shape of `ui_settings.toml` as [`save_ui_prefs`] writes it.
///
/// The field order is the key order in the file, and every field whose
/// default value stores no key is skipped: a file written before a
/// setting existed keeps its exact shape.
#[derive(serde::Serialize)]
struct UiPreferencesOut<'a> {
    /// Explicit theme choice; absent while following the system.
    #[serde(skip_serializing_if = "Option::is_none")]
    theme: Option<&'static str>,
    /// shadcn base color name.
    base: &'static str,
    /// Accent color name, or `none` for the base color.
    accent: &'static str,
    /// Corner radius preset, lowercased.
    radius: String,
    /// Periodic GitHub-release update checks.
    autoupdate: bool,
    /// Hide to the tray instead of quitting on close.
    tray_hide: bool,
    /// Launch hidden at login.
    autostart_app: bool,
    /// Start the VM once at launch.
    autostart_vm: bool,
    /// Comma-separated subscribed engine channels.
    engine_update_channels: String,
    /// Opt-in release channel; absent means `stable`.
    #[serde(skip_serializing_if = "Option::is_none")]
    update_channel: Option<&'static str>,
    /// Explicit interface language; absent follows the system.
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<&'static str>,
    /// Remembered VM name; absent means no previous binding.
    #[serde(skip_serializing_if = "Option::is_none")]
    active_vm: Option<&'a str>,
    /// Dashboard log pane height, clamped; whole pixels stay integers.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_log_height"
    )]
    log_height_px: Option<f32>,
    /// Whether the fullscreen hotkey is armed.
    fullscreen_hotkey_enabled: bool,
    /// The fullscreen chord as typed.
    fullscreen_hotkey: &'a str,
    /// Finding ids of the last completed Doctor run; absent means none yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    doctor_finding_ids: Option<&'a [String]>,
    /// Starred on GitHub; `false` stores no key.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    github_starred: bool,
    /// Star popup dismissal stamp; `0` stores no key.
    #[serde(skip_serializing_if = "is_zero")]
    star_popup_dismissed_unix: u64,
}

/// `skip_serializing_if` for the star popup stamp: `0` (never shown)
/// stores no key.
fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// Serializes a log pane height exactly like the hand-written file did:
/// whole pixel counts as TOML integers (`log_height_px = 340`),
/// fractional ones as floats (`log_height_px = 340.5`). The TOML writer
/// would append `.0` to whole numbers and change the file shape.
fn serialize_log_height<S>(height: &Option<f32>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    let Some(height) = height else {
        return serializer.serialize_none();
    };
    let height = clamp_log_height(*height);
    if height.fract() == 0.0 {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a clamped height is a whole number in 120..=520, exactly representable as i64"
        )]
        let whole = height as i64;
        serializer.serialize_i64(whole)
    } else {
        serializer.serialize_f32(height)
    }
}

/// Persists the appearance preferences outside the launcher's core contracts.
///
/// # Errors
///
/// Returns the serialization or I/O failure text when `ui_settings.toml`
/// cannot be replaced; the caller shows it in the status line and keeps the
/// current theme.
pub fn save_ui_prefs(root: &std::path::Path, prefs: &UiPrefs) -> Result<(), String> {
    let document = UiPreferencesOut {
        // While following the system, no theme key is stored: the next
        // launch re-resolves it from the OS again.
        theme: if prefs.follow_system {
            None
        } else {
            Some(match prefs.mode {
                Mode::Light => "light",
                Mode::Dark => "dark",
            })
        },
        base: prefs.base.name(),
        accent: prefs.accent.map_or("none", |accent| accent.name()),
        radius: prefs.radius.to_string().to_lowercase(),
        autoupdate: prefs.autoupdate,
        tray_hide: prefs.tray_hide,
        autostart_app: prefs.autostart_app,
        autostart_vm: prefs.autostart_vm,
        engine_update_channels: format_engine_update_channels(&prefs.engine_update_channels),
        // Stable stores no key, so a file written before the channel
        // setting existed keeps its exact shape; only an opt-in channel
        // is persisted.
        update_channel: if prefs.update_channel == crate::update_check::UpdateChannel::Stable {
            None
        } else {
            Some(prefs.update_channel.as_str())
        },
        // Same rule as the theme: following the system stores no choice.
        language: prefs.language.map(crate::i18n::Locale::tag),
        // No remembered VM stores no key, so a file written before the
        // setting existed keeps its exact shape.
        active_vm: prefs.active_vm.as_deref(),
        log_height_px: prefs.log_height_px,
        fullscreen_hotkey_enabled: prefs.fullscreen_hotkey_enabled,
        fullscreen_hotkey: prefs.fullscreen_hotkey.as_str(),
        // Same rule as the language line: no completed Doctor run yet
        // stores no key, so the file (and the first-run semantics) stay
        // exactly as they were before the setting existed.
        doctor_finding_ids: prefs.doctor_finding_ids.as_deref(),
        // The defaults (`false` / `0`) store no key, so a file written
        // before the star setting existed keeps its exact shape until the
        // user acts on the star affordance.
        github_starred: prefs.github_starred,
        star_popup_dismissed_unix: prefs.star_popup_dismissed_unix,
    };
    let text = toml::to_string(&document).map_err(|error| error.to_string())?;
    crate::fsutil::write_atomic(&root.join("ui_settings.toml"), text.as_bytes())
        .map_err(|error| error.to_string())
}

/// Builds the iced theme from the chosen appearance preferences.
///
/// The blue accent (by default) gives primary actions and links a real
/// colour instead of the monochrome base primary.
pub fn theme_for(prefs: &UiPrefs) -> Theme {
    shadcn_iced::theme::Config::new(prefs.base, prefs.mode)
        .accent_maybe(prefs.accent)
        .radius_preset(prefs.radius)
        .build()
}

#[cfg(test)]
mod tests {
    use crate::ui::UiPrefs;
    use crate::ui::load_ui_prefs;
    use crate::ui::save_ui_prefs;
    use shadcn_iced::prelude::Mode;

    #[test]
    fn load_theme_defaults_to_dark() {
        let directory = tempfile::tempdir().expect("temp dir");
        // No stored choice: follow the system theme (mode itself is
        // host-dependent), with the zinc/blue defaults for the rest.
        let prefs = load_ui_prefs(directory.path());
        assert!(prefs.follow_system);
        assert_eq!(prefs.base, UiPrefs::default().base);
        assert_eq!(prefs.accent, UiPrefs::default().accent);

        let settings = directory.path().join("ui_settings.toml");
        std::fs::write(&settings, "theme = \"sepia\"\n").expect("write fixture");
        assert!(load_ui_prefs(directory.path()).follow_system);

        std::fs::write(&settings, "this is not toml [").expect("write fixture");
        assert!(load_ui_prefs(directory.path()).follow_system);
    }

    #[test]
    fn theme_round_trips_through_ui_settings_toml() {
        let directory = tempfile::tempdir().expect("temp dir");
        let light = UiPrefs {
            mode: Mode::Light,
            follow_system: false,
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &light).expect("save prefs");
        assert_eq!(
            std::fs::read_to_string(directory.path().join("ui_settings.toml")).expect("read"),
            "theme = \"light\"\nbase = \"zinc\"\naccent = \"blue\"\nradius = \"default\"\nautoupdate = true\ntray_hide = true\nautostart_app = false\nautostart_vm = false\nengine_update_channels = \"master\"\nfullscreen_hotkey_enabled = false\nfullscreen_hotkey = \"Ctrl+Shift+F\"\n"
        );
        assert_eq!(load_ui_prefs(directory.path()), light);

        let custom = UiPrefs {
            mode: Mode::Dark,
            follow_system: false,
            base: shadcn_iced::theme::BaseColor::Mauve,
            accent: None,
            radius: shadcn_iced::theme::Radius::Large,
            autoupdate: false,
            update_channel: crate::update_check::UpdateChannel::Stable,
            tray_hide: false,
            autostart_app: true,
            autostart_vm: true,
            language: None,
            engine_update_channels: vec![
                reims_core::prelude::Channel::Master,
                reims_core::prelude::Channel::Development,
            ],
            log_height_px: None,
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &custom).expect("save prefs");
        assert_eq!(load_ui_prefs(directory.path()), custom);

        std::fs::write(
            directory.path().join("ui_settings.toml"),
            "theme = \"light\"\nlast_page = \"dashboard\"\n",
        )
        .expect("write fixture");
        assert_eq!(load_ui_prefs(directory.path()).mode, Mode::Light);
    }

    #[test]
    fn language_defaults_to_system_and_round_trips() {
        let directory = tempfile::tempdir().expect("temp dir");
        // No stored choice in a fresh (or pre-language) file: follow system.
        assert_eq!(load_ui_prefs(directory.path()).language, None);
        let settings = directory.path().join("ui_settings.toml");
        std::fs::write(&settings, "theme = \"dark\"\n").expect("write fixture");
        assert_eq!(load_ui_prefs(directory.path()).language, None);

        // follow_system off for the round-trip, as in
        // tray_hide_defaults_on_and_round_trips: with it on, load
        // re-resolves the mode from the OS and the equality would only hold
        // on machines whose OS theme matches the default (dark).
        let russian = UiPrefs {
            language: Some(crate::i18n::Locale::RUSSIAN),
            follow_system: false,
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &russian).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(raw.contains("language = \"ru\""), "{raw}");
        assert_eq!(load_ui_prefs(directory.path()), russian);

        // An unshipped tag is "follow the system", never a phantom bundle.
        std::fs::write(&settings, "language = \"ja\"\n").expect("write fixture");
        assert_eq!(load_ui_prefs(directory.path()).language, None);
    }

    #[test]
    fn active_vm_round_trips_and_unsafe_names_are_dropped() {
        let directory = tempfile::tempdir().expect("temp dir");
        let settings = directory.path().join("ui_settings.toml");
        // A file written before the setting existed remembers nothing.
        assert_eq!(load_ui_prefs(directory.path()).active_vm, None);

        // follow_system off so the round-trip equality holds on every host.
        let bound = UiPrefs {
            active_vm: Some(String::from("macos-27")),
            follow_system: false,
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &bound).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(raw.contains("active_vm = \"macos-27\""), "{raw}");
        assert_eq!(load_ui_prefs(directory.path()), bound);

        // A stored name is joined into the portable root at boot: an
        // escaping value must never survive the load.
        std::fs::write(&settings, "active_vm = \"../escape\"\n").expect("write fixture");
        assert_eq!(load_ui_prefs(directory.path()).active_vm, None);
    }

    #[test]
    fn tray_hide_defaults_on_and_round_trips() {
        let directory = tempfile::tempdir().expect("temp dir");
        // A file written before the setting existed keeps the default: on.
        let settings = directory.path().join("ui_settings.toml");
        std::fs::write(&settings, "theme = \"dark\"\nautoupdate = true\n").expect("write fixture");
        assert!(load_ui_prefs(directory.path()).tray_hide);

        // follow_system off: with it on, save stores no theme key and load
        // re-resolves the mode from the OS, so the round-trip below would
        // only hold on machines whose OS theme matches the default (dark).
        let off = UiPrefs {
            tray_hide: false,
            follow_system: false,
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &off).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(raw.contains("tray_hide = false"), "{raw}");
        assert!(
            !raw.contains("tray_minimize"),
            "save writes only the new key: {raw}"
        );
        assert_eq!(load_ui_prefs(directory.path()), off);
    }

    /// The pre-rename `tray_minimize` key migrates onto `tray_hide` on
    /// load (the one case of the rename the file format still accepts),
    /// and the new key wins when a file somehow carries both.
    #[test]
    fn tray_minimize_key_migrates_to_tray_hide_on_load() {
        let directory = tempfile::tempdir().expect("temp dir");
        let settings = directory.path().join("ui_settings.toml");

        std::fs::write(&settings, "tray_minimize = false\n").expect("write fixture");
        assert!(!load_ui_prefs(directory.path()).tray_hide);

        std::fs::write(&settings, "tray_minimize = true\n").expect("write fixture");
        assert!(load_ui_prefs(directory.path()).tray_hide);

        std::fs::write(&settings, "tray_hide = false\ntray_minimize = true\n")
            .expect("write fixture");
        assert!(
            !load_ui_prefs(directory.path()).tray_hide,
            "the new key wins over the legacy one"
        );

        // Saving the migrated value drops the legacy key entirely.
        let prefs = load_ui_prefs(directory.path());
        save_ui_prefs(directory.path(), &prefs).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(raw.contains("tray_hide = false"), "{raw}");
        assert!(!raw.contains("tray_minimize"), "{raw}");
    }

    #[test]
    fn autostart_prefs_default_off_and_round_trip() {
        let directory = tempfile::tempdir().expect("temp dir");
        let settings = directory.path().join("ui_settings.toml");
        std::fs::write(&settings, "theme = \"dark\"\n").expect("write fixture");
        let loaded = load_ui_prefs(directory.path());
        assert!(!loaded.autostart_app);
        assert!(!loaded.autostart_vm);

        let custom = UiPrefs {
            follow_system: false,
            autostart_app: true,
            autostart_vm: true,
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &custom).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(raw.contains("autostart_app = true"), "{raw}");
        assert!(raw.contains("autostart_vm = true"), "{raw}");
        assert_eq!(load_ui_prefs(directory.path()), custom);
    }

    #[test]
    fn engine_update_channels_default_master_and_round_trip() {
        use reims_core::prelude::Channel;
        let directory = tempfile::tempdir().expect("temp dir");
        let settings = directory.path().join("ui_settings.toml");
        // Absent from a pre-existing file: Master only.
        std::fs::write(&settings, "theme = \"dark\"\n").expect("write fixture");
        assert_eq!(
            load_ui_prefs(directory.path()).engine_update_channels,
            vec![Channel::Master]
        );
        // Present but empty: subscribed to nothing (offers off).
        std::fs::write(&settings, "engine_update_channels = \"\"\n").expect("write fixture");
        assert_eq!(
            load_ui_prefs(directory.path()).engine_update_channels,
            Vec::<Channel>::new()
        );
        // Unknown tokens ignored, duplicates/whitespace/case normalised,
        // output in canonical channel order.
        std::fs::write(
            &settings,
            "engine_update_channels = \" Patched, master ,patched,nope\"\n",
        )
        .expect("write fixture");
        assert_eq!(
            load_ui_prefs(directory.path()).engine_update_channels,
            vec![Channel::Master, Channel::Patched]
        );

        let custom = UiPrefs {
            follow_system: false,
            engine_update_channels: vec![Channel::Development, Channel::Master],
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &custom).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(
            raw.contains("engine_update_channels = \"master,development\""),
            "{raw}"
        );
        assert_eq!(
            load_ui_prefs(directory.path()).engine_update_channels,
            vec![Channel::Master, Channel::Development]
        );

        let none = UiPrefs {
            follow_system: false,
            engine_update_channels: Vec::new(),
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &none).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(raw.contains("engine_update_channels = \"\""), "{raw}");
    }

    #[test]
    fn update_channel_defaults_stable_and_round_trips() {
        use crate::update_check::UpdateChannel;
        let directory = tempfile::tempdir().expect("temp dir");
        let settings = directory.path().join("ui_settings.toml");
        // Absent (old file) and unknown values both mean the stable channel.
        std::fs::write(&settings, "theme = \"dark\"\n").expect("write fixture");
        assert_eq!(
            load_ui_prefs(directory.path()).update_channel,
            UpdateChannel::Stable
        );
        std::fs::write(&settings, "update_channel = \"nightly\"\n").expect("write fixture");
        assert_eq!(
            load_ui_prefs(directory.path()).update_channel,
            UpdateChannel::Stable
        );
        // Stable is the default, so it stores no key at all.
        save_ui_prefs(directory.path(), &UiPrefs::default()).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(!raw.lines().any(|line| line.starts_with("update_channel")));
        // An opt-in channel round-trips.
        let alpha = UiPrefs {
            update_channel: UpdateChannel::Alpha,
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &alpha).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(raw.contains("update_channel = \"alpha\""), "{raw}");
        assert_eq!(
            load_ui_prefs(directory.path()).update_channel,
            UpdateChannel::Alpha
        );
    }

    #[test]
    fn log_height_defaults_none_round_trips_and_clamps() {
        let directory = tempfile::tempdir().expect("temp dir");
        let settings = directory.path().join("ui_settings.toml");
        // Absent from a pre-existing file: no stored height.
        std::fs::write(&settings, "theme = \"dark\"\n").expect("write fixture");
        assert_eq!(load_ui_prefs(directory.path()).log_height_px, None);

        let custom = UiPrefs {
            follow_system: false,
            log_height_px: Some(340.0),
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &custom).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(raw.contains("log_height_px = 340"), "{raw}");
        assert_eq!(load_ui_prefs(directory.path()).log_height_px, Some(340.0));

        // Out-of-range stored values clamp on load.
        std::fs::write(&settings, "log_height_px = 9999.0\n").expect("write fixture");
        assert_eq!(load_ui_prefs(directory.path()).log_height_px, Some(520.0));
        std::fs::write(&settings, "log_height_px = 1.0\n").expect("write fixture");
        assert_eq!(load_ui_prefs(directory.path()).log_height_px, Some(120.0));
    }

    #[test]
    fn fullscreen_hotkey_defaults_round_trips_and_invalid_loads_safe() {
        let directory = tempfile::tempdir().expect("temp dir");
        let settings = directory.path().join("ui_settings.toml");
        // Absent from a pre-existing file: off with the default chord.
        std::fs::write(&settings, "theme = \"dark\"\n").expect("write fixture");
        let loaded = load_ui_prefs(directory.path());
        assert!(!loaded.fullscreen_hotkey_enabled);
        assert_eq!(loaded.fullscreen_hotkey, "Ctrl+Shift+F");

        // A valid stored chord round-trips (canonicalized).
        let custom = UiPrefs {
            follow_system: false,
            fullscreen_hotkey_enabled: true,
            fullscreen_hotkey: String::from("Ctrl+Alt+F5"),
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &custom).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(raw.contains("fullscreen_hotkey_enabled = true"), "{raw}");
        assert!(raw.contains("fullscreen_hotkey = \"Ctrl+Alt+F5\""), "{raw}");
        // Where the hotkey service cannot run (Linux) the stored flag is
        // kept on disk but loads off; the chord itself is preserved.
        let expected = UiPrefs {
            fullscreen_hotkey_enabled: reims_platform::FULLSCREEN_HOTKEY_SUPPORTED,
            ..custom
        };
        assert_eq!(load_ui_prefs(directory.path()), expected);

        // An invalid stored chord loads as the default with the hotkey
        // OFF, whatever the stored enabled flag says — a chord that
        // does not parse must never arm the service.
        for invalid in ["", "F", "Ctrl+Ctrl+F", "Alt+F4", "bogus+key+extra"] {
            std::fs::write(
                &settings,
                format!(
                    "theme = \"dark\"\nfullscreen_hotkey_enabled = true\nfullscreen_hotkey = \"{invalid}\"\n"
                ),
            )
            .expect("write fixture");
            let loaded = load_ui_prefs(directory.path());
            assert!(
                !loaded.fullscreen_hotkey_enabled,
                "{invalid:?} must load disabled"
            );
            assert_eq!(
                loaded.fullscreen_hotkey, "Ctrl+Shift+F",
                "{invalid:?} must load as the default chord"
            );
        }
    }

    #[test]
    fn doctor_finding_ids_default_none_round_trip_when_present() {
        let directory = tempfile::tempdir().expect("temp dir");
        let settings = directory.path().join("ui_settings.toml");
        // Absent from a pre-existing file (written before the setting
        // existed, or before any Doctor run completed): the next
        // completed run is a first run.
        std::fs::write(&settings, "theme = \"dark\"\n").expect("write fixture");
        assert_eq!(load_ui_prefs(directory.path()).doctor_finding_ids, None);

        // A completed run's ids round-trip, `code:variant` included.
        let ran = UiPrefs {
            follow_system: false,
            doctor_finding_ids: Some(vec![
                String::from("gpu:icd-none"),
                String::from("vm-memory"),
            ]),
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &ran).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(
            raw.contains("doctor_finding_ids = [\"gpu:icd-none\", \"vm-memory\"]"),
            "{raw}"
        );
        assert_eq!(load_ui_prefs(directory.path()), ran);

        // A clean completed run persists the empty list, which must
        // stay distinct from "no run yet": a warning after it *is* new.
        let clean = UiPrefs {
            follow_system: false,
            doctor_finding_ids: Some(Vec::new()),
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &clean).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(raw.contains("doctor_finding_ids = []"), "{raw}");
        assert_eq!(
            load_ui_prefs(directory.path()).doctor_finding_ids,
            Some(Vec::new())
        );

        // Back to `None` the key disappears again (default prefs keep
        // the pre-setting file shape byte for byte).
        let never = UiPrefs {
            follow_system: false,
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &never).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(!raw.contains("doctor_finding_ids"), "{raw}");
        assert_eq!(load_ui_prefs(directory.path()), never);
    }

    #[test]
    fn github_star_defaults_off_and_round_trips_when_set() {
        let directory = tempfile::tempdir().expect("temp dir");
        let settings = directory.path().join("ui_settings.toml");
        // Absent from a pre-existing file: not starred, never shown.
        std::fs::write(&settings, "theme = \"dark\"\n").expect("write fixture");
        let loaded = load_ui_prefs(directory.path());
        assert!(!loaded.github_starred);
        assert_eq!(loaded.star_popup_dismissed_unix, 0);

        let starred = UiPrefs {
            follow_system: false,
            github_starred: true,
            star_popup_dismissed_unix: 1_700_000_100,
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &starred).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(raw.contains("github_starred = true"), "{raw}");
        assert!(
            raw.contains("star_popup_dismissed_unix = 1700000100"),
            "{raw}"
        );
        assert_eq!(load_ui_prefs(directory.path()), starred);

        // Back to the defaults the keys disappear again, keeping the
        // pre-setting file shape byte for byte.
        let never = UiPrefs {
            follow_system: false,
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &never).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(!raw.contains("github_starred"), "{raw}");
        assert!(!raw.contains("star_popup_dismissed_unix"), "{raw}");
        assert_eq!(load_ui_prefs(directory.path()), never);
    }

    /// A portable folder moved from Windows keeps
    /// `fullscreen_hotkey_enabled = true`, but the service cannot run where
    /// the platform capability const is false: the state loads as off while
    /// the chord survives for the move back.
    #[test]
    fn fullscreen_hotkey_loads_disabled_where_the_service_cannot_run() {
        for (stored, supported, expected) in [
            (true, true, true),
            (true, false, false),
            (false, true, false),
            (false, false, false),
        ] {
            assert_eq!(
                super::effective_fullscreen_hotkey_enabled(stored, supported),
                expected,
                "stored={stored} supported={supported}"
            );
        }

        let directory = tempfile::tempdir().expect("temp dir");
        std::fs::write(
            directory.path().join("ui_settings.toml"),
            "fullscreen_hotkey_enabled = true\nfullscreen_hotkey = \"Ctrl+Shift+F\"\n",
        )
        .expect("write fixture");
        let prefs = load_ui_prefs(directory.path());
        assert_eq!(
            prefs.fullscreen_hotkey_enabled,
            reims_platform::FULLSCREEN_HOTKEY_SUPPORTED,
            "a carried-over arm state only survives where the service exists"
        );
        assert_eq!(prefs.fullscreen_hotkey, "Ctrl+Shift+F", "the chord is kept");

        // An invalid chord disarms everywhere, even where supported.
        std::fs::write(
            directory.path().join("ui_settings.toml"),
            "fullscreen_hotkey_enabled = true\nfullscreen_hotkey = \"not a chord\"\n",
        )
        .expect("write fixture");
        assert!(!load_ui_prefs(directory.path()).fullscreen_hotkey_enabled);
    }
}
