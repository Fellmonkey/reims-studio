//! The language picker: one row per shipped locale, shared by the welcome
//! step (bounded, with a live preview) and Settings (flowing with the
//! page). Keeping a single component is the point — a new locale appears
//! in both places by adding one registry row, never by editing a screen.
//!
//! Row anatomy, left to right: a radio disc (primary-filled with a check
//! when selected), the native name over the English name, an optional
//! "System" badge, the locale code chip, and — right-aligned — a greeting
//! in that row's own language, taken from its bundle. Selecting a row
//! re-renders the whole window in that language on the next frame.

use iced::widget::{column, container, row, text};
use iced::{Background, Border, Length, Theme};
use shadcn_iced::prelude::{Icon, input};

use crate::Message;
use crate::Studio;
use crate::i18n::{Locale, LocaleInfo};
use crate::ui::element::Ui;
use crate::ui::theme::{self as t, Tone};
use crate::ui::tokens;

/// Picker display options; the welcome step and Settings differ only here.
#[derive(Debug, Clone, Copy)]
pub struct PickerOpts {
    /// Section heading + subtitle + follow-system button.
    pub header: bool,
    /// Live preview line under the list (the welcome sentence).
    pub preview: bool,
    /// Cap the list height with its own scrollbar (welcome), instead of
    /// letting rows flow into the page scroll (Settings list mode).
    pub bounded: bool,
    /// Render as a dropdown trigger with an expandable list (Settings),
    /// instead of an always-visible list (welcome).
    pub dropdown: bool,
}

impl PickerOpts {
    /// Welcome step: full section, preview, bounded list.
    pub const WELCOME: Self = Self {
        header: true,
        preview: true,
        bounded: true,
        dropdown: false,
    };
    /// Settings card: no duplicate heading, a dropdown trigger with the
    /// list expanded underneath while open.
    pub const SETTINGS: Self = Self {
        header: false,
        preview: false,
        bounded: false,
        dropdown: true,
    };
}

/// Beyond this many locales a search field appears above the list.
const SEARCH_THRESHOLD: usize = 6;

/// Whether the picker currently shows its search field.
#[must_use]
pub fn shows_search() -> bool {
    crate::i18n::AVAILABLE.len() > SEARCH_THRESHOLD
}

/// Display order: the system-matching locale first (it is the suggested
/// pick), then the registry order. No duplicates, nothing dropped.
#[must_use]
pub fn ordered(system: Option<Locale>) -> Vec<Locale> {
    let mut locales: Vec<Locale> = crate::i18n::AVAILABLE
        .iter()
        .map(|info| Locale::from_tag(info.tag).unwrap_or_default())
        .collect();
    if let Some(system) = system
        && let Some(position) = locales.iter().position(|locale| *locale == system)
    {
        let found = locales.remove(position);
        locales.insert(0, found);
    }
    locales
}

/// Whether `info` survives the search query (native name, English name
/// or BCP 47 tag, case-insensitive). An empty query keeps everything.
#[must_use]
pub fn matches(info: &LocaleInfo, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty()
        || info.native_name.to_lowercase().contains(&query)
        || info.english_name.to_lowercase().contains(&query)
        || info.tag.to_lowercase().contains(&query)
}

/// Renders the picker for the studio's current locale state.
#[allow(clippy::cast_precision_loss, reason = "a handful of locale rows")]
pub fn view<'a>(studio: &'a Studio, theme: &'a Theme, opts: PickerOpts) -> Ui<'a> {
    let locale = &studio.locale;
    let mut sections: Vec<Ui<'a>> = Vec::new();

    if opts.header {
        sections.push(header(studio, theme));
    }
    if shows_search() {
        let placeholder = locale.tr("language-search-placeholder");
        sections.push(
            input(&placeholder, &locale.query)
                .on_input(Message::LanguageQuery)
                .into(),
        );
    }

    let visible: Vec<Locale> = ordered(locale.system_locale)
        .into_iter()
        .filter(|candidate| matches(candidate.info(), &locale.query))
        .collect();
    let rows: Vec<Ui<'a>> = visible
        .iter()
        .map(|candidate| row_for(studio, theme, *candidate))
        .collect();
    if opts.dropdown {
        return dropdown_view(studio, theme, &visible, rows);
    }
    let list: Ui<'a> = if rows.is_empty() {
        t::muted(
            theme,
            locale.tr_args(
                "language-no-match",
                &crate::i18n::make_args([("query", crate::i18n::str_arg(&locale.query))]),
            ),
        )
    } else {
        t::list_tray(
            theme,
            column(rows).spacing(tokens::GAP_XS).width(Length::Fill),
        )
    };
    sections.push(if opts.bounded {
        // Grows with the row count up to the cap, so two locales never
        // leave a tall empty scroll region behind.
        let height = ((visible.len() as f32) * 56.0 + 20.0).clamp(64.0, 248.0);
        shadcn_iced::scroll_area::scroll_area(list)
            .width(Length::Fill)
            .height(Length::Fixed(height))
            .into()
    } else {
        list
    });

    if let (Some(tag), None) = (&locale.system_tag, locale.system_locale) {
        sections.push(t::muted(
            theme,
            locale.tr_args(
                "language-system-unsupported",
                &crate::i18n::make_args([("tag", crate::i18n::str_arg(tag))]),
            ),
        ));
    }
    if opts.preview {
        sections.push(
            container(
                text(locale.tr("welcome-title"))
                    .size(13.0)
                    .color(shadcn_iced::tokens(theme).palette.primary)
                    .align_x(locale.start_align()),
            )
            .width(Length::Fill)
            .align_x(locale.start_align())
            .into(),
        );
    }

    column(sections)
        .spacing(tokens::GAP_MD)
        .width(Length::Fill)
        .into()
}

