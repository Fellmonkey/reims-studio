//! The launcher UI, built on shadcn-iced components and tokens.

pub mod doctor;
pub mod format;
pub mod help;
pub mod load;
pub mod screens;
pub mod shell;
pub mod telemetry;
pub mod theme;
pub mod toast;
pub mod tokens;
pub mod widgets;

#[cfg(test)]
mod liveness_tests;

use iced::widget::{column, container, row, text};
use iced::{Element, Length, Theme};
use shadcn_iced::button as si_button;
use shadcn_iced::prelude::Mode;

use crate::ui::shell::Page;
use crate::{Message, Modal, Studio};

/// One rendered element of this app, so signatures name the renderer once.
pub(crate) type Ui<'a> = Element<'a, Message, Theme>;

/// Persisted appearance choices: mode, base color, accent and radius.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiPrefs {
    /// Dark or light.
    pub mode: Mode,
    /// shadcn base color (zinc, neutral, stone, ...).
    pub base: shadcn_iced::theme::BaseColor,
    /// Accent color for primary actions, or `None` for the base color.
    pub accent: Option<shadcn_iced::theme::Accent>,
    /// Corner radius preset.
    pub radius: shadcn_iced::theme::Radius,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            mode: Mode::Dark,
            base: shadcn_iced::theme::BaseColor::Zinc,
            accent: Some(shadcn_iced::theme::Accent::Blue),
            radius: shadcn_iced::theme::Radius::Default,
        }
    }
}

#[derive(serde::Deserialize)]
struct UiPreferences {
    theme: Option<String>,
    base: Option<String>,
    accent: Option<String>,
    radius: Option<String>,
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
    });
    let mode = match stored.theme.as_deref() {
        Some("light") => Mode::Light,
        _ => Mode::Dark,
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
        base,
        accent,
        radius,
    }
}

/// Persists the appearance preferences outside the launcher's core contracts.
///
/// # Errors
///
/// Returns the I/O failure text when `ui_settings.toml` cannot be replaced;
/// the caller shows it in the status line and keeps the current theme.
pub fn save_ui_prefs(root: &std::path::Path, prefs: &UiPrefs) -> Result<(), String> {
    let mode = match prefs.mode {
        Mode::Light => "light",
        Mode::Dark => "dark",
    };
    let accent = prefs.accent.map_or("none", |accent| accent.name());
    crate::fsutil::write_atomic(
        &root.join("ui_settings.toml"),
        format!(
            "theme = \"{mode}\"\nbase = \"{}\"\naccent = \"{accent}\"\nradius = \"{}\"\n",
            prefs.base.name(),
            prefs.radius.to_string().to_lowercase()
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
    let theme = &studio.ui_theme;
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
    let modal: Ui<'_> = match studio.modal {
        None => page,
        Some(Modal::FixHelp { help }) => fix_help(page, help),
    };
    toast::toaster(modal, &studio.toasts, Message::DismissToast, theme)
}

/// A Doctor finding's step-by-step explanation.
fn fix_help<'a>(page: Ui<'a>, help: &'static crate::ui::help::HelpEntry) -> Ui<'a> {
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
        column(steps).spacing(tokens::GAP_SM),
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
    use super::*;

    #[test]
    fn load_theme_defaults_to_dark() {
        let directory = tempfile::tempdir().expect("temp dir");
        assert_eq!(load_ui_prefs(directory.path()), UiPrefs::default());

        let settings = directory.path().join("ui_settings.toml");
        std::fs::write(&settings, "theme = \"sepia\"\n").expect("write fixture");
        assert_eq!(load_ui_prefs(directory.path()).mode, Mode::Dark);

        std::fs::write(&settings, "this is not toml [").expect("write fixture");
        assert_eq!(load_ui_prefs(directory.path()), UiPrefs::default());
    }

    #[test]
    fn theme_round_trips_through_ui_settings_toml() {
        let directory = tempfile::tempdir().expect("temp dir");
        let light = UiPrefs {
            mode: Mode::Light,
            ..UiPrefs::default()
        };
        save_ui_prefs(directory.path(), &light).expect("save prefs");
        assert_eq!(
            std::fs::read_to_string(directory.path().join("ui_settings.toml")).expect("read"),
            "theme = \"light\"\nbase = \"zinc\"\naccent = \"blue\"\nradius = \"default\"\n"
        );
        assert_eq!(load_ui_prefs(directory.path()), light);

        let custom = UiPrefs {
            mode: Mode::Dark,
            base: shadcn_iced::theme::BaseColor::Mauve,
            accent: None,
            radius: shadcn_iced::theme::Radius::Large,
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
}
