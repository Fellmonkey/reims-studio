//! OS appearance probes: Windows registry, GNOME `gsettings`, KDE.

use shadcn_iced::prelude::Mode;

/// The OS appearance right now: Windows registry, GNOME `gsettings` on
/// Linux, dark everywhere else (including unknown `GTK_THEME`).
pub fn detect_system_mode() -> Mode {
    #[cfg(windows)]
    {
        let mut command = std::process::Command::new("reg.exe");
        crate::output::no_console_window(&mut command);
        let query = command
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
                "/v",
                "AppsUseLightTheme",
            ])
            .output();
        if let Ok(output) = query
            && let Some(mode) =
                parse_reg_apps_use_light_theme(&String::from_utf8_lossy(&output.stdout))
        {
            return mode;
        }
    }
    #[cfg(target_os = "linux")]
    {
        // Preference order: GNOME `gsettings`, KDE `kdeglobals`, then the
        // `GTK_THEME` hint. Other desktops expose neither schema nor file,
        // so under follow-system they resolve to Dark (the fallthrough
        // below) unless `GTK_THEME` carries `:dark`. Reading the
        // freedesktop appearance portal (`org.freedesktop.appearance`)
        // would cover them too, but it needs a D-Bus dependency this
        // launcher otherwise avoids on the theme path.
        let mut command = std::process::Command::new("gsettings");
        crate::output::no_console_window(&mut command);
        let query = command
            .args(["get", "org.gnome.desktop.interface", "color-scheme"])
            .output();
        if let Ok(output) = query
            && let Some(mode) =
                parse_gsettings_color_scheme(&String::from_utf8_lossy(&output.stdout))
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

#[cfg(test)]
mod tests {
    use shadcn_iced::prelude::Mode;

    /// The appearance parsers are pure and run on every host: the Windows
    /// registry text, the GNOME schema answer and KDE's kdeglobals.
    #[test]
    fn appearance_probe_parsers_cover_each_desktop_source() {
        use super::{
            parse_gsettings_color_scheme, parse_kdeglobals, parse_reg_apps_use_light_theme,
        };

        // reg.exe: a DWORD value line, 0x1 light / 0x0 dark.
        let light = "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\n    AppsUseLightTheme    REG_DWORD    0x1\n";
        let dark = light.replace("0x1", "0x0");
        assert_eq!(parse_reg_apps_use_light_theme(light), Some(Mode::Light));
        assert_eq!(parse_reg_apps_use_light_theme(&dark), Some(Mode::Dark));
        assert_eq!(parse_reg_apps_use_light_theme("value not found"), None);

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
}
