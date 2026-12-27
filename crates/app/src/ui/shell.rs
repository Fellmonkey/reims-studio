//! Window shell: the page model, the post-setup frame and its labelled rail.
//!
//! A page is plain data ([`Page`]) and the chrome is one function
//! ([`frame`]), so adding a screen does not need a second navigation path.

use iced::advanced::Widget as _;
use iced::alignment::Horizontal;
use iced::widget::{Space, column, container, row, text};
use iced::{Length, Theme};
use shadcn_iced::button as si_button;
use shadcn_iced::prelude::Icon;

use crate::ui::element::Ui;
use crate::ui::theme;
use crate::ui::tokens;
use crate::{Message, Page, Studio};

/// One entry of the navigation rail.
struct NavItem {
    /// Fluent key of the visible label, rendered in the active locale.
    label_key: &'static str,
    /// Lucide icon name.
    icon: &'static str,
    /// Page that highlights this entry; `None` for plain actions.
    page: Option<Page>,
    /// Message sent when the entry is pressed.
    action: Message,
    /// Optional dynamic badge computed from live state at render time.
    badge: NavBadge,
}

/// A rail badge showing only when its condition holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavBadge {
    /// Never shown.
    None,
    /// VM inventory: the count when more than one VM exists, else an
    /// attention mark for a broken, conflicting or elsewhere-running VM.
    VmCount,
}

/// Rail contents, in render order. Setup is deliberately absent: rerunning it
/// is a maintenance action and lives on the Settings page.
const NAV: [NavItem; 6] = [
    NavItem {
        label_key: "page-dashboard",
        icon: "house",
        page: Some(Page::Dashboard),
        action: Message::Stage(Page::Dashboard),
        badge: NavBadge::None,
    },
    NavItem {
        label_key: "page-vms",
        icon: "monitor",
        page: Some(Page::Vms),
        action: Message::Stage(Page::Vms),
        badge: NavBadge::VmCount,
    },
    NavItem {
        label_key: "page-apps",
        icon: "layout-grid",
        page: Some(Page::Apps),
        action: Message::Stage(Page::Apps),
        badge: NavBadge::None,
    },
    NavItem {
        label_key: "page-engine",
        icon: "cpu",
        page: Some(Page::Engine),
        action: Message::Stage(Page::Engine),
        badge: NavBadge::None,
    },
    NavItem {
        label_key: "page-settings",
        icon: "settings",
        page: Some(Page::Settings),
        action: Message::Stage(Page::Settings),
        badge: NavBadge::None,
    },
    NavItem {
        label_key: "page-about",
        icon: "info",
        page: Some(Page::About),
        action: Message::Stage(Page::About),
        badge: NavBadge::None,
    },
];

/// Post-setup frame with a labelled rail and a fixed status line.
///
/// RTL locales mirror the frame: the rail sits on the right, the title
/// row reads right-to-left, and the status line hugs the left (the end
/// side). Pages mirror their own rows through the shared widgets and
/// `LocaleState::start_align`; text shaping handles the script itself.
pub(crate) fn frame<'a>(studio: &'a Studio, theme: &Theme, content: Ui<'a>) -> Ui<'a> {
    let rtl = studio.locale.rtl();
    // The GitHub star sits at the header's end side on every page while
    // unstarred: the one always-visible home for the persistent
    // affordance. The fill space pushes it there; reversing for RTL
    // mirrors it to the left. Once starred the button is gone entirely.
    let mut header_items: Vec<Ui<'a>> = vec![
        text("Reims Studio")
            .size(18.0)
            .font(shadcn_iced::font::semibold())
            ._boxed(),
        theme::muted_inline(theme, studio.stage.title(&studio.locale.translator)),
        Space::new()
            .width(Length::Fill)
            .height(Length::Shrink)
            ._boxed(),
    ];
    if let Some(star) = crate::ui::github_star::persistent_button(studio) {
        header_items.push(star);
    }
    if rtl {
        header_items.reverse();
    }
    let body: Ui<'a> = if rtl {
        row![content, rail(studio, theme)]
            .spacing(tokens::GAP_XL)
            .height(Length::Fill)
            ._boxed()
    } else {
        row![rail(studio, theme), content]
            .spacing(tokens::GAP_XL)
            .height(Length::Fill)
            ._boxed()
    };
    column![
        container(
            row(header_items)
                .spacing(tokens::GAP_MD)
                .align_y(iced::Alignment::Center)
                .width(Length::Fill)
        )
        .width(Length::Fill)
        .padding(iced::Padding {
            top: 0.0,
            right: 0.0,
            bottom: tokens::GAP_SM,
            left: 0.0,
        })
        .align_x(if rtl {
            Horizontal::Right
        } else {
            Horizontal::Left
        }),
        theme::divider(),
        container(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(iced::Padding {
                top: tokens::GAP_LG,
                right: 0.0,
                bottom: tokens::GAP_LG,
                left: 0.0,
            }),
        theme::divider(),
        container(theme::feedback_line(
            theme,
            rtl,
            &studio.status,
            studio.last_action.as_ref(),
            &studio.locale.translator,
        ))
        .width(Length::Fill)
        .padding(iced::Padding {
            top: tokens::GAP_SM,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        })
        .align_x(if rtl {
            Horizontal::Left
        } else {
            Horizontal::Right
        }),
    ]
    .spacing(0)
    .height(Length::Fill)
    ._boxed()
}

