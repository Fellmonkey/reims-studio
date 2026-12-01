//! The launcher UI, built on shadcn-iced components and tokens.

pub mod format;
pub mod screens;
pub mod theme;
pub mod toast;
pub mod widgets;

use iced::alignment::Horizontal;
use iced::widget::{column, container, row, text};
use iced::{Element, Length, Theme};
use shadcn_iced::button as si_button;
use shadcn_iced::prelude::{Icon, Mode, dialog};

use crate::{Message, Stage, Studio};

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
pub fn view(studio: &Studio) -> Element<'_, Message, Theme> {
    let theme = &studio.ui_theme;
    let content = match studio.stage {
        Stage::Setup(step) => screens::setup::view(studio, theme, step),
        Stage::Dashboard => frame(studio, theme, screens::dashboard::view(studio, theme)),
        Stage::Settings => frame(studio, theme, screens::settings::view(studio, theme)),
    };
    let page: Element<'_, Message, Theme> = container(content)
        .padding(16.0)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::page_style)
        .into();
    // A help dialog opened from the Recovery checklist takes priority; the
    // mandatory guide returns once the help is closed.
    if studio.install_guide && studio.fix_help.is_none() {
        let modal: Element<'_, Message, Theme> = dialog(page, true)
            .title("Install macOS in the VM")
            .description(
                "The VM boots into macOS Recovery. Do this before choosing Reinstall macOS:",
            )
            .content(
                column![
                    text(screens::setup::RECOVERY_STEPS).size(14.0),
                    text(screens::setup::RECOVERY_NOTE).size(13.0),
                ]
                .spacing(10),
            )
            .footer(row![
                si_button::button("Got it")
                    .variant(si_button::Variant::Outline)
                    .on_press(Message::CloseInstallGuide),
            ])
            .on_close(Message::CloseInstallGuide)
            .into();
        return toast::toaster(modal, &studio.toasts, Message::DismissToast, theme);
    }
    let Some(help) = &studio.fix_help else {
        return toast::toaster(page, &studio.toasts, Message::DismissToast, theme);
    };
    let steps: Vec<Element<'_, Message, Theme>> = help
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            row![
                text(format!("{}.", index + 1)).size(13.0),
                text(*step).size(14.0),
            ]
            .spacing(8)
            .into()
        })
        .collect();
    let mut buttons: Vec<Element<'_, Message, Theme>> = vec![
        si_button::button("Close")
            .variant(si_button::Variant::Outline)
            .on_press(Message::CloseFixHelp)
            .into(),
    ];
    for (label, url) in &help.docs {
        buttons.push(
            si_button::button(*label)
                .variant(si_button::Variant::Ghost)
                .on_press(Message::OpenDoc((*url).to_owned()))
                .into(),
        );
    }
    let modal: Element<'_, Message, Theme> = dialog(page, true)
        .title(help.title)
        .description(help.description)
        .content(
            column![
                text("Steps").size(13.0),
                column(steps).spacing(8),
                text("Official documentation").size(13.0),
            ]
            .spacing(10),
        )
        .footer(row(buttons).spacing(6).wrap())
        .on_close(Message::CloseFixHelp)
        .into();
    toast::toaster(modal, &studio.toasts, Message::DismissToast, theme)
}

/// Post-setup frame with an icon rail and fixed status line.
fn frame<'a>(
    studio: &'a Studio,
    theme: &Theme,
    content: Element<'a, Message, Theme>,
) -> Element<'a, Message, Theme> {
    let rail = column![
        rail_button(
            "Dashboard",
            "house",
            studio.stage == Stage::Dashboard,
            Message::Stage(Stage::Dashboard),
            theme
        ),
        rail_button(
            "Settings",
            "settings",
            studio.stage == Stage::Settings,
            Message::Stage(Stage::Settings),
            theme
        ),
        rail_button(
            "Rerun setup",
            "rotate-ccw",
            false,
            Message::RerunSetup,
            theme
        ),
        rail_button("Exit", "log-out", false, Message::Exit, theme),
    ]
    .spacing(8)
    .width(Length::Fixed(56.0));

    column![
        row![
            text("Reims Studio").size(20.0),
            theme::muted(theme, "Portable macOS virtualization"),
        ]
        .spacing(16),
        theme::divider(),
        row![rail, content].spacing(16).height(Length::Fill),
        theme::divider(),
        container(theme::feedback_line(
            theme,
            &studio.status,
            studio.last_action.as_ref()
        ))
        .width(Length::Fill)
        .align_x(Horizontal::Right),
    ]
    .spacing(12)
    .height(Length::Fill)
    .into()
}

fn rail_button<'a>(
    label: &'static str,
    icon_name: &'static str,
    active: bool,
    message: Message,
    theme: &Theme,
) -> Element<'a, Message, Theme> {
    let glyph: Element<'a, Message, Theme> = match Icon::from_name(icon_name) {
        Some(icon) => icon.sized(18).into(),
        None => text(label).size(12.0).into(),
    };
    let button = si_button::Button::new(glyph)
        .variant(if active {
            si_button::Variant::Secondary
        } else {
            si_button::Variant::Ghost
        })
        .on_press(message);
    theme::hint(button, label, theme)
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
