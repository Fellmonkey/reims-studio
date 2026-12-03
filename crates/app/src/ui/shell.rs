//! Window shell: the page model, the post-setup frame and its labelled rail.
//!
//! A page is plain data ([`Page`]) and the chrome is one function
//! ([`frame`]), so adding a screen does not need a second navigation path.

use iced::alignment::Horizontal;
use iced::widget::{Space, column, container, row, text};
use iced::{Length, Theme};
use shadcn_iced::button as si_button;
use shadcn_iced::prelude::Icon;

use crate::ui::tokens;
use crate::ui::{Ui, theme};
use crate::{Message, SetupStep, Studio};

/// Top-level screen. Setup is the default on first launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    /// Sequential setup flow.
    Setup(SetupStep),
    /// Compact home after setup.
    Dashboard,
    /// Engine builds and the active bundle.
    Engine,
    /// Advanced settings.
    Settings,
    /// Version, paths and project links.
    About,
}

/// Previous name of [`Page`], kept so existing call sites and tests compile.
pub(crate) type Stage = Page;

impl Page {
    /// Short title shown in the window header.
    pub(crate) const fn title(self) -> &'static str {
        match self {
            Self::Setup(_) => "Setup",
            Self::Dashboard => "Virtual machine",
            Self::Engine => "Engine",
            Self::Settings => "Settings",
            Self::About => "About",
        }
    }
}

/// One entry of the navigation rail.
struct NavItem {
    /// Visible label.
    label: &'static str,
    /// Lucide icon name.
    icon: &'static str,
    /// Page that highlights this entry; `None` for plain actions.
    page: Option<Page>,
    /// Message sent when the entry is pressed.
    action: Message,
}

/// Rail contents, in render order. Setup is deliberately absent: rerunning it
/// is a maintenance action and lives on the Settings page.
const NAV: [NavItem; 4] = [
    NavItem {
        label: "Virtual machine",
        icon: "house",
        page: Some(Page::Dashboard),
        action: Message::Stage(Page::Dashboard),
    },
    NavItem {
        label: "Engine",
        icon: "cpu",
        page: Some(Page::Engine),
        action: Message::Stage(Page::Engine),
    },
    NavItem {
        label: "Settings",
        icon: "settings",
        page: Some(Page::Settings),
        action: Message::Stage(Page::Settings),
    },
    NavItem {
        label: "About",
        icon: "info",
        page: Some(Page::About),
        action: Message::Stage(Page::About),
    },
];

/// Post-setup frame with a labelled rail and a fixed status line.
pub(crate) fn frame<'a>(studio: &'a Studio, theme: &Theme, content: Ui<'a>) -> Ui<'a> {
    column![
        row![
            text("Reims Studio").size(20.0),
            theme::muted(theme, studio.stage.title()),
        ]
        .spacing(tokens::GAP_MD)
        .align_y(iced::Alignment::Center),
        theme::divider(),
        row![rail(studio.stage), content]
            .spacing(tokens::GAP_XL)
            .height(Length::Fill),
        theme::divider(),
        container(theme::feedback_line(
            theme,
            &studio.status,
            studio.last_action.as_ref()
        ))
        .width(Length::Fill)
        .align_x(Horizontal::Right),
    ]
    .spacing(tokens::GAP_LG)
    .height(Length::Fill)
    .into()
}

/// Renders the navigation rail, highlighting the entry of `current`.
fn rail<'a>(current: Page) -> Ui<'a> {
    let mut items: Vec<Ui<'a>> = NAV
        .iter()
        .map(|item| rail_button(item, item.page == Some(current)))
        .collect();
    // Exit sits at the bottom, apart from navigation, so a mis-click cannot
    // close the launcher while reaching for a page.
    items.push(Space::new().height(Length::Fill).into());
    items.push(exit_button());
    column(items)
        .spacing(tokens::GAP_XS)
        .width(Length::Fixed(tokens::RAIL_W))
        .height(Length::Fill)
        .into()
}

fn rail_button<'a>(item: &NavItem, active: bool) -> Ui<'a> {
    let glyph: Ui<'a> = match Icon::from_name(item.icon) {
        Some(icon) => icon.sized(16).into(),
        None => text(item.label).size(12.0).into(),
    };
    let label = text(item.label).size(13.0);
    si_button::Button::new(
        row![glyph, label]
            .spacing(tokens::GAP_SM)
            .width(Length::Fill),
    )
    .variant(if active {
        si_button::Variant::Secondary
    } else {
        si_button::Variant::Ghost
    })
    .width(Length::Fill)
    .on_press(item.action.clone())
    .into()
}

fn exit_button<'a>() -> Ui<'a> {
    let glyph: Ui<'a> = match Icon::from_name("log-out") {
        Some(icon) => icon.sized(16).into(),
        None => text("Exit").size(12.0).into(),
    };
    let button = si_button::Button::new(
        row![glyph, text("Exit").size(13.0)]
            .spacing(tokens::GAP_SM)
            .width(Length::Fill),
    )
    .variant(si_button::Variant::Ghost)
    .width(Length::Fill)
    .on_press(Message::Exit);
    theme::hint_side(
        button,
        "Close Reims Studio",
        shadcn_iced::primitive::Side::Right,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_has_one_nav_entry() {
        for page in [Page::Dashboard, Page::Engine, Page::Settings, Page::About] {
            let matches = NAV.iter().filter(|item| item.page == Some(page)).count();
            assert_eq!(matches, 1, "{page:?} must have exactly one rail entry");
        }
        assert!(
            NAV.iter().all(|item| item.page.is_some()),
            "one-shot actions belong outside the page list"
        );
    }

    #[test]
    fn page_titles_are_short_and_distinct() {
        let titles = [
            Page::Dashboard.title(),
            Page::Engine.title(),
            Page::Settings.title(),
            Page::About.title(),
        ];
        assert!(titles.iter().all(|title| title.len() <= 20));
        for (index, title) in titles.iter().enumerate() {
            assert!(
                !titles[index + 1..].contains(title),
                "duplicate title {title}"
            );
        }
    }
}
