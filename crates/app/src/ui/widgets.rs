//! Reusable widgets for the launcher UI.
//!
//! Everything here is a pure `Element` builder: state stays in [`crate::Studio`]
//! and the screens compose these helpers instead of repeating the same layout.

use iced::widget::{column, container, row, text};
use iced::{Length, Theme};
use reims_platform::Level;
use shadcn_iced::prelude::{dialog, input};

pub mod language_picker;

use crate::Message;
use crate::Studio;
use crate::ui::element::Ui;
use crate::ui::{theme as t, tokens};
use shadcn_iced::button as si_button;
use shadcn_iced::prelude::Icon;

/// Labelled input using the shadcn Input component. In RTL the label
/// stacks above the input (full width, right-aligned): side by side the
/// long Arabic labels plus the input's placeholder overflowed narrow
/// cards. In LTR the label keeps its fixed column at the left.
pub fn field<'a>(
    rtl: bool,
    label: impl Into<String>,
    value: &'a str,
    placeholder: impl Into<String>,
    on_input: fn(String) -> Message,
) -> Ui<'a> {
    let placeholder = placeholder.into();
    let input: Ui<'a> = input(&placeholder, value)
        .on_input(on_input)
        .width(Length::Fill)
        .into();
    if rtl {
        let label: Ui<'a> = text(label.into()).size(13.0).width(Length::Fill).into();
        return column![label, input].spacing(tokens::GAP_XS).into();
    }
    let label: Ui<'a> = text(label.into())
        .size(13.0)
        .width(Length::Fixed(tokens::LABEL_W))
        .into();
    row![label, input].spacing(tokens::GAP_SM).into()
}

/// Empty element that keeps an optional slot in a column.
pub fn placeholder<'a>() -> Ui<'a> {
    iced::widget::Space::new().into()
}

/// One `label → value` line, with the label in the muted style. In RTL
/// the label stacks above the value (both right-aligned, full width):
/// side by side, long Arabic labels and values overflowed narrow grid
/// cells and drew over each other. In LTR they share one row, the value
/// taking the remaining width and wrapping inside it.
pub fn kv<'a>(
    theme: &Theme,
    rtl: bool,
    label: impl Into<String>,
    value: impl Into<String>,
) -> Ui<'a> {
    // Shrink-wrapped label (natural width); the value carries the width.
    // No explicit text alignment: on Arabic strings it made the renderer
    // draw past the bounds instead of wrapping inside them.
    let label: Ui<'a> = text(label.into())
        .size(13.0)
        .color(shadcn_iced::tokens(theme).palette.muted_foreground)
        .into();
    let value: Ui<'a> = t::body(theme, value);
    if rtl {
        return column![label, value]
            .spacing(tokens::GAP_2XS)
            .align_x(t::align_for(rtl))
            .into();
    }
    let value: Ui<'a> = container(value).width(Length::Fill).into();
    row![label, value].spacing(tokens::GAP_LG).into()
}

/// One metadata cell of a two-column grid: a [`kv`] row in an equal share
/// of the parent row's width.
pub fn kv_cell<'a>(theme: &Theme, rtl: bool, label: impl Into<String>, value: String) -> Ui<'a> {
    container(kv(theme, rtl, label, value))
        .width(Length::FillPortion(1))
        .into()
}

/// Primary actions followed by secondary ones, wrapping instead of
/// overflowing. In RTL the order reverses so the primary actions sit at
/// the reading start (right).
pub fn action_bar<'a>(rtl: bool, primary: Vec<Ui<'a>>, secondary: Vec<Ui<'a>>) -> Ui<'a> {
    let mut items: Vec<Ui<'a>> = primary.into_iter().chain(secondary).collect();
    if rtl {
        items.reverse();
    }
    row(items).spacing(tokens::GAP_SM).wrap().into()
}

/// Trigger of an inline dropdown: an outline button showing the current
/// value (optional leading swatch/icon, label, trailing parts such as a
/// code chip) and a chevron. Opens/closes on press; the expanded list is
/// rendered by the caller below it while open.
pub fn dropdown_trigger<'a>(
    rtl: bool,
    open: bool,
    leading: Option<Ui<'a>>,
    label: impl Into<String>,
    trailing: Option<Ui<'a>>,
    on_press: Message,
) -> Ui<'a> {
    let label_el: Ui<'a> = text(label.into()).size(13.0).into();
    let chevron: Ui<'a> = match Icon::from_name(if open { "chevron-up" } else { "chevron-down" }) {
        Some(icon) => icon.sized(16).into(),
        None => text(if open { "▴" } else { "▾" }).size(13.0).into(),
    };
    let mut items: Vec<Ui<'a>> = Vec::new();
    if let Some(leading) = leading {
        items.push(leading);
    }
    items.push(label_el);
    if let Some(trailing) = trailing {
        items.push(trailing);
    }
    items.push(iced::widget::Space::new().width(Length::Fill).into());
    items.push(chevron);
    if rtl {
        items.reverse();
    }
    si_button::Button::new(
        row(items)
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center),
    )
    .variant(si_button::Variant::Outline)
    .width(Length::Fill)
    .on_press(on_press)
    .into()
}

/// The expanded list of a [`dropdown_trigger`]: rows on a recessed tray
/// inside a height-capped scroll area.
pub fn dropdown_list<'a>(theme: &Theme, rows: Vec<Ui<'a>>, max_height: f32) -> Ui<'a> {
    let list = t::list_tray(
        theme,
        column(rows).spacing(tokens::GAP_XS).width(Length::Fill),
    );
    shadcn_iced::scroll_area::scroll_area(list)
        .width(Length::Fill)
        .height(Length::Fixed(max_height))
        .into()
}