/// Settings mode: a dropdown trigger showing the active language; the
/// full row list (with search) expands underneath it while open.
#[allow(clippy::cast_precision_loss, reason = "a handful of locale rows")]
fn dropdown_view<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    visible: &[Locale],
    rows: Vec<Ui<'a>>,
) -> Ui<'a> {
    let state = &studio.locale;
    let info = state.active.info();
    let open = studio.theme.open_dropdown == Some(crate::state::Dropdown::Language);
    let globe: Ui<'a> = match Icon::from_name("globe") {
        Some(icon) => icon.sized(18).into(),
        None => text("🌐").size(15.0).into(),
    };
    let trigger = crate::ui::widgets::dropdown_trigger(
        state.rtl(),
        open,
        Some(globe),
        info.native_name,
        Some(code_chip(theme, info.tag)),
        Message::ToggleDropdown(crate::state::Dropdown::Language),
    );
    if !open {
        return trigger;
    }
    let mut items: Vec<Ui<'a>> = Vec::new();
    if shows_search() {
        let placeholder = state.tr("language-search-placeholder");
        items.push(
            input(&placeholder, &state.query)
                .on_input(Message::LanguageQuery)
                .into(),
        );
    }
    if rows.is_empty() {
        items.push(t::muted(
            theme,
            state.tr_args(
                "language-no-match",
                &crate::i18n::make_args([("query", crate::i18n::str_arg(&state.query))]),
            ),
        ));
    } else {
        let height = ((visible.len() as f32) * 56.0 + 20.0).clamp(120.0, 320.0);
        items.push(crate::ui::widgets::dropdown_list(theme, rows, height));
    }
    if let (Some(tag), None) = (&state.system_tag, state.system_locale) {
        items.push(t::muted(
            theme,
            state.tr_args(
                "language-system-unsupported",
                &crate::i18n::make_args([("tag", crate::i18n::str_arg(tag))]),
            ),
        ));
    }
    column![trigger, column(items).spacing(tokens::GAP_SM)]
        .spacing(tokens::GAP_XS)
        .width(Length::Fill)
        .into()
}

/// Section heading, subtitle and — when the user previously overrode the
/// system — the way back to it.
fn header<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let locale = &studio.locale;
    let globe: Ui<'a> = match Icon::from_name("globe") {
        Some(icon) => icon.sized(18).into(),
        None => text("🌐").size(15.0).into(),
    };
    let mut items: Vec<Ui<'a>> = vec![
        globe,
        column![
            text(locale.tr("language-title")).size(15.0),
            t::muted(theme, locale.tr("language-subtitle")),
        ]
        .spacing(tokens::GAP_2XS)
        .into(),
        iced::widget::Space::new().width(Length::Fill).into(),
    ];
    if !locale.follow_system && locale.system_locale.is_some() {
        items.push(t::secondary(
            locale.tr("language-follow-system"),
            Message::SetLanguageSystem,
        ));
    }
    if locale.rtl() {
        items.reverse();
    }
    row(items)
        .spacing(tokens::GAP_MD)
        .align_y(iced::Alignment::Center)
        .into()
}

