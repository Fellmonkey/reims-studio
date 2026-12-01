//! The launcher UI, built on shadcn-iced components and tokens.

pub mod format;
pub mod help;
pub mod load;
pub mod screens;
pub mod shell;
pub mod theme;
pub mod toast;
pub mod tokens;
pub mod widgets;

use iced::widget::{column, container, row, text};
use iced::{Element, Length, Theme};
use shadcn_iced::button as si_button;
use shadcn_iced::prelude::Mode;

use crate::ui::shell::Page;
use crate::{Message, Studio};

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
        Page::Settings => shell::frame(studio, theme, screens::settings::view(studio, theme)),
    };
    let page: Ui<'_> = container(content)
        .padding(tokens::PAGE_PADDING)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::page_style)
        .into();
    // A help dialog opened from the Recovery checklist takes priority; the
    // mandatory guide returns once the help is closed.
    if studio.install_guide && studio.fix_help.is_none() {
        let body: Ui<'_> = column![
            text(screens::setup::RECOVERY_STEPS).size(14.0),
            text(screens::setup::RECOVERY_NOTE).size(13.0),
        ]
        .spacing(tokens::GAP_MD)
        .into();
        let footer: Vec<Ui<'_>> = vec![
            si_button::button("Got it")
                .variant(si_button::Variant::Outline)
                .on_press(Message::CloseInstallGuide)
                .into(),
        ];
        let modal = widgets::modal(
            page,
            "Install macOS in the VM",
            "The VM boots into macOS Recovery. Do this before choosing Reinstall macOS:",
            body,
            footer,
            Message::CloseInstallGuide,
        );
        return toast::toaster(modal, &studio.toasts, Message::DismissToast, theme);
    }
    let Some(help) = &studio.fix_help else {
        return toast::toaster(page, &studio.toasts, Message::DismissToast, theme);
    };
    let steps: Vec<Ui<'_>> = help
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
    let mut buttons: Vec<Ui<'_>> = vec![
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
    let body: Ui<'_> = column![
        text("Steps").size(13.0),
        column(steps).spacing(tokens::GAP_SM),
        text("Official documentation").size(13.0),
    ]
    .spacing(tokens::GAP_MD)
    .into();
    let modal = widgets::modal(
        page,
        help.title,
        help.description,
        body,
        buttons,
        Message::CloseFixHelp,
    );
    toast::toaster(modal, &studio.toasts, Message::DismissToast, theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_round_trips_and_tolerates_extra_keys() {
        let directory = tempfile::tempdir().expect("temp dir");
        assert_eq!(load_theme(directory.path()), Mode::Dark);
        save_theme(directory.path(), Mode::Light).expect("save theme");
        assert_eq!(load_theme(directory.path()), Mode::Light);
        std::fs::write(
            directory.path().join("ui_settings.toml"),
            "theme = \"light\"\nlast_page = \"dashboard\"\n",
        )
        .expect("write fixture");
        assert_eq!(load_theme(directory.path()), Mode::Light);
    }
}
