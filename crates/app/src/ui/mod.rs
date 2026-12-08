//! The launcher UI, built on shadcn-iced components and tokens.

pub mod doctor;
pub mod element;
pub mod format;
pub mod help;
pub mod screens;
pub mod shell;
pub mod telemetry;
pub mod theme;
pub mod toast;
pub mod tokens;
pub mod widgets;

#[cfg(test)]
mod liveness_tests;

use std::sync::atomic::Ordering;

use iced::alignment::Horizontal;
use iced::widget::{column, container, row, text};
use iced::{Length, Theme};
use shadcn_iced::button as si_button;
use shadcn_iced::prelude::{Icon, Mode};
use shadcn_iced::primitive::layer::{self, Layer};

use crate::state::Page;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::update_check::{UpdateState, ring_fraction};
use crate::{Message, Modal, Studio};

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
    /// Minimize to the system tray instead of quitting when the window
    /// closes. Defaults to `true` when the persisted file predates it.
    pub tray_minimize: bool,
    /// Explicit interface language, or `None` to follow the system
    /// language (re-resolved at every launch, like the theme).
    pub language: Option<crate::i18n::Locale>,
    /// Engine channels whose updates the user subscribes to, persisted as
    /// the comma-separated `engine_update_channels` string. Absent from
    /// the file means Master only; an empty string means no offers.
    pub engine_update_channels: Vec<reims_core::prelude::Channel>,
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
            tray_minimize: true,
            language: None,
            engine_update_channels: vec![reims_core::prelude::Channel::Master],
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
    tray_minimize: Option<bool>,
    language: Option<String>,
    engine_update_channels: Option<String>,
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
        tray_minimize: None,
        language: None,
        engine_update_channels: None,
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
    UiPrefs {
        mode,
        follow_system,
        base,
        accent,
        radius,
        autoupdate: stored.autoupdate.unwrap_or(true),
        tray_minimize: stored.tray_minimize.unwrap_or(true),
        // An unknown or unshipped tag means "follow the system", never a
        // bundle that does not exist.
        language: stored
            .language
            .as_deref()
            .and_then(crate::i18n::Locale::from_tag),
        engine_update_channels: parse_engine_update_channels(
            stored.engine_update_channels.as_deref(),
        ),
    }
}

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

/// Persists the appearance preferences outside the launcher's core contracts.
///
/// # Errors
///
/// Returns the I/O failure text when `ui_settings.toml` cannot be replaced;
/// the caller shows it in the status line and keeps the current theme.
pub fn save_ui_prefs(root: &std::path::Path, prefs: &UiPrefs) -> Result<(), String> {
    // While following the system, no theme key is stored: the next launch
    // re-resolves it from the OS again.
    let theme_line = if prefs.follow_system {
        String::new()
    } else {
        let mode = match prefs.mode {
            Mode::Light => "light",
            Mode::Dark => "dark",
        };
        format!("theme = \"{mode}\"\n")
    };
    let accent = prefs.accent.map_or("none", |accent| accent.name());
    // Same rule as the theme: following the system stores no choice.
    let language_line = match prefs.language {
        Some(locale) => format!("language = \"{}\"\n", locale.tag()),
        None => String::new(),
    };
    crate::fsutil::write_atomic(
        &root.join("ui_settings.toml"),
        format!(
            "{theme_line}base = \"{}\"\naccent = \"{accent}\"\nradius = \"{}\"\nautoupdate = {}\ntray_minimize = {}\nengine_update_channels = \"{}\"\n{language_line}",
            prefs.base.name(),
            prefs.radius.to_string().to_lowercase(),
            prefs.autoupdate,
            prefs.tray_minimize,
            format_engine_update_channels(&prefs.engine_update_channels)
        )
        .as_bytes(),
    )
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

/// Renders the whole window.
pub fn view(studio: &Studio) -> Ui<'_> {
    let theme = &studio.theme.theme;
    let content = match studio.stage {
        Page::Setup(step) => screens::setup::view(studio, theme, step),
        Page::Dashboard => shell::frame(studio, theme, screens::dashboard::view(studio, theme)),
        Page::Engine => shell::frame(studio, theme, screens::engine::view(studio, theme)),
        Page::Settings => shell::frame(studio, theme, screens::settings::view(studio, theme)),
        Page::About => shell::frame(studio, theme, screens::about::view(studio, theme)),
    };
    let page: Ui<'_> = container(content)
        .padding(tokens::PAGE_PADDING)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::page_style)
        .into();
    // One modal slot means precedence is a plain `match`, not a pair of flags
    // whose combination decides what is visible.
    let modal: Ui<'_> = match studio.form.modal {
        None => page,
        Some(Modal::FixHelp { help }) => fix_help(page, studio, theme, help),
    };
    let modal = update_card_overlay(modal, studio, theme);
    toast::toaster(
        modal,
        &studio.toasts,
        Message::DismissToast,
        theme,
        studio.locale.rtl(),
    )
}

