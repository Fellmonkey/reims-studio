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
#[derive(Debug, Clone, Copy, PartialEq)]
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
        if let Ok(output) = query {
            let text = String::from_utf8_lossy(&output.stdout);
            if text.contains("0x1") {
                return Mode::Light;
            }
            if text.contains("0x0") {
                return Mode::Dark;
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        let mut command = std::process::Command::new("gsettings");
        crate::output::no_console_window(&mut command);
        let query = command
            .args(["get", "org.gnome.desktop.interface", "color-scheme"])
            .output();
        if let Ok(output) = query {
            let text = String::from_utf8_lossy(&output.stdout).to_lowercase();
            if text.contains("prefer-light") {
                return Mode::Light;
            }
            if text.contains("dark") {
                return Mode::Dark;
            }
        }
        if std::env::var("GTK_THEME").is_ok_and(|value| value.contains(":dark")) {
            return Mode::Dark;
        }
    }
    Mode::Dark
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
    crate::fsutil::write_atomic(
        &root.join("ui_settings.toml"),
        format!(
            "{theme_line}base = \"{}\"\naccent = \"{accent}\"\nradius = \"{}\"\nautoupdate = {}\ntray_minimize = {}\n",
            prefs.base.name(),
            prefs.radius.to_string().to_lowercase(),
            prefs.autoupdate,
            prefs.tray_minimize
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
        Some(Modal::FixHelp { help }) => fix_help(page, theme, help),
    };
    let modal = update_card_overlay(modal, studio, theme);
    toast::toaster(modal, &studio.toasts, Message::DismissToast, theme)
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
        .align_x(Horizontal::Right)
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
        let mut pill = si_button::button(format!("Update v{version}"))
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
            update_header("Update available", true),
            t::body(
                theme,
                format!(
                    "Version {} is available. You have v{}.",
                    candidate.version,
                    env!("CARGO_PKG_VERSION")
                ),
            ),
            row![t::primary("Download", Message::DownloadUpdate),].spacing(tokens::GAP_SM),
        ]
        .spacing(tokens::GAP_MD)
        .into(),
        UpdateState::Downloading { candidate } => {
            let done = studio.update.downloaded.load(Ordering::Relaxed);
            let total = studio.update.total.load(Ordering::Relaxed);
            let speed = studio.update.speed.load(Ordering::Relaxed);
            let progress = if total > 0 {
                format!(
                    "{} / {} · {}/s",
                    crate::ui::format::bytes(done),
                    crate::ui::format::bytes(total),
                    crate::ui::format::bytes(speed)
                )
            } else {
                format!(
                    "{} downloaded · {}/s",
                    crate::ui::format::bytes(done),
                    crate::ui::format::bytes(speed)
                )
            };
            row![
                t::progress_ring(ring_fraction(done, total), 56.0),
                column![
                    text(format!("Downloading v{}", candidate.version)).size(14.0),
                    t::muted(theme, progress),
                    t::secondary("Cancel", Message::CancelUpdateDownload),
                ]
                .spacing(tokens::GAP_SM),
            ]
            .spacing(tokens::GAP_MD)
            .align_y(iced::Alignment::Center)
            .into()
        }
        UpdateState::Ready { candidate, .. } => column![
            update_header("Update ready", false),
            t::body(
                theme,
                format!("Version {} is downloaded and verified.", candidate.version),
            ),
            row![t::primary("Restart to install", Message::InstallUpdate),].spacing(tokens::GAP_SM),
        ]
        .spacing(tokens::GAP_MD)
        .into(),
        UpdateState::Failed { message, candidate } => column![
            update_header("Update failed", true),
            t::body(theme, message.clone()),
            row![t::primary_enabled(
                "Retry",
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
fn update_header<'a>(title: &str, dismissible: bool) -> Ui<'a> {
    let mut items: Vec<Ui<'a>> = vec![
        text(title.to_owned()).size(15.0).into(),
        iced::widget::Space::new()
            .width(Length::Fill)
            .height(Length::Shrink)
            .into(),
        t::icon_action(
            "chevron-down",
            "Collapse update card",
            Some(Message::ToggleUpdateCard),
        ),
    ];
    if dismissible {
        items.push(t::icon_action(
            "x",
            "Dismiss update",
            Some(Message::DismissUpdate),
        ));
    }
    row(items)
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        .into()
}

/// A Doctor finding's step-by-step explanation.
fn fix_help<'a>(
    page: Ui<'a>,
    theme: &'a Theme,
    help: &'static crate::ui::help::HelpEntry,
) -> Ui<'a> {
    let steps: Vec<Ui<'a>> = help
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            row![
                text(format!("{}.", index + 1)).size(13.0),
                text(*step).size(14.0),
            ]
            .spacing(tokens::GAP_SM)
            .into()
        })
        .collect();
    let mut buttons: Vec<Ui<'a>> = vec![
        si_button::button("Close")
            .variant(si_button::Variant::Outline)
            .on_press(Message::CloseFixHelp)
            .into(),
    ];
    for (label, url) in help.docs {
        buttons.push(
            si_button::button(*label)
                .variant(si_button::Variant::Ghost)
                .on_press(Message::OpenDoc((*url).to_owned()))
                .into(),
        );
    }
    let body: Ui<'a> = column![
        text("Steps").size(13.0),
        theme::list_tray(
            theme,
            column(steps).spacing(tokens::GAP_SM).width(Length::Fill),
        ),
        text("Official documentation").size(13.0),
    ]
    .spacing(tokens::GAP_MD)
    .into();
    widgets::modal(
        page,
        help.title,
        help.description,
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
            "theme = \"light\"\nbase = \"zinc\"\naccent = \"blue\"\nradius = \"default\"\nautoupdate = true\ntray_minimize = true\n"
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
}
