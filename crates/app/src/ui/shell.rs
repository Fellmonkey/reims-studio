//! Window shell: the page model, the post-setup frame and its icon rail.
//!
//! A page is plain data ([`Page`]) and the chrome is one function
//! ([`frame`]), so adding a screen does not need a second navigation path.

use iced::alignment::Horizontal;
use iced::widget::{column, container, row, text};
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
    /// Advanced settings.
    Settings,
}

/// Previous name of [`Page`], kept so existing call sites and tests compile.
pub(crate) type Stage = Page;

/// One entry of the icon rail.
struct NavItem {
    /// Tooltip and fallback label.
    label: &'static str,
    /// Lucide icon name.
    icon: &'static str,
    /// Page that highlights this entry; `None` for plain actions.
    page: Option<Page>,
    /// Message sent when the entry is pressed.
    action: Message,
}

/// Rail contents, in render order: pages first, then one-shot actions.
const NAV: [NavItem; 4] = [
    NavItem {
        label: "Dashboard",
        icon: "house",
        page: Some(Page::Dashboard),
        action: Message::Stage(Page::Dashboard),
    },
    NavItem {
        label: "Settings",
        icon: "settings",
        page: Some(Page::Settings),
        action: Message::Stage(Page::Settings),
    },
    NavItem {
        label: "Rerun setup",
        icon: "rotate-ccw",
        page: None,
        action: Message::RerunSetup,
    },
    NavItem {
        label: "Exit",
        icon: "log-out",
        page: None,
        action: Message::Exit,
    },
];

/// Post-setup frame with an icon rail and fixed status line.
pub(crate) fn frame<'a>(studio: &'a Studio, theme: &Theme, content: Ui<'a>) -> Ui<'a> {
    column![
        row![
            text("Reims Studio").size(20.0),
            theme::muted(theme, "Portable macOS virtualization"),
        ]
        .spacing(tokens::GAP_XL),
        theme::divider(),
        row![rail(studio.stage, theme), content]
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

/// Renders the icon rail, highlighting the entry of `current`.
fn rail<'a>(current: Page, theme: &Theme) -> Ui<'a> {
    let items: Vec<Ui<'a>> = NAV
        .iter()
        .map(|item| rail_button(item, item.page == Some(current), theme))
        .collect();
    column(items)
        .spacing(tokens::GAP_SM)
        .width(Length::Fixed(tokens::RAIL_W))
        .into()
}

fn rail_button<'a>(item: &NavItem, active: bool, theme: &Theme) -> Ui<'a> {
    let glyph: Ui<'a> = match Icon::from_name(item.icon) {
        Some(icon) => icon.sized(18).into(),
        None => text(item.label).size(12.0).into(),
    };
    let button = si_button::Button::new(glyph)
        .variant(if active {
            si_button::Variant::Secondary
        } else {
            si_button::Variant::Ghost
        })
        .on_press(item.action.clone());
    theme::hint(button, item.label, theme)
}
