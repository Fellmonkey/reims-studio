//! Reusable widgets for the launcher UI.
//!
//! Everything here is a pure `Element` builder: state stays in [`crate::Studio`]
//! and the screens compose these helpers instead of repeating the same layout.

use iced::advanced::Widget as _;
use iced::widget::{column, container, row, text};
use iced::{Length, Theme};
use reims_core::prelude::EngineRelease;
use reims_platform::{Finding, Level};
use shadcn_iced::prelude::{dialog, input};

pub mod language_picker;

use crate::Message;
use crate::Studio;
use crate::ui::element::Ui;
use crate::ui::theme::Tone;
use crate::ui::{format, theme as t, tokens};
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
    let input: Ui<'a> = input(placeholder, value)
        .on_input(on_input)
        .width(Length::Fill)
        .into();
    if rtl {
        let label: Ui<'a> = text(label.into()).size(13.0).width(Length::Fill)._boxed();
        return column![label, input].spacing(tokens::GAP_XS)._boxed();
    }
    let label: Ui<'a> = text(label.into())
        .size(13.0)
        .width(Length::Fixed(tokens::LABEL_W))
        ._boxed();
    row![label, input].spacing(tokens::GAP_SM)._boxed()
}

/// Empty element that keeps an optional slot in a column.
pub fn placeholder<'a>() -> Ui<'a> {
    iced::widget::Space::new()._boxed()
}

/// One `label → value` pair, with the label in the muted style. The label
/// stacks above the value in both directions: side by side, the label's
/// and the value's min-content widths summed past narrow grid cells and
/// long values drew past the card edge. Stacked, the value wraps at the
/// cell width in LTR and RTL alike.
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
        ._boxed();
    let value: Ui<'a> = t::body(theme, value);
    column![label, value]
        .spacing(tokens::GAP_2XS)
        .align_x(t::align_for(rtl))
        ._boxed()
}

/// One metadata cell of a two-column grid: a [`kv`] row in an equal share
/// of the parent row's width.
pub fn kv_cell<'a>(theme: &Theme, rtl: bool, label: impl Into<String>, value: String) -> Ui<'a> {
    container(kv(theme, rtl, label, value))
        .width(Length::FillPortion(1))
        ._boxed()
}

/// Primary actions followed by secondary ones, wrapping instead of
/// overflowing. In RTL the order reverses so the primary actions sit at
/// the reading start (right).
pub fn action_bar<'a>(rtl: bool, primary: Vec<Ui<'a>>, secondary: Vec<Ui<'a>>) -> Ui<'a> {
    let mut items: Vec<Ui<'a>> = primary.into_iter().chain(secondary).collect();
    if rtl {
        items.reverse();
    }
    row(items).spacing(tokens::GAP_SM).wrap()._boxed()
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
    let label_el: Ui<'a> = text(label.into()).size(13.0)._boxed();
    let chevron: Ui<'a> = match Icon::from_name(if open { "chevron-up" } else { "chevron-down" }) {
        Some(icon) => icon.sized(16)._boxed(),
        None => text(if open { "▴" } else { "▾" }).size(13.0)._boxed(),
    };
    let mut items: Vec<Ui<'a>> = Vec::new();
    if let Some(leading) = leading {
        items.push(leading);
    }
    items.push(label_el);
    if let Some(trailing) = trailing {
        items.push(trailing);
    }
    items.push(iced::widget::Space::new().width(Length::Fill)._boxed());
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

/// One selectable row with an optional leading element (an icon or a
/// color swatch); without one, a blank slot keeps every label aligned.
/// The selected entry wears the primary tint and a check at the end edge.
pub fn icon_choice_row<'a>(
    theme: &Theme,
    rtl: bool,
    leading: Option<Ui<'a>>,
    label: String,
    selected: bool,
    on_pick: Message,
) -> Ui<'a> {
    let leading_el: Ui<'a> = leading.unwrap_or_else(|| {
        iced::widget::Space::new()
            .width(Length::Fixed(16.0))
            .height(Length::Fixed(16.0))
            ._boxed()
    });
    let name_el: Ui<'a> = text(label).size(13.0).width(Length::Fill)._boxed();
    let check_el: Ui<'a> = if selected {
        text("✓").size(13.0)._boxed()
    } else {
        iced::widget::Space::new()
            .width(Length::Fixed(16.0))
            ._boxed()
    };
    let items = if rtl {
        vec![check_el, name_el, leading_el]
    } else {
        vec![leading_el, name_el, check_el]
    };
    t::primary_choice_row(
        theme,
        selected,
        row(items)
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            ._boxed(),
        on_pick,
    )
}