/// Layers the floating update card in the bottom-right corner, above the
/// toast stack's corner. Idle leaves the base untouched.
fn update_card_overlay<'a>(base: Ui<'a>, studio: &Studio, theme: &Theme) -> Ui<'a> {
    if matches!(studio.update.state, UpdateState::Idle) {
        return base;
    }
    Layer::new(base, update_card(studio, theme), true)
        .backdrop(None)
        .modal(false)
        .animation(layer::Animation::None)
        .align_x(if studio.locale.rtl() {
            Horizontal::Left
        } else {
            Horizontal::Right
        })
        .align_y(iced::alignment::Vertical::Bottom)
        .padding(tokens::TOAST_EDGE_PADDING)
        .into()
}

/// The floating update card: a collapsed pill, or the expanded card for the
/// current update state.
fn update_card<'a>(studio: &Studio, theme: &Theme) -> Ui<'a> {
    if !studio.update.card_open {
        let version = studio
            .update
            .state
            .version()
            .unwrap_or(env!("CARGO_PKG_VERSION"));
        let pill_label = studio.locale.tr_args(
            "update-pill",
            &crate::i18n::make_args([("version", crate::i18n::owned_arg(version.to_owned()))]),
        );
        let mut pill = si_button::button(pill_label)
            .variant(si_button::Variant::Secondary)
            .on_press(Message::ToggleUpdateCard);
        if let Some(icon) = Icon::from_name("arrow-up") {
            pill = pill.icon(icon);
        }
        return pill.into();
    }
    let body: Ui<'a> = match &studio.update.state {
        UpdateState::Idle => text("").into(),
        UpdateState::Available { candidate } => column![
            update_header(studio, &studio.locale.tr("update-available"), true),
            t::body(
                theme,
                studio.locale.tr_args(
                    "update-available-body",
                    &crate::i18n::make_args([
                        ("version", crate::i18n::owned_arg(candidate.version.clone())),
                        (
                            "current",
                            crate::i18n::owned_arg(env!("CARGO_PKG_VERSION").to_owned())
                        ),
                    ]),
                ),
            ),
            row![t::primary(
                studio.locale.tr("update-download"),
                Message::DownloadUpdate
            ),]
            .spacing(tokens::GAP_SM),
        ]
        .spacing(tokens::GAP_MD)
        .into(),
        UpdateState::Downloading { candidate } => {
            let done = studio.update.downloaded.load(Ordering::Relaxed);
            let total = studio.update.total.load(Ordering::Relaxed);
            let speed = studio.update.speed.load(Ordering::Relaxed);
            let progress = if total > 0 {
                studio.locale.tr_args(
                    "update-progress",
                    &crate::i18n::make_args([
                        (
                            "done",
                            crate::i18n::owned_arg(crate::ui::format::bytes(done)),
                        ),
                        (
                            "total",
                            crate::i18n::owned_arg(crate::ui::format::bytes(total)),
                        ),
                        (
                            "rate",
                            crate::i18n::owned_arg(crate::ui::format::bytes(speed)),
                        ),
                    ]),
                )
            } else {
                studio.locale.tr_args(
                    "update-progress-done",
                    &crate::i18n::make_args([
                        (
                            "done",
                            crate::i18n::owned_arg(crate::ui::format::bytes(done)),
                        ),
                        (
                            "rate",
                            crate::i18n::owned_arg(crate::ui::format::bytes(speed)),
                        ),
                    ]),
                )
            };
            let ring: Ui<'a> = t::progress_ring(ring_fraction(done, total), 56.0);
            let labels: Ui<'a> = column![
                text(studio.locale.tr_args(
                    "update-downloading",
                    &crate::i18n::make_args([(
                        "version",
                        crate::i18n::owned_arg(candidate.version.clone())
                    )]),
                ))
                .size(14.0)
                .align_x(studio.locale.start_align()),
                t::muted(theme, progress),
                t::secondary(
                    studio.locale.tr("update-cancel"),
                    Message::CancelUpdateDownload
                ),
            ]
            .spacing(tokens::GAP_SM)
            .align_x(studio.locale.start_align())
            .into();
            let items = if studio.locale.rtl() {
                vec![labels, ring]
            } else {
                vec![ring, labels]
            };
            row(items)
                .spacing(tokens::GAP_MD)
                .align_y(iced::Alignment::Center)
                .into()
        }
        UpdateState::Ready { candidate, .. } => column![
            update_header(studio, &studio.locale.tr("update-ready"), false),
            t::body(
                theme,
                studio.locale.tr_args(
                    "update-ready-body",
                    &crate::i18n::make_args([(
                        "version",
                        crate::i18n::owned_arg(candidate.version.clone())
                    )]),
                ),
            ),
            row![t::primary(
                studio.locale.tr("update-restart-install"),
                Message::InstallUpdate
            ),]
            .spacing(tokens::GAP_SM),
        ]
        .spacing(tokens::GAP_MD)
        .into(),
        UpdateState::Failed { message, candidate } => column![
            update_header(studio, &studio.locale.tr("update-failed"), true),
            t::body(theme, message.clone()),
            row![t::primary_enabled(
                studio.locale.tr("update-retry"),
                candidate.is_some().then_some(Message::DownloadUpdate),
            ),]
            .spacing(tokens::GAP_SM),
        ]
        .spacing(tokens::GAP_MD)
        .into(),
    };
    container(body)
        .padding(16)
        .width(Length::Fixed(320.0))
        .style(toast::surface)
        .into()
}