/// One selectable locale row in the primary-tinted selected treatment.
fn row_for<'a>(studio: &'a Studio, theme: &'a Theme, locale: Locale) -> Ui<'a> {
    let info = locale.info();
    let state = &studio.locale;
    let selected = state.active == locale;
    let is_system = state.system_locale == Some(locale);
    // The greeting comes from the row's own bundle, so every row shows
    // its language the way a native speaker would greet the user.
    // Cached in the i18n module: rebuilding a translator per row would
    // re-parse the bundle on every frame.
    let greeting = crate::i18n::greeting(locale);

    let mut items: Vec<Ui<'a>> = vec![
        radio(theme, selected),
        container(
            column![
                text(info.native_name)
                    .size(14.0)
                    .align_x(state.start_align()),
                t::muted(theme, info.english_name),
            ]
            .spacing(tokens::GAP_2XS)
            .align_x(state.start_align()),
        )
        .width(Length::Fill)
        .align_x(state.start_align())
        .into(),
    ];
    if is_system {
        items.push(t::badge(state.tr("language-system"), Tone::Info));
    }
    items.push(code_chip(theme, info.tag));
    let palette = shadcn_iced::tokens(theme).palette;
    items.push(
        text(greeting)
            .size(15.0)
            .color(if selected {
                palette.primary
            } else {
                palette.muted_foreground
            })
            .into(),
    );
    // RTL reads the row from the right: radio disc at the right edge,
    // greeting at the left.
    if state.rtl() {
        items.reverse();
    }

    t::primary_choice_row(
        theme,
        selected,
        row(items)
            .spacing(tokens::GAP_MD)
            .align_y(iced::Alignment::Center)
            .into(),
        Message::SetLanguage(locale),
    )
}

/// The radio disc: primary-filled with a check when selected, a plain
/// ring otherwise.
fn radio<'a>(theme: &'a Theme, selected: bool) -> Ui<'a> {
    let palette = shadcn_iced::tokens(theme).palette;
    let glyph: Ui<'a> = if selected {
        text("✓")
            .size(11.0)
            .color(palette.primary_foreground)
            .into()
    } else {
        text("").size(11.0).into()
    };
    container(glyph)
        .width(Length::Fixed(18.0))
        .height(Length::Fixed(18.0))
        .align_x(iced::Alignment::Center)
        .align_y(iced::Alignment::Center)
        .style(move |_theme: &Theme| container::Style {
            background: if selected {
                Some(Background::Color(palette.primary))
            } else {
                None
            },
            border: Border {
                color: if selected {
                    palette.primary
                } else {
                    palette.muted_foreground
                },
                width: 1.5,
                radius: 9.0.into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// Compact monospace locale-code chip (`EN`, `RU`).
fn code_chip<'a>(theme: &'a Theme, tag: &str) -> Ui<'a> {
    let palette = shadcn_iced::tokens(theme).palette;
    let recessed = t::recessed(theme);
    container(
        text(tag.to_uppercase())
            .size(10.0)
            .font(iced::Font::MONOSPACE)
            .color(palette.muted_foreground),
    )
    .padding(iced::Padding::new(2.0).left(6.0).right(6.0))
    .style(move |_theme: &Theme| container::Style {
        background: Some(Background::Color(recessed)),
        border: Border {
            color: palette.border,
            width: 1.0,
            radius: 4.0.into(),
        },
        ..container::Style::default()
    })
    .into()
}

#[cfg(test)]
mod tests {
    use super::{matches, ordered, shows_search};
    use crate::i18n::{AVAILABLE, Locale};

    #[test]
    fn system_locale_leads_without_dropping_anyone() {
        assert_eq!(ordered(Some(Locale::RUSSIAN))[0], Locale::RUSSIAN);
        assert_eq!(ordered(Some(Locale::RUSSIAN)).len(), AVAILABLE.len());
        assert_eq!(ordered(None).len(), AVAILABLE.len());
        assert_eq!(ordered(Some(Locale::ENGLISH))[0], Locale::ENGLISH);
    }

    #[test]
    fn search_matches_native_english_and_tag() {
        let russian = Locale::RUSSIAN.info();
        assert!(matches(russian, ""));
        assert!(matches(russian, "рус"));
        assert!(matches(russian, "RUSSIAN"));
        assert!(matches(russian, " ru "));
        assert!(!matches(russian, "english"));
        let english = Locale::ENGLISH.info();
        assert!(matches(english, "english"));
        assert!(!matches(english, "рус"));
    }

    #[test]
    fn search_field_waits_for_a_long_registry() {
        assert_eq!(shows_search(), AVAILABLE.len() > 6);
    }
}
