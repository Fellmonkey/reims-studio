//! OS appearance probes: Windows registry, GNOME `gsettings`, KDE, Xfce
//! `xfconf`.

use shadcn_iced::prelude::Mode;

/// The OS appearance right now: Windows registry, GNOME `gsettings` on
/// Linux, Xfce `xfconf` (only an explicit `-dark`/`-light` theme marker
/// counts — a bare theme name guesses nothing and falls through),
/// dark everywhere else (including unknown `GTK_THEME`).
pub fn detect_system_mode() -> Mode {
    #[cfg(windows)]
    {
        // Bounded like every other host probe: a wedged reg.exe must not hang
        // the follow-system worker forever.
        let query = crate::output::run_bounded(
            "reg.exe",
            &[
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
                "/v",
                "AppsUseLightTheme",
            ],
            crate::output::PROBE_TIMEOUT,
        );
        if let Some(output) = query
            && let Some(mode) =
                parse_reg_apps_use_light_theme(&String::from_utf8_lossy(&output.stdout))
        {
            return mode;
        }
    }
    #[cfg(target_os = "linux")]
    {
        // Preference order: the freedesktop appearance portal
        // (`org.freedesktop.appearance`), GNOME `gsettings`, KDE
        // `kdeglobals`, Xfce `xfconf` (`/Net/ThemeName`, after
        // `kdeglobals`), then the `GTK_THEME` hint. The portal is read
        // through a bounded `gdbus` subprocess (`output::run_gdbus`),
        // so no D-Bus dependency is needed on the theme path; its
        // `color-scheme` of 0 (no preference) falls through to the
        // remaining sources. On Xfce the portal Settings interface is
        // absent (UnknownMethod, live-verified on Xubuntu) and the theme
        // lives only in `xfconf`, whose parser answers only on an
        // explicit `-dark`/`-light` suffix — a bare name like `Greybird`
        // invents nothing and keeps falling through. Other desktops
        // expose neither portal answer, schema, nor file, so under
        // follow-system they resolve to Dark (the fallthrough below)
        // unless `GTK_THEME` carries `:dark`.
        if let Some(text) = crate::output::run_gdbus(
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.Settings.Read",
            &["org.freedesktop.appearance", "color-scheme"],
        ) && let Some(mode) = parse_portal_color_scheme(&text)
        {
            return mode;
        }
        if let Some(text) = crate::output::run_trimmed(
            "gsettings",
            &["get", "org.gnome.desktop.interface", "color-scheme"],
        ) && let Some(mode) = parse_gsettings_color_scheme(&text)
        {
            return mode;
        }
        if let Some(home) = std::env::var_os("HOME")
            && let Ok(text) =
                std::fs::read_to_string(std::path::Path::new(&home).join(".config/kdeglobals"))
            && let Some(mode) = parse_kdeglobals(&text)
        {
            return mode;
        }
        if let Some(text) =
            crate::output::run_trimmed("xfconf-query", &["-c", "xsettings", "-p", "/Net/ThemeName"])
            && let Some(mode) = parse_xfconf_theme_name(&text)
        {
            return mode;
        }
        if std::env::var("GTK_THEME").is_ok_and(|value| value.contains(":dark")) {
            return Mode::Dark;
        }
    }
    Mode::Dark
}

/// Parses `reg.exe query ... AppsUseLightTheme` output: `0x1` is the light
/// app theme, `0x0` the dark one.
#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "called by the Windows path, tested everywhere")
)]
fn parse_reg_apps_use_light_theme(text: &str) -> Option<Mode> {
    if text.contains("0x1") {
        return Some(Mode::Light);
    }
    if text.contains("0x0") {
        return Some(Mode::Dark);
    }
    None
}

/// Parses `gdbus call ... org.freedesktop.portal.Settings.Read
/// org.freedesktop.appearance color-scheme` output: the unsigned after
/// `uint32` is 1 for prefer-dark and 2 for prefer-light (per the portal
/// spec); 0 (no preference) and anything else fall through to the next
/// appearance source.
#[cfg(any(target_os = "linux", test))]
fn parse_portal_color_scheme(text: &str) -> Option<Mode> {
    let rest = text.split("uint32").nth(1)?.trim_start();
    let token: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    match token.parse::<u32>().ok()? {
        1 => Some(Mode::Dark),
        2 => Some(Mode::Light),
        _ => None,
    }
}

/// Parses `gsettings get org.gnome.desktop.interface color-scheme`:
/// `prefer-light` is light, anything mentioning dark is dark.
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "called by the Linux path, tested everywhere")
)]
fn parse_gsettings_color_scheme(text: &str) -> Option<Mode> {
    let text = text.to_lowercase();
    if text.contains("prefer-light") {
        return Some(Mode::Light);
    }
    if text.contains("dark") {
        return Some(Mode::Dark);
    }
    None
}

/// Reads `ColorScheme` from the `[General]` section of `kdeglobals`: a
/// scheme name containing "Dark" is the dark theme, any other named scheme
/// is light.
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "called by the Linux path, tested everywhere")
)]
fn parse_kdeglobals(text: &str) -> Option<Mode> {
    let mut general = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            general = line.eq_ignore_ascii_case("[General]");
            continue;
        }
        if !general {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("ColorScheme") {
            return Some(if value.to_lowercase().contains("dark") {
                Mode::Dark
            } else {
                Mode::Light
            });
        }
    }
    None
}