/// Renders the navigation rail, highlighting the entry of the current page.
fn rail<'a>(studio: &Studio, theme: &Theme) -> Ui<'a> {
    let current = studio.stage;
    let nav: Vec<Ui<'a>> = NAV
        .iter()
        .map(|item| rail_button(studio, theme, item, item.page == Some(current)))
        .collect();
    // Exit sits at the bottom, apart from navigation, so a mis-click cannot
    // close the launcher while reaching for a page.
    column![
        theme::list_tray(
            theme,
            column(nav).spacing(tokens::GAP_XS).width(Length::Fill)
        ),
        Space::new().height(Length::Fill),
        exit_button(studio),
    ]
    .spacing(tokens::GAP_XS)
    // RTL labels (e.g. "الجهاز الظاهري") are wider than the LTR ones; give
    // the rail the extra room instead of clipping label starts.
    .width(Length::Fixed(
        tokens::RAIL_W
            + if studio.locale.rtl() {
                tokens::RAIL_RTL_EXTRA_W
            } else {
                0.0
            },
    ))
    .height(Length::Fill)
    ._boxed()
}

fn rail_button<'a>(studio: &Studio, theme: &Theme, item: &NavItem, active: bool) -> Ui<'a> {
    let label_text = studio.locale.tr(item.label_key);
    let glyph: Ui<'a> = match Icon::from_name(item.icon) {
        Some(icon) => icon.sized(16)._boxed(),
        None => text(label_text.clone()).size(12.0)._boxed(),
    };
    // No explicit alignment: right-aligning Arabic Fill text here drew
    // the label past the tray's right edge, over the icon.
    let label = text(label_text)
        .size(13.0)
        .font(if active {
            shadcn_iced::font::medium()
        } else {
            shadcn_iced::font::sans()
        })
        .width(Length::Fill);
    let mut items = if studio.locale.rtl() {
        vec![label._boxed(), glyph]
    } else {
        vec![glyph, label._boxed()]
    };
    if let NavBadge::VmCount = item.badge
        && let Some(badge) = vm_count_badge(studio)
    {
        items.push(badge);
    }
    // Extra gap in RTL: the icon's ink advance overlaps the label's first
    // letter at the shared edge otherwise.
    let gap = if studio.locale.rtl() {
        tokens::GAP_MD
    } else {
        tokens::GAP_SM
    };
    theme::selectable_row(
        theme,
        active,
        row(items).spacing(gap).width(Length::Fill)._boxed(),
        item.action.clone(),
    )
}

/// The Machines rail badge: the inventory count when more than one VM
/// exists, otherwise an attention mark when any VM is broken, conflicts
/// with the active VM's process, or runs elsewhere. Absent until the
/// first scan lands, and for the quiet single-VM case.
fn vm_count_badge(studio: &Studio) -> Option<Ui<'static>> {
    use crate::ui::theme as t;
    use crate::vm_inventory::VmStatus;

    let entries = studio.vms.list.ready()?;
    let attention = entries.iter().any(|entry| {
        matches!(entry.status, VmStatus::Broken { .. } | VmStatus::Conflict)
            || (entry.status.is_running() && !entry.is_active)
    });
    if entries.len() > 1 {
        Some(t::badge(
            studio.locale.digits(&entries.len().to_string()),
            t::Tone::Info,
        ))
    } else if attention {
        Some(t::badge("!", t::Tone::Warning))
    } else {
        None
    }
}

fn exit_button<'a>(studio: &Studio) -> Ui<'a> {
    let label = studio.locale.tr("nav-exit");
    let glyph: Ui<'a> = match Icon::from_name("log-out") {
        Some(icon) => icon.sized(16)._boxed(),
        None => text(label.clone()).size(12.0)._boxed(),
    };
    let label_el: Ui<'_> = text(label).size(13.0)._boxed();
    let items = if studio.locale.rtl() {
        vec![label_el, glyph]
    } else {
        vec![glyph, label_el]
    };
    let button = si_button::Button::new(row(items).spacing(tokens::GAP_SM).width(Length::Fill))
        .variant(si_button::Variant::Ghost)
        .width(Length::Fill)
        .on_press(Message::Exit);
    theme::hint_side(
        Ui::from(button),
        studio.locale.tr("nav-exit-tooltip"),
        if studio.locale.rtl() {
            shadcn_iced::primitive::Side::Left
        } else {
            shadcn_iced::primitive::Side::Right
        },
    )
}

#[cfg(test)]
mod tests {
    use crate::Page;
    use crate::ui::shell::NAV;

    #[test]
    fn every_page_has_one_nav_entry() {
        for page in [
            Page::Dashboard,
            Page::Vms,
            Page::Apps,
            Page::Engine,
            Page::Settings,
            Page::About,
        ] {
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
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let titles = [
            Page::Dashboard.title(&tr),
            Page::Vms.title(&tr),
            Page::Apps.title(&tr),
            Page::Engine.title(&tr),
            Page::Settings.title(&tr),
            Page::About.title(&tr),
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
