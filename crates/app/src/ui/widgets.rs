//! Reusable widgets for the launcher UI.
//!
//! Everything here is a pure `Element` builder: state stays in [`crate::Studio`]
//! and the screens compose these helpers instead of repeating the same layout.

use iced::widget::{column, row, text};
use iced::{Length, Theme};
use reims_platform::Level;
use shadcn_iced::prelude::{dialog, input};

use crate::Message;
use crate::ui::element::Ui;
use crate::ui::{theme as t, tokens};

/// Labelled input using the shadcn Input component.
pub fn field<'a>(
    label: &'static str,
    value: &'a str,
    placeholder: &'static str,
    on_input: fn(String) -> Message,
) -> Ui<'a> {
    row![
        text(label).size(13.0).width(Length::Fixed(tokens::LABEL_W)),
        input(placeholder, value).on_input(on_input),
    ]
    .spacing(tokens::GAP_SM)
    .into()
}

/// Empty element that keeps an optional slot in a column.
pub fn placeholder<'a>() -> Ui<'a> {
    iced::widget::Space::new().into()
}

/// One `label → value` line, with the label in the muted style.
pub fn kv<'a>(theme: &Theme, label: &'static str, value: impl Into<String>) -> Ui<'a> {
    row![t::muted(theme, label), t::body(theme, value)]
        .spacing(tokens::GAP_LG)
        .into()
}

/// Primary actions followed by secondary ones, wrapping instead of overflowing.
pub fn action_bar<'a>(primary: Vec<Ui<'a>>, secondary: Vec<Ui<'a>>) -> Ui<'a> {
    let items: Vec<Ui<'a>> = primary.into_iter().chain(secondary).collect();
    row(items).spacing(tokens::GAP_SM).wrap().into()
}

/// One button list with a single highlighted entry, on a muted tray.
///
/// Items carry their index into the caller's own list explicitly, so a
/// filtered view (for example one channel's builds) keeps the original
/// indices that [`crate::Message::SelectEngine`] expects.
pub fn choice_list<'a>(
    theme: &Theme,
    items: impl IntoIterator<Item = (usize, String)>,
    selected: Option<usize>,
    on: fn(usize) -> Message,
) -> Ui<'a> {
    let rows: Vec<Ui<'a>> = items
        .into_iter()
        .map(|(index, label)| {
            t::selectable_row(
                theme,
                is_selected(selected, index),
                text(label).into(),
                on(index),
            )
        })
        .collect();
    t::list_tray(
        theme,
        column(rows).spacing(tokens::GAP_XS).width(Length::Fill),
    )
}

/// Whether `index` is the selected entry of a [`choice_list`].
const fn is_selected(selected: Option<usize>, index: usize) -> bool {
    matches!(selected, Some(value) if value == index)
}

/// Tabs for a small `Copy` enum, one tab per label.
///
/// `from_index` maps a tab position back to its value, so the caller never
/// repeats the `match index` conversion next to the label list.
pub fn enum_tabs<'a, T: Copy + PartialEq + 'a>(
    labels: &[&'static str],
    selected: T,
    from_index: fn(usize) -> T,
    on: fn(T) -> Message,
) -> Ui<'a> {
    let mut tabs = shadcn_iced::tabs::tabs(selected, on);
    for (index, label) in labels.iter().enumerate() {
        tabs = tabs.tab(from_index(index), *label);
    }
    tabs.into()
}

/// A modal dialog over `base` with one body and a wrapping footer.
pub fn modal<'a>(
    base: Ui<'a>,
    title: &'static str,
    description: &'static str,
    body: Ui<'a>,
    footer: Vec<Ui<'a>>,
    on_close: Message,
) -> Ui<'a> {
    dialog(base, true)
        .title(title)
        .description(description)
        .content(body)
        .footer(row(footer).spacing(tokens::GAP_XS).wrap())
        .on_close(on_close)
        .into()
}

/// One finding: its code badge, message and, when present, its fix action.
///
/// The action sits under the text so a long message never squeezes a button
/// into an unreadable width.
pub fn finding_row<'a>(
    theme: &Theme,
    code: &str,
    level: Level,
    message: impl Into<String>,
    action: Option<Ui<'a>>,
) -> Ui<'a> {
    let header: Ui<'a> = row![
        t::badge(code, t::tone_for(level)),
        t::body(theme, message.into())
    ]
    .spacing(tokens::GAP_MD)
    .into();
    let mut items: Vec<Ui<'a>> = vec![header];
    if let Some(action) = action {
        items.push(action);
    }
    column(items).spacing(tokens::GAP_XS).into()
}

#[cfg(test)]
mod tests {
    use crate::ui::widgets::is_selected;

    #[test]
    fn only_the_selected_index_is_highlighted() {
        assert!(is_selected(Some(0), 0));
        assert!(!is_selected(Some(0), 1));
        assert!(!is_selected(None, 0));
    }
}