/// Parses `xfconf-query -c xsettings -p /Net/ThemeName` output (Xfce): a
/// theme name carrying a `-dark` marker (case-insensitive suffix, e.g.
/// `Greybird-dark`, `Yaru-dark`, `Elementary-dark` next to the plain
/// live-verified `Greybird`; also a bare `dark`/`dark-…` prefix form) is
/// dark, and a `-light` marker likewise is light. Anything else
/// (`Greybird`, `Adwaita`, `Breeze`) is unknown — `None`,
/// never a guessed Light — so the caller keeps falling through to
/// `GTK_THEME`/Dark. Dark is checked first.
#[cfg(any(target_os = "linux", test))]
fn parse_xfconf_theme_name(text: &str) -> Option<Mode> {
    let name = text
        .trim()
        .lines()
        .next()?
        .trim()
        .trim_matches('"')
        .to_lowercase();
    if name.is_empty() {
        return None;
    }
    if name == "dark" || name.starts_with("dark-") || name.contains("-dark") {
        return Some(Mode::Dark);
    }
    if name == "light" || name.starts_with("light-") || name.contains("-light") {
        return Some(Mode::Light);
    }
    None
}

#[cfg(test)]
mod tests {
    use shadcn_iced::prelude::Mode;

    /// The appearance parsers are pure and run on every host: the Windows
    /// registry text, the GNOME schema answer and KDE's kdeglobals.
    #[test]
    fn appearance_probe_parsers_cover_each_desktop_source() {
        use super::{
            parse_gsettings_color_scheme, parse_kdeglobals, parse_portal_color_scheme,
            parse_reg_apps_use_light_theme,
        };

        // reg.exe: a DWORD value line, 0x1 light / 0x0 dark.
        let light = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\n    AppsUseLightTheme    REG_DWORD    0x1\n";
        let dark = light.replace("0x1", "0x0");
        assert_eq!(parse_reg_apps_use_light_theme(light), Some(Mode::Light));
        assert_eq!(parse_reg_apps_use_light_theme(&dark), Some(Mode::Dark));
        assert_eq!(parse_reg_apps_use_light_theme("value not found"), None);

        // Portal: live gdbus answers — 0 no-preference falls through.
        assert_eq!(parse_portal_color_scheme("(<<uint32 0>>,)"), None);
        assert_eq!(
            parse_portal_color_scheme("(<<uint32 1>>,)"),
            Some(Mode::Dark)
        );
        assert_eq!(
            parse_portal_color_scheme("(<<uint32 2>>,)"),
            Some(Mode::Light)
        );
        assert_eq!(parse_portal_color_scheme("garbage"), None);
        assert_eq!(parse_portal_color_scheme("(<<uint32 7>>,)"), None);

        // gsettings: prefer-light / prefer-dark / default.
        assert_eq!(
            parse_gsettings_color_scheme("'prefer-light'\n"),
            Some(Mode::Light)
        );
        assert_eq!(
            parse_gsettings_color_scheme("'prefer-dark'\n"),
            Some(Mode::Dark)
        );
        assert_eq!(parse_gsettings_color_scheme("'default'\n"), None);

        // kdeglobals: only ColorScheme inside [General] counts.
        let kde = "[General]\nColorScheme=BreezeDark\n\n[Icons]\nColorScheme=BreezeLight\n";
        assert_eq!(parse_kdeglobals(kde), Some(Mode::Dark));
        assert_eq!(
            parse_kdeglobals("[General]\nColorScheme=BreezeLight\n"),
            Some(Mode::Light)
        );
        assert_eq!(parse_kdeglobals("[Icons]\nColorScheme=BreezeDark\n"), None);
        assert_eq!(parse_kdeglobals("[General]\nOther=1\n"), None);
    }

    #[test]
    fn xfconf_theme_name_only_explicit_suffixes_answer() {
        use super::parse_xfconf_theme_name;

        // Live-verified Xubuntu value is the bare `Greybird` — unknown,
        // NOT guessed Light: it falls through to GTK_THEME/Dark.
        assert_eq!(parse_xfconf_theme_name("Greybird\n"), None);
        assert_eq!(parse_xfconf_theme_name("Adwaita\n"), None);
        assert_eq!(parse_xfconf_theme_name("Breeze"), None);
        assert_eq!(parse_xfconf_theme_name(""), None);
        assert_eq!(parse_xfconf_theme_name("  \n"), None);

        // Explicit `-dark` suffixes (case-insensitive) are dark.
        for name in [
            "Greybird-dark\n",
            "Yaru-dark",
            "Elementary-dark",
            "GREYBIRD-DARK",
            "Arc-Dark",
            "  Greybird-dark  \n",
        ] {
            assert_eq!(
                parse_xfconf_theme_name(name),
                Some(Mode::Dark),
                "case: {name:?}"
            );
        }

        // Explicit `-light` suffixes are light.
        for name in ["Greybird-light\n", "Yaru-light", "Adwaita-LIGHT"] {
            assert_eq!(
                parse_xfconf_theme_name(name),
                Some(Mode::Light),
                "case: {name:?}"
            );
        }
    }
}