/// Card header: title, collapse chevron and (optionally) the dismiss cross.
fn update_header<'a>(studio: &Studio, title: &str, dismissible: bool) -> Ui<'a> {
    let mut items: Vec<Ui<'a>> = vec![
        text(title.to_owned()).size(15.0).into(),
        iced::widget::Space::new()
            .width(Length::Fill)
            .height(Length::Shrink)
            .into(),
        t::icon_action(
            "chevron-down",
            studio.locale.tr("update-collapse"),
            Some(Message::ToggleUpdateCard),
        ),
    ];
    if dismissible {
        items.push(t::icon_action(
            "x",
            studio.locale.tr("update-dismiss"),
            Some(Message::DismissUpdate),
        ));
    }
    if studio.locale.rtl() {
        items.reverse();
    }
    row(items)
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        .into()
}

/// A Doctor finding's step-by-step explanation.
fn fix_help<'a>(
    page: Ui<'a>,
    studio: &Studio,
    theme: &'a Theme,
    help: &'static crate::ui::help::HelpEntry,
) -> Ui<'a> {
    let steps: Vec<Ui<'a>> = help
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let number: Ui<'a> = text(studio.locale.digits(&format!("{}.", index + 1)))
                .size(13.0)
                .into();
            let body: Ui<'a> = text(studio.locale.tr(step))
                .size(14.0)
                .align_x(studio.locale.start_align())
                .into();
            let items = if studio.locale.rtl() {
                vec![body, number]
            } else {
                vec![number, body]
            };
            row(items).spacing(tokens::GAP_SM).into()
        })
        .collect();
    let mut buttons: Vec<Ui<'a>> = vec![
        si_button::button(studio.locale.tr("help-close"))
            .variant(si_button::Variant::Outline)
            .on_press(Message::CloseFixHelp)
            .into(),
    ];
    for (label, url) in help.docs {
        buttons.push(
            si_button::button(studio.locale.tr(label))
                .variant(si_button::Variant::Ghost)
                .on_press(Message::OpenDoc((*url).to_owned()))
                .into(),
        );
    }
    let body: Ui<'a> = column![
        text(studio.locale.tr("help-steps")).size(13.0),
        theme::list_tray(
            theme,
            column(steps).spacing(tokens::GAP_SM).width(Length::Fill),
        ),
        text(studio.locale.tr("help-docs")).size(13.0),
    ]
    .spacing(tokens::GAP_MD)
    .into();
    widgets::modal(
        studio.locale.rtl(),
        page,
        studio.locale.tr(help.title_key),
        studio.locale.tr(help.description_key),
        body,
        buttons,
        Message::CloseFixHelp,
    )
}

#[cfg(test)]
mod tests {
    use crate::ui::UiPrefs;
    use crate::ui::load_ui_prefs;
    use crate::ui::save_ui_prefs;
    use shadcn_iced::prelude::Mode;

    /// The appearance parsers are pure and run on every host: the Windows
    /// registry text, the GNOME schema answer and KDE's kdeglobals.
    #[test]
    fn appearance_probe_parsers_cover_each_desktop_source() {
        use crate::ui::{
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
            "theme = \"light\"\nbase = \"zinc\"\naccent = \"blue\"\nradius = \"default\"\nautoupdate = true\ntray_minimize = true\nengine_update_channels = \"master\"\n"
        );
        assert_eq!(load_ui_prefs(directory.path()), light);

        let custom = UiPrefs {
            mode: Mode::Dark,
            follow_system: false,
            base: shadcn_iced::theme::BaseColor::Mauve,
            accent: None,
            radius: shadcn_iced::theme::Radius::Large,
            autoupdate: false,
            tray_minimize: false,
            language: None,
            engine_update_channels: vec![
                reims_core::prelude::Channel::Master,
                reims_core::prelude::Channel::Development,
            ],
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
        // tray_minimize_defaults_on_and_round_trips: with it on, load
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
    fn tray_minimize_defaults_on_and_round_trips() {
        let directory = tempfile::tempdir().expect("temp dir");
        // A file written before the setting existed keeps the default: on.
        let settings = directory.path().join("ui_settings.toml");
        std::fs::write(&settings, "theme = \"dark\"\nautoupdate = true\n").expect("write fixture");
        assert!(load_ui_prefs(directory.path()).tray_minimize);

        // follow_system off: with it on, save stores no theme key and load
        // re-resolves the mode from the OS, so the round-trip below would
        // only hold on machines whose OS theme matches the default (dark).
        let off = UiPrefs {
            tray_minimize: false,
            follow_system: false,
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &off).expect("save prefs");
        let raw = std::fs::read_to_string(&settings).expect("read prefs");
        assert!(raw.contains("tray_minimize = false"), "{raw}");
        assert_eq!(load_ui_prefs(directory.path()), off);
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
}