/// One button list with a single highlighted entry, on a muted tray.
///
/// Items carry their index into the caller's own list explicitly, so a
/// filtered view (for example one channel's builds) keeps the original
/// indices that [`crate::Message::SelectEngine`] expects.
pub fn choice_list<'a>(
    theme: &Theme,
    rtl: bool,
    items: impl IntoIterator<Item = (usize, String)>,
    selected: Option<usize>,
    on: fn(usize) -> Message,
) -> Ui<'a> {
    let rows: Vec<Ui<'a>> = items
        .into_iter()
        .map(|(index, label)| {
            let label: Ui<'a> = container(text(label).align_x(t::align_for(rtl)))
                .width(Length::Fill)
                .into();
            t::selectable_row(theme, is_selected(selected, index), label, on(index))
        })
        .collect();
    t::list_tray(
        theme,
        column(rows).spacing(tokens::GAP_XS).width(Length::Fill),
    )
}

/// Whether the window is wide enough for two-column card grids.
pub fn wide(studio: &Studio) -> bool {
    studio.theme.viewport_w >= 1024.0
}

/// Whether the window is extra wide enough for paired dashboard cards
/// (their tables and logs need the room).
pub fn extra_wide(studio: &Studio) -> bool {
    studio.theme.viewport_w >= 1500.0
}

/// A masonry-like card packing: items flow into the currently shorter of
/// two columns (weights are rough height estimates in lines), so cards of
/// different heights pack without the voids equal-height rows leave.
/// Narrow windows get a single stacked column.
pub fn masonry<'a>(is_wide: bool, rtl: bool, items: Vec<(f32, Ui<'a>)>) -> Ui<'a> {
    if !is_wide {
        return column(items.into_iter().map(|(_, item)| item).collect::<Vec<_>>())
            .spacing(tokens::GAP_LG)
            .width(Length::Fill)
            .into();
    }
    let mut columns: [Vec<Ui<'a>>; 2] = [Vec::new(), Vec::new()];
    let mut heights = [0.0_f32; 2];
    for (weight, item) in items {
        let column = if heights[0] <= heights[1] { 0 } else { 1 };
        heights[column] += weight;
        columns[column].push(item);
    }
    let (first, second) = if rtl {
        (
            std::mem::take(&mut columns[1]),
            std::mem::take(&mut columns[0]),
        )
    } else {
        (
            std::mem::take(&mut columns[0]),
            std::mem::take(&mut columns[1]),
        )
    };
    row![
        column(first)
            .spacing(tokens::GAP_LG)
            .width(Length::FillPortion(1)),
        column(second)
            .spacing(tokens::GAP_LG)
            .width(Length::FillPortion(1)),
    ]
    .spacing(tokens::GAP_LG)
    .width(Length::Fill)
    .into()
}

/// Whether `index` is the selected entry of a [`choice_list`].
const fn is_selected(selected: Option<usize>, index: usize) -> bool {
    matches!(selected, Some(value) if value == index)
}

/// Owned copies of a static label table, for [`enum_tabs`] call sites
/// whose labels are compile-time names rather than translations.
#[must_use]
pub fn labels_vec(labels: &[&str]) -> Vec<String> {
    labels.iter().map(|label| (*label).to_owned()).collect()
}

/// Tabs for a small `Copy` enum, one tab per label.
///
/// `from_index` maps a tab position back to its value, so the caller never
/// repeats the `match index` conversion next to the label list.
pub fn enum_tabs<'a, T: Copy + PartialEq + 'a>(
    labels: Vec<String>,
    selected: T,
    from_index: fn(usize) -> T,
    on: fn(T) -> Message,
) -> Ui<'a> {
    let mut tabs = shadcn_iced::tabs::tabs(selected, on);
    for (index, label) in labels.into_iter().enumerate() {
        tabs = tabs.tab(from_index(index), label);
    }
    tabs.into()
}

/// A modal dialog over `base` with one body and a wrapping footer. In RTL
/// the footer order reverses so the first action sits at the right.
pub fn modal<'a>(
    rtl: bool,
    base: Ui<'a>,
    title: impl Into<String>,
    description: impl Into<String>,
    body: Ui<'a>,
    footer: Vec<Ui<'a>>,
    on_close: Message,
) -> Ui<'a> {
    let mut footer = footer;
    if rtl {
        footer.reverse();
    }
    dialog(base, true)
        .title(title.into())
        .description(description.into())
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
    rtl: bool,
    code: &str,
    level: Level,
    message: impl Into<String>,
    action: Option<Ui<'a>>,
) -> Ui<'a> {
    let badge: Ui<'a> = t::badge(code, t::tone_for(level));
    let message: Ui<'a> = t::body(theme, message.into());
    // In RTL the badge stacks above the message: side by side, the long
    // Arabic message's min-content pushed the row past the tray edge and
    // over the badge. Stacked, the message wraps at the tray width; the
    // right inset absorbs the draw-vs-measure overshoot at the tray edge.
    let header: Ui<'a> = if rtl {
        let message: Ui<'a> = container(message)
            .width(Length::Fill)
            .padding(iced::Padding {
                top: 0.0,
                right: 16.0,
                bottom: 0.0,
                left: 0.0,
            })
            .into();
        column![badge, message]
            .spacing(tokens::GAP_XS)
            .width(Length::Fill)
            .into()
    } else {
        row![badge, message].spacing(tokens::GAP_MD).into()
    };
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