/// A trigger whose row list opens as one overlay panel over the card
/// instead of pushing the content below it down. The panel is a single
/// surface (no recessed tray inside it); open state is caller-controlled
/// and dismissal (pick, Escape, outside click) reports `on_dismiss`.
pub fn overlay_list<'a>(
    rtl: bool,
    trigger: Ui<'a>,
    rows: Vec<Ui<'a>>,
    width: f32,
    max_height: f32,
    open: bool,
    on_dismiss: Message,
) -> Ui<'a> {
    // Fit the panel to the rows (capped at `max_height`) instead of always
    // using the cap: a fixed cap that is not a whole number of rows leaves
    // the final row half-cut even when the list cannot scroll any further.
    // The pitch estimate carries slack so the last row sits fully inside.
    const ROW_PITCH: f32 = 41.0;
    #[expect(
        clippy::cast_precision_loss,
        reason = "rows is a dropdown row list (a handful of entries), far below 2^24"
    )]
    let count = rows.len() as f32;
    let fitted = (ROW_PITCH * count - tokens::GAP_XS + 10.0).max(ROW_PITCH);
    // Gutter on the scrollbar side (right in LTR, left in RTL, like
    // scroll_box_dir): the overlay scrollbar draws over the content edge,
    // so rows must stop short of it instead of running underneath.
    let (left, right) = if rtl {
        (tokens::SCROLL_GUTTER, 0.0)
    } else {
        (0.0, tokens::SCROLL_GUTTER)
    };
    let list: Ui<'a> = container(column(rows).spacing(tokens::GAP_XS).width(Length::Fill))
        .width(Length::Fill)
        .padding(iced::Padding {
            top: 0.0,
            right,
            bottom: 0.0,
            left,
        })
        ._boxed();
    let content: Ui<'a> = shadcn_iced::scroll_area::scroll_area(list)
        .width(Length::Fill)
        .height(Length::Fixed(fitted.min(max_height)))
        .into();
    shadcn_iced::popover::popover_with_width(trigger, content, width)
        .open(open)
        .on_dismiss(on_dismiss)
        .close_on_select(true)
        .into()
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
            ._boxed();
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
    ._boxed()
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
        .footer(row(footer).spacing(tokens::GAP_SM).wrap())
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
                right: tokens::RTL_ROW_INSET,
                bottom: 0.0,
                left: 0.0,
            })
            ._boxed();
        column![badge, message]
            .spacing(tokens::GAP_XS)
            .width(Length::Fill)
            .align_x(t::align_for(rtl))
            ._boxed()
    } else {
        row![badge, message].spacing(tokens::GAP_MD)._boxed()
    };
    let mut items: Vec<Ui<'a>> = vec![header];
    if let Some(action) = action {
        items.push(action);
    }
    column(items)
        .spacing(tokens::GAP_XS)
        .align_x(t::align_for(rtl))
        ._boxed()
}

/// One selectable engine build row, shared by the Engine page and the
/// wizard's engine step: label, install state and the size/macOS-range
/// meta line, selectable as a whole. `show_update_badge` adds the
/// "newer build available" badge (Engine page only; the wizard flow
/// picks a build to install, so an update candidate is noise there).
pub fn engine_build_row<'a>(
    studio: &'a Studio,
    theme: &'a Theme,
    index: usize,
    engine: &'a EngineRelease,
    show_update_badge: bool,
) -> Ui<'a> {
    let installed = crate::ui::engine_cache::is_installed(&studio.portable_root, &engine.engine_id);
    let active = studio.installed_engine_id.as_deref() == Some(engine.engine_id.as_str());
    let tr = &studio.locale;
    let mut badges: Vec<Ui<'a>> = Vec::new();
    if active {
        badges.push(t::badge(tr.tr("ep-badge-active"), Tone::Success));
    } else if installed {
        badges.push(t::badge(tr.tr("engine-installed"), Tone::Info));
    }
    if show_update_badge
        && studio
            .engine_update
            .state
            .candidate()
            .is_some_and(|candidate| candidate.engine_id == engine.engine_id)
    {
        badges.push(t::badge(tr.tr("ep-badge-newer"), Tone::Warning));
    }
    let mut title_items: Vec<Ui<'a>> = vec![
        text(crate::catalog::engine_label(engine, &tr.translator))
            .size(14.0)
            .width(Length::Fill)
            ._boxed(),
        row(badges).spacing(tokens::GAP_XS)._boxed(),
    ];
    if tr.rtl() {
        title_items.reverse();
    }
    let content: Ui<'a> = column![
        row(title_items)
            .spacing(tokens::GAP_XS)
            .align_y(iced::Alignment::Center),
        t::muted(
            theme,
            tr.tr_args(
                "ep-row-meta",
                &crate::i18n::make_args([
                    (
                        "size",
                        crate::i18n::owned_arg(format::bytes(engine.archive_size))
                    ),
                    ("range", crate::i18n::str_arg(&engine.supported_macos_range)),
                ]),
            ),
        ),
    ]
    .spacing(tokens::GAP_2XS)
    ._boxed();
    t::selectable_row(
        theme,
        studio.selected_engine == Some(index),
        content,
        Message::SelectEngine(index),
    )
}

/// The action under a Doctor finding: the automatic-fix button when the
/// finding has an undone fix, else a how-to-fix help button for non-Ok
/// findings. `fix_title` is the undone fix's title, already localized
/// by the caller when a translation exists; `None` when there is no
/// automatic fix.
pub fn doctor_fix_action<'a>(
    studio: &Studio,
    finding: &Finding,
    fix_title: Option<&str>,
) -> Option<Ui<'a>> {
    let tr = &studio.locale;
    if let Some(title) = fix_title {
        Some(t::secondary(
            tr.tr_args(
                "doctor-apply-fix",
                &crate::i18n::make_args([("title", crate::i18n::str_arg(title))]),
            ),
            Message::ApplyDoctorFix(finding.code.to_string()),
        ))
    } else if finding.level != Level::Ok {
        Some(t::secondary(
            tr.tr("doctor-how-to-fix"),
            Message::ShowFixHelp(finding.code),
        ))
    } else {
        None
    }
}
