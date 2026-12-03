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

use iced::widget::{column, container, row, text};
use iced::{Element, Length, Theme};
use shadcn_iced::button as si_button;
use shadcn_iced::prelude::Mode;

use crate::ui::shell::Page;
use crate::{Message, Modal, Studio};

/// One rendered element of this app, so signatures name the renderer once.
pub(crate) type Ui<'a> = Element<'a, Message, Theme>;

#[derive(serde::Deserialize)]
struct UiPreferences {
    theme: Option<String>,
}

/// Reads the persisted appearance preference; missing files default to dark.
pub fn load_theme(root: &std::path::Path) -> Mode {
    let raw = std::fs::read_to_string(root.join("ui_settings.toml")).unwrap_or_default();
    match toml::from_str::<UiPreferences>(&raw)
        .ok()
        .and_then(|preferences| preferences.theme)
        .as_deref()
    {
        Some("light") => Mode::Light,
        _ => Mode::Dark,
    }
}

/// Persists the appearance preference outside the launcher's core contracts.
///
/// # Errors
///
/// Returns the I/O failure text when `ui_settings.toml` cannot be replaced;
/// the caller shows it in the status line and keeps the current theme.
pub fn save_theme(root: &std::path::Path, mode: Mode) -> Result<(), String> {
    let value = match mode {
        Mode::Light => "light",
        Mode::Dark => "dark",
    };
    crate::fsutil::write_atomic(
        &root.join("ui_settings.toml"),
        format!("theme = \"{value}\"\n").as_bytes(),
    )
    .map_err(|error| error.to_string())
}

/// Builds the iced theme from the chosen shadcn preset.
pub fn theme_for(mode: Mode) -> Theme {
    match mode {
        Mode::Light => shadcn_iced::theme::zinc(Mode::Light).build(),
        Mode::Dark => shadcn_iced::theme::zinc(Mode::Dark).build(),
    }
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
        Some(Modal::InstallGuide) => install_guide(page),
        Some(Modal::FixHelp { help, .. }) => fix_help(page, help),
    };
    toast::toaster(modal, &studio.toasts, Message::DismissToast, theme)
}

/// The mandatory Recovery checklist shown when the install step opens.
fn install_guide<'a>(page: Ui<'a>) -> Ui<'a> {
    let body: Ui<'a> = column![
        text(screens::setup::RECOVERY_STEPS).size(14.0),
        text(screens::setup::RECOVERY_NOTE).size(13.0),
    ]
    .spacing(tokens::GAP_MD)
    .into();
    let footer: Vec<Ui<'a>> = vec![
        si_button::button("Got it")
            .variant(si_button::Variant::Outline)
            .on_press(Message::CloseInstallGuide)
            .into(),
    ];
    widgets::modal(
        page,
        "Install macOS in the VM",
        "The VM boots into macOS Recovery. Do this before choosing Reinstall macOS:",
        body,
        footer,
        Message::CloseInstallGuide,
    )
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
        assert_eq!(load_theme(directory.path()), Mode::Dark);

        let settings = directory.path().join("ui_settings.toml");
        std::fs::write(&settings, "theme = \"sepia\"\n").expect("write fixture");
        assert_eq!(load_theme(directory.path()), Mode::Dark);

        std::fs::write(&settings, "this is not toml [").expect("write fixture");
        assert_eq!(load_theme(directory.path()), Mode::Dark);
    }

    #[test]
    fn theme_round_trips_through_ui_settings_toml() {
        let directory = tempfile::tempdir().expect("temp dir");
        save_theme(directory.path(), Mode::Light).expect("save theme");
        assert_eq!(
            std::fs::read_to_string(directory.path().join("ui_settings.toml")).expect("read"),
            "theme = \"light\"\n"
        );
        assert_eq!(load_theme(directory.path()), Mode::Light);

        save_theme(directory.path(), Mode::Dark).expect("save theme");
        assert_eq!(load_theme(directory.path()), Mode::Dark);

        std::fs::write(
            directory.path().join("ui_settings.toml"),
            "theme = \"light\"\nlast_page = \"dashboard\"\n",
        )
        .expect("write fixture");
        assert_eq!(load_theme(directory.path()), Mode::Light);
    }
}
