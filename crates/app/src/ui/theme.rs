//! shadcn/ui-flavoured theme helpers for the launcher.
//!
//! Every visual decision comes from the current iced theme's shadcn tokens, so
//! dark and light modes share exactly the same layout.
//!
//! Layering note: this module deliberately keeps three layers.
//!
//! * tokens and primitives — [`muted`], [`body`], [`badge`], [`progress`];
//! * composites — [`card`], [`card_headed`], [`empty_state`],
//!   [`feedback_line`];
//! * layout — [`page_style`], [`panel_style`], [`divider`], [`scroll_box`],
//!   [`hint`].
//!
//! [`Tone`] and [`Notice`] are the semantic status model, not theme data. They
//! live here because every consumer of the model also renders it through this
//! module, and moving them into a new file would only add a module boundary
//! without reducing the total code. Spacing and size numbers live in
//! [`crate::ui::tokens`].

use crate::Message;
use iced::advanced::Widget as _;
use iced::widget::canvas::{self, Canvas};
use iced::widget::{Stack, button, container, text};
use iced::{Background, Border, Length, Point, Rectangle, Renderer, Theme, mouse};
use shadcn_iced::button::{self as si_button, Size as ButtonSize};
use shadcn_iced::prelude::Icon;
use shadcn_iced::primitive::Side;
use shadcn_iced::tooltip::tooltip;
use shadcn_iced::{
    alert as si_alert, badge as si_badge, card as si_card, empty as si_empty,
    progress as si_progress, scroll_area, separator, skeleton as si_skeleton, tokens,
};

use reims_platform::Level;

use crate::ActionFeedback;
use crate::ui::element::Ui;
use crate::ui::tokens;

/// Semantic tone of a status message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Neutral information.
    Info,
    /// Successful action.
    Success,
    /// Advisory finding.
    Warning,
    /// Blocking failure.
    Error,
}

/// Maps a preflight severity to its badge tone.
pub(crate) fn tone_for(level: Level) -> Tone {
    match level {
        Level::Ok => Tone::Success,
        Level::Warning => Tone::Warning,
        Level::Blocker => Tone::Error,
    }
}

/// A status message with an explicit tone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Severity of the message.
    pub tone: Tone,
    /// Message text.
    pub text: String,
}

impl Notice {
    /// Creates an informational notice.
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            tone: Tone::Info,
            text: text.into(),
        }
    }
    /// Creates a success notice.
    pub fn success(text: impl Into<String>) -> Self {
        Self {
            tone: Tone::Success,
            text: text.into(),
        }
    }
    /// Creates a warning notice.
    pub fn warning(text: impl Into<String>) -> Self {
        Self {
            tone: Tone::Warning,
            text: text.into(),
        }
    }
    /// Creates an error notice.
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            tone: Tone::Error,
            text: text.into(),
        }
    }
    /// Creates a notice carrying the given tone.
    pub fn with_tone(tone: Tone, text: impl Into<String>) -> Self {
        let text = text.into();
        match tone {
            Tone::Info => Self::info(text),
            Tone::Success => Self::success(text),
            Tone::Warning => Self::warning(text),
            Tone::Error => Self::error(text),
        }
    }
}

/// Relative luminance of a color's RGB (its alpha ignored), for choosing
/// which way a surface is deepened: toward black on a light theme, and
/// further toward black past a dark theme's already dark surfaces.
fn luminance(color: iced::Color) -> f32 {
    0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b
}

/// A surface one step deeper than the card it sits on: the page behind the
/// cards, and the recessed panels inside them. Darkening the card color
/// toward black reads as a groove in both themes (a grey well on light, a
/// near-black well on dark), where the flat `muted` tray merges with a
/// card of nearly the same tone.
pub(crate) fn recessed(theme: &Theme) -> iced::Color {
    let card = tokens(theme).palette.card;
    let toward = if luminance(card) > 0.5 { 0.10 } else { 0.38 };
    blend(
        card,
        iced::Color {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: card.a,
        },
        toward,
    )
}

/// The shadow a raised card casts on the page: soft and short on light,
/// longer and heavier on dark, where nothing else separates card from page.
fn raised_shadow(theme: &Theme) -> iced::Shadow {
    let dark = luminance(tokens(theme).palette.background) <= 0.5;
    iced::Shadow {
        color: iced::Color {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: if dark { 0.45 } else { 0.14 },
        },
        offset: iced::Vector::new(0.0, if dark { 4.0 } else { 2.0 }),
        blur_radius: if dark { 16.0 } else { 10.0 },
    }
}

/// Lifts a finished card element off the page: the card's own ring is a
/// tenth of the foreground color and alone it merges with the page in
/// both themes, so the wrapper adds the same-strength border at the
/// card's radius and the raised shadow.
fn raised<'a>(card: Ui<'a>) -> Ui<'a> {
    container(card)
        .width(Length::Fill)
        .style(move |theme: &Theme| container::Style {
            border: Border {
                color: tokens(theme).palette.border,
                width: 1.0,
                radius: tokens(theme).radius_xl().into(),
            },
            shadow: raised_shadow(theme),
            ..container::Style::default()
        })
        ._boxed()
}

/// Surface style that paints the whole window with the background token,
/// deepened so the cards raised on it read as a layer instead of the same
/// plane: the page sits a step below the card color in both themes.
pub fn page_style(theme: &Theme) -> container::Style {
    let palette = tokens(theme).palette;
    let background = palette.background;
    let deepened = blend(
        background,
        iced::Color {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: background.a,
        },
        if luminance(background) > 0.5 {
            0.05
        } else {
            0.40
        },
    );
    container::Style {
        background: Some(Background::Color(deepened)),
        text_color: Some(palette.foreground),
        ..container::Style::default()
    }
}

/// Sidebar surface for the wizard's step rail.
pub fn panel_style(theme: &Theme) -> container::Style {
    let palette = tokens(theme).palette;
    container::Style {
        background: Some(Background::Color(palette.card)),
        border: iced::Border {
            color: palette.border,
            width: 1.0,
            radius: 12.0.into(),
        },
        shadow: raised_shadow(theme),
        ..container::Style::default()
    }
}

/// Returns a shadcn card with a title and one body element. In RTL the
/// heading is rendered inside the content, right-aligned to the reading
/// start, because the library card header always aligns left.
pub fn card<'a>(rtl: bool, title: impl Into<String>, body: Ui<'a>) -> Ui<'a> {
    let title = title.into();
    if !rtl {
        return raised(
            si_card::card()
                .title(title)
                .content(body)
                .width(Length::Fill)
                .into(),
        );
    }
    let heading: Ui<'a> = container(text(title).size(15.0).width(Length::Fill))
        .width(Length::Fill)
        .align_x(iced::alignment::Horizontal::Right)
        ._boxed();
    // Right inset: Arabic lines measure slightly narrower than they draw
    // in this renderer, so right-edge text overshoots the card border by
    // a few percent of the line length. The inset absorbs that overshoot.
    let content: Ui<'a> = container(iced::widget::column![heading, body].spacing(tokens::GAP_MD))
        .width(Length::Fill)
        .padding(iced::Padding {
            top: 0.0,
            right: RTL_CARD_INSET,
            bottom: 0.0,
            left: 0.0,
        })
        ._boxed();
    raised(
        si_card::card()
            .header_border(false)
            .content(content)
            .width(Length::Fill)
            .into(),
    )
}

/// Returns a shadcn card with eyebrow, title, metadata and a header divider.
///
/// An empty `meta` omits the description entirely: si_card treats
/// `.description("")` as a present (empty) text element inside its spaced
/// header column, so skipping the call is what actually declutters the card.
/// In RTL the heading block is rendered inside the content, right-aligned
/// (see [`card`]).
pub fn card_headed<'a>(
    rtl: bool,
    eyebrow_text: impl Into<String>,
    title: impl Into<String>,
    meta: impl Into<String>,
    body: Ui<'a>,
) -> Ui<'a> {
    let eyebrow_text = eyebrow_text.into();
    let title = title.into();
    let meta = meta.into();
    // One heading line: an empty eyebrow (or one that repeats the title)
    // must not leave a dangling separator or read twice.
    let heading_text = match (eyebrow_text.trim(), title.trim()) {
        ("", title) => title.to_owned(),
        (eyebrow, "") => eyebrow.to_owned(),
        (eyebrow, title) if eyebrow == title => eyebrow.to_owned(),
        (eyebrow, title) => format!("{eyebrow} · {title}"),
    };
    if !rtl {
        let card = si_card::card().title(heading_text);
        let card = if meta.is_empty() {
            card
        } else {
            card.description(meta)
        };
        // No header border: with one, si_card adds a full spacing of padding
        // under the header on top of the content's own top padding, which
        // reads as a large empty band under every card title.
        return raised(
            card.header_border(false)
                .content(body)
                .width(Length::Fill)
                .into(),
        );
    }
    let mut heading_items: Vec<Ui<'a>> = vec![
        container(text(heading_text).size(15.0).width(Length::Fill))
            .width(Length::Fill)
            .align_x(iced::alignment::Horizontal::Right)
            ._boxed(),
    ];
    if !meta.is_empty() {
        heading_items.push(
            container(text(meta).size(13.0).width(Length::Fill))
                .width(Length::Fill)
                .align_x(iced::alignment::Horizontal::Right)
                ._boxed(),
        );
    }
    let heading: Ui<'a> = iced::widget::column(heading_items)
        .spacing(tokens::GAP_2XS)
        ._boxed();
    // Right inset absorbs the Arabic draw-vs-measure overshoot (see `card`).
    let content: Ui<'a> = container(iced::widget::column![heading, body].spacing(tokens::GAP_MD))
        .width(Length::Fill)
        .padding(iced::Padding {
            top: 0.0,
            right: RTL_CARD_INSET,
            bottom: 0.0,
            left: 0.0,
        })
        ._boxed();
    raised(
        si_card::card()
            .header_border(false)
            .content(content)
            .width(Length::Fill)
            .into(),
    )
}

/// Right inset for RTL cards: Arabic lines measure slightly narrower than
/// they draw in this renderer, so right-edge text would otherwise overshoot
/// the card border by a few percent of the line length.
const RTL_CARD_INSET: f32 = 40.0;

/// Reading-start alignment for a layout direction: right in RTL, left in LTR.
pub fn align_for(rtl: bool) -> iced::alignment::Horizontal {
    if rtl {
        iced::alignment::Horizontal::Right
    } else {
        iced::alignment::Horizontal::Left
    }
}

/// Returns secondary text in the muted-foreground token. The text takes
/// the full available width and wraps inside it: a shrink-wrapped text
/// reports its single-line width as min-content, which stretches cards
/// past their column (visible with long Arabic labels/values in rows).
///
/// No explicit horizontal alignment: with Arabic text, an explicit
/// right alignment on a Fill text made the renderer draw the line past
/// the right edge instead of wrapping inside the bounds. The bidi
/// paragraph alignment still applies, and containers/columns position
/// the block (`align_x` on the container, not the text).
pub fn muted<'a>(theme: &Theme, value: impl Into<String>) -> Ui<'a> {
    text(value.into())
        .size(13.0)
        .color(tokens(theme).palette.muted_foreground)
        .width(Length::Fill)
        ._boxed()
}

/// Returns muted text sized to its content, for rows that also hold
/// controls. [`muted`] fills the row, and inside a wrapping row a Fill
/// child claims a whole line for itself, pushing sibling controls onto
/// their own line at every width. The row still bounds this caption, so
/// it wraps at the card edge instead of stretching it.
pub fn muted_inline<'a>(theme: &Theme, value: impl Into<String>) -> Ui<'a> {
    text(value.into())
        .size(13.0)
        .color(tokens(theme).palette.muted_foreground)
        ._boxed()
}

/// Returns body text in the foreground token (see [`muted`] for why it
/// fills the available width and carries no explicit alignment).
pub fn body<'a>(theme: &Theme, value: impl Into<String>) -> Ui<'a> {
    text(value.into())
        .size(14.0)
        .color(tokens(theme).palette.foreground)
        .width(Length::Fill)
        ._boxed()
}

/// Returns a primary action button.
pub fn primary<'a>(label: impl Into<String>, message: crate::Message) -> Ui<'a> {
    si_button::button(label.into()).on_press(message).into()
}

/// Returns a primary button that can be visibly disabled.
pub fn primary_enabled<'a>(label: impl Into<String>, message: Option<crate::Message>) -> Ui<'a> {
    si_button::button(label.into())
        .on_press_maybe(message.clone())
        .disabled(message.is_none())
        .into()
}

/// Returns a secondary action button.
pub fn secondary<'a>(label: impl Into<String>, message: crate::Message) -> Ui<'a> {
    si_button::button(label.into())
        .variant(si_button::Variant::Secondary)
        .on_press(message)
        .into()
}

/// Returns a secondary button that can be visibly disabled.
pub fn secondary_enabled<'a>(label: impl Into<String>, message: Option<crate::Message>) -> Ui<'a> {
    si_button::button(label.into())
        .variant(si_button::Variant::Secondary)
        .on_press_maybe(message.clone())
        .disabled(message.is_none())
        .into()
}

/// Returns a labelled primary button with a Lucide icon.
pub fn primary_icon<'a>(
    label: impl Into<String>,
    name: &'static str,
    message: Option<crate::Message>,
) -> Ui<'a> {
    let button = si_button::button(label.into());
    let button = match Icon::from_name(name) {
        Some(icon) => button.icon(icon),
        None => button,
    };
    button
        .on_press_maybe(message.clone())
        .disabled(message.is_none())
        .into()
}

/// Returns a labelled secondary button with a Lucide icon.
pub fn secondary_icon<'a>(
    label: impl Into<String>,
    name: &'static str,
    message: Option<crate::Message>,
) -> Ui<'a> {
    let button = si_button::button(label.into()).variant(si_button::Variant::Secondary);
    let button = match Icon::from_name(name) {
        Some(icon) => button.icon(icon),
        None => button,
    };
    button
        .on_press_maybe(message.clone())
        .disabled(message.is_none())
        .into()
}

/// Returns a square secondary icon button with a tooltip.
///
/// Icon-only controls carry their label in the tooltip, so a compact action
/// bar stays readable without repeating the same words as text buttons.
pub fn icon_action<'a>(
    name: &'static str,
    label: impl Into<String>,
    message: Option<crate::Message>,
) -> Ui<'a> {
    let label = label.into();
    let glyph: Ui<'a> = match Icon::from_name(name) {
        Some(icon) => icon.sized(16)._boxed(),
        None => text(label.clone()).size(11.0)._boxed(),
    };
    let button = si_button::Button::new(glyph)
        .size(ButtonSize::Icon)
        .variant(si_button::Variant::Secondary)
        .on_press_maybe(message.clone())
        .disabled(message.is_none());
    hint(Ui::from(button), label)
}

/// Returns a callout with an icon, a title and a description line.
pub fn callout<'a>(
    title: impl Into<String>,
    description: impl Into<String>,
    icon_name: &'static str,
) -> Ui<'a> {
    let mut alert = si_alert::alert(title.into());
    if let Some(icon) = Icon::from_name(icon_name) {
        alert = alert.icon(icon);
    }
    alert.description(description.into()).into()
}

/// Returns a destructive callout for a blocked or failed state.
pub fn callout_destructive<'a>(
    title: impl Into<String>,
    description: impl Into<String>,
    icon_name: &'static str,
) -> Ui<'a> {
    let mut alert = si_alert::alert(title.into()).variant(si_alert::Variant::Destructive);
    if let Some(icon) = Icon::from_name(icon_name) {
        alert = alert.icon(icon);
    }
    alert.description(description.into()).into()
}

/// Returns a full-width pulsing placeholder block for a loading row.
pub fn skeleton_block<'a>(height: f32) -> Ui<'a> {
    si_skeleton::skeleton(Length::Fill, height).into()
}

/// Returns a small round color swatch with a border ring, for color
/// pickers (base/accent popover rows and triggers).
pub fn swatch<'a>(theme: &Theme, color: iced::Color, size: f32) -> Ui<'a> {
    let border = tokens(theme).palette.border;
    container(text(""))
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .style(move |_theme: &Theme| container::Style {
            background: Some(Background::Color(color)),
            border: Border {
                color: border,
                width: 1.0,
                radius: (size / 2.0).into(),
            },
            ..container::Style::default()
        })
        ._boxed()
}

/// Returns a badge for a semantic tone.
pub fn badge<'a>(value: impl Into<String>, tone: Tone) -> Ui<'a> {
    let variant = match tone {
        Tone::Success => si_badge::Variant::Default,
        Tone::Warning => si_badge::Variant::Outline,
        Tone::Error => si_badge::Variant::Destructive,
        Tone::Info => si_badge::Variant::Secondary,
    };
    si_badge::badge(value.into()).variant(variant).into()
}

/// Shortens a notice so it cannot push the footer badge off screen.
fn shortened(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_owned();
    }
    let mut text: String = value.chars().take(limit.saturating_sub(1)).collect();
    text.push('…');
    text
}

/// Returns the footer: one status line and at most one compact badge.
///
/// The status text carries the notice tone (error reads destructive, success
/// reads primary) instead of always muted grey, so a failure and a success
/// are distinguishable at a glance. In RTL the badge precedes the text
/// (reading order) and the text aligns to the right.
pub fn feedback_line<'a>(
    theme: &Theme,
    rtl: bool,
    status: &Notice,
    action: Option<&ActionFeedback>,
) -> Ui<'a> {
    let palette = tokens(theme).palette;
    let tone_color = match status.tone {
        Tone::Success => palette.primary,
        Tone::Warning => palette.chart[1],
        Tone::Error => palette.destructive,
        Tone::Info => palette.muted_foreground,
    };
    let badge_el: Option<Ui<'a>> = action.map(|action| {
        let tone = if action.ok {
            Tone::Success
        } else {
            Tone::Error
        };
        badge(format!("{} · {} ms", action.label, action.elapsed_ms), tone)
    });
    let text_el: Ui<'a> = text(shortened(&status.text, 72))
        .size(13.0)
        .color(tone_color)
        .align_x(align_for(rtl))
        ._boxed();
    let mut items: Vec<Ui<'a>> = Vec::new();
    if rtl {
        if let Some(badge_el) = badge_el {
            items.push(badge_el);
        }
        items.push(text_el);
    } else {
        items.push(text_el);
        if let Some(badge_el) = badge_el {
            items.push(badge_el);
        }
    }
    iced::widget::row(items)
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        ._boxed()
}

/// Returns a 1px separator.
pub fn divider<'a>() -> Ui<'a> {
    separator::separator()._boxed()
}

/// Returns a ScrollArea that fills the space left by sibling widgets.
///
/// Content gets a gutter on the scrollbar side so the overlay scrollbar
/// never draws over cards or text at the viewport edge. Direction-aware:
/// the gutter follows the scrollbar side
/// (right in LTR, left in RTL).
pub fn scroll_box_dir<'a>(
    rtl: bool,
    content: impl iced::advanced::widget::Widget<Message, Theme, Renderer> + 'a,
) -> Ui<'a> {
    let (left, right) = if rtl {
        (tokens::SCROLL_GUTTER, 0.0)
    } else {
        (0.0, tokens::SCROLL_GUTTER)
    };
    scroll_area::scroll_area(
        container(content._boxed())
            .padding(iced::Padding {
                top: 0.0,
                right,
                bottom: 0.0,
                left,
            })
            .width(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    // Page-level smooth scrolling on the software renderer drops frames
    // mid-ease (full-page damage + blur shadows), which reads as swimming;
    // discrete wheel steps are instant instead. Bounded areas keep theirs.
    .smooth_scroll(false)
    .into()
}

/// Returns an empty state with a call to action.
pub fn empty_state<'a>(
    title: impl Into<String>,
    hint: impl Into<String>,
    action_label: impl Into<String>,
    message: crate::Message,
) -> Ui<'a> {
    si_empty::empty(title.into())
        .description(hint.into())
        .extra(primary(action_label, message))
        .bordered(true)
        .into()
}

/// Returns a shadcn progress bar from a fraction (0..=1).
pub fn progress<'a>(fraction: f32) -> Ui<'a> {
    si_progress::progress(fraction.clamp(0.0, 1.0) * 100.0)._boxed()
}

/// Returns a byte progress bar.
pub fn bytes<'a>(downloaded: u64, total: u64) -> Ui<'a> {
    progress(ratio(downloaded, total))
}

/// Returns a circular progress ring with the percent in the middle.
///
/// The ring is a canvas: a muted track circle behind an arc trimmed by the
/// (clamped) fraction, starting at the top and sweeping clockwise. Redraws
/// ride the app's tick/animation messages, like the toast spinner.
pub fn progress_ring<'a>(fraction: f32, size: f32) -> Ui<'a> {
    let clamped = fraction.clamp(0.0, 1.0);
    let percent = crate::update_check::ring_percent(clamped);
    let ring: Ui<'a> = Canvas::new(ProgressRing { fraction: clamped })
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        ._boxed();
    let label: Ui<'a> = container(text(format!("{percent}%")).size(12.0))
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .align_x(iced::alignment::Horizontal::Center)
        .align_y(iced::alignment::Vertical::Center)
        ._boxed();
    Stack::new().push(ring).push(label)._boxed()
}

/// Canvas program drawing the progress ring's track and trimmed arc.
#[derive(Debug, Clone, Copy)]
struct ProgressRing {
    /// Arc sweep as a fraction of a full turn, already clamped to `0..=1`.
    fraction: f32,
}

impl<M> canvas::Program<M> for ProgressRing {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let palette = tokens(theme).palette;
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);
        let radius = (bounds.width.min(bounds.height) / 2.0 - 4.0).max(1.0);
        frame.stroke(
            &canvas::Path::circle(center, radius),
            canvas::Stroke::default()
                .with_width(5.0)
                .with_color(palette.border),
        );
        let fraction = self.fraction.clamp(0.0, 1.0);
        if fraction > 0.0 {
            let start = -std::f32::consts::FRAC_PI_2;
            let arc = canvas::Path::new(|builder| {
                builder.arc(canvas::path::Arc {
                    center,
                    radius,
                    start_angle: iced::Radians(start),
                    end_angle: iced::Radians(start + fraction * std::f32::consts::TAU),
                });
            });
            frame.stroke(
                &arc,
                canvas::Stroke::default()
                    .with_width(5.0)
                    .with_color(palette.primary)
                    .with_line_cap(canvas::LineCap::Round),
            );
        }
        vec![frame.into_geometry()]
    }
}

/// `done / total` as a 0..=1 fraction, `0.0` when the total is unknown.
///
/// A progress bar resolves about a thousand positions, so the precision lost
/// when a byte counter above 2^24 is narrowed to `f32` is not visible.
#[expect(
    clippy::cast_precision_loss,
    reason = "progress bar resolution: a byte counter above 2^24 narrowed to f32 is not visible at ~1000 positions"
)]
fn ratio(done: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        done as f32 / total as f32
    }
}

/// Returns a tooltip-wrapped element, used for icon-only controls.
///
/// The bubble comes from shadcn-iced (`bg-foreground text-background`), so the
/// caption cannot drift away from the theme the way a hand-coloured iced
/// tooltip did.
pub fn hint<'a>(
    content: impl iced::advanced::widget::Widget<Message, Theme, Renderer> + 'a,
    label: impl Into<String>,
) -> Ui<'a> {
    hint_side(content, label, Side::Top)
}

/// Returns a tooltip-wrapped element shown on a chosen side.
pub fn hint_side<'a>(
    content: impl iced::advanced::widget::Widget<Message, Theme, Renderer> + 'a,
    label: impl Into<String>,
    side: Side,
) -> Ui<'a> {
    tooltip(content._boxed(), label.into())
        .side(side)
        .offset(6.0)
        .into()
}

/// Returns a square icon button that stays highlighted while `selected`.
pub fn icon_choice<'a>(
    name: &'static str,
    label: impl Into<String>,
    selected: bool,
    message: crate::Message,
) -> Ui<'a> {
    let label = label.into();
    let glyph: Ui<'a> = match Icon::from_name(name) {
        Some(icon) => icon.sized(16)._boxed(),
        None => text(label.clone()).size(11.0)._boxed(),
    };
    let button = si_button::Button::new(glyph)
        .size(ButtonSize::Icon)
        .variant(if selected {
            si_button::Variant::Secondary
        } else {
            si_button::Variant::Ghost
        })
        .on_press(message);
    hint(Ui::from(button), label)
}

/// Returns a destructive button that can be visibly disabled.
pub fn destructive_enabled<'a>(
    label: impl Into<String>,
    message: Option<crate::Message>,
) -> Ui<'a> {
    si_button::button(label.into())
        .variant(si_button::Variant::Destructive)
        .on_press_maybe(message.clone())
        .disabled(message.is_none())
        .into()
}

/// Returns a monospaced command block on the muted surface.
pub fn code<'a>(theme: &Theme, value: impl Into<String>) -> Ui<'a> {
    let palette = tokens(theme).palette;
    container(
        text(value.into())
            .size(12.0)
            .font(iced::Font::MONOSPACE)
            .width(Length::Fill),
    )
    .padding(tokens::GAP_SM)
    .width(Length::Fill)
    .style(move |theme: &Theme| container::Style {
        background: Some(Background::Color(recessed(theme))),
        border: Border {
            color: palette.border,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..container::Style::default()
    })
    ._boxed()
}

/// Wraps list content in a recessed tray: a surface a step deeper than
/// the card, so lists read as a groove cut into the card instead of
/// floating on its background at nearly the same tone. Same surface
/// family as [`code`], [`inset_panel`] and the tab tray.
pub fn list_tray<'a>(
    theme: &Theme,
    content: impl iced::advanced::widget::Widget<Message, Theme, Renderer> + 'a,
) -> Ui<'a> {
    let palette = tokens(theme).palette;
    container(content)
        .padding(tokens::GAP_SM)
        .width(Length::Fill)
        .style(move |theme: &Theme| container::Style {
            background: Some(Background::Color(recessed(theme))),
            border: Border {
                color: palette.border,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        })
        ._boxed()
}

/// Wraps a sub-section in a recessed panel: the deeper surface with the
/// card's border around it, for a group of controls that belongs to one
/// another (a small editor inside a card) so the group reads as one
/// sunken area instead of more lines at the card's own tone.
pub fn inset_panel<'a>(
    theme: &Theme,
    content: impl iced::advanced::widget::Widget<Message, Theme, Renderer> + 'a,
) -> Ui<'a> {
    let palette = tokens(theme).palette;
    container(content)
        .padding(tokens::GAP_MD)
        .width(Length::Fill)
        .style(move |theme: &Theme| container::Style {
            background: Some(Background::Color(recessed(theme))),
            border: Border {
                color: palette.border,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        })
        ._boxed()
}

/// Blends two colors; 0.0 is `a`, 1.0 is `b`.
///
fn blend(a: iced::Color, b: iced::Color, t: f32) -> iced::Color {
    let mix = |x: f32, y: f32| x + (y - x) * t;
    iced::Color {
        r: mix(a.r, b.r),
        g: mix(a.g, b.g),
        b: mix(a.b, b.b),
        a: mix(a.a, b.a),
    }
}

/// Returns a full-width selectable list row.
///
/// The selected row is a raised `card` plaquette on the muted tray (the
/// active-tab pattern); hover is the half-step blend between tray and card,
/// so hover never equals selected the way the library's
/// Secondary/Ghost pair does when `muted == secondary`.
pub fn selectable_row<'a>(
    theme: &Theme,
    selected: bool,
    content: Ui<'a>,
    on_press: crate::Message,
) -> Ui<'a> {
    let palette = tokens(theme).palette;
    let hover = blend(palette.muted, palette.card, 0.5);
    button(content)
        .width(Length::Fill)
        .padding(
            iced::Padding::new(tokens::GAP_XS)
                .left(tokens::GAP_MD)
                .right(tokens::GAP_MD),
        )
        .on_press(on_press)
        .style(move |_theme, status| {
            let background = if selected {
                Some(palette.card)
            } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                Some(hover)
            } else {
                None
            };
            button::Style {
                background: background.map(Background::Color),
                text_color: palette.foreground,
                border: Border {
                    color: iced::Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                shadow: iced::Shadow::default(),
                ..button::Style::default()
            }
        })
        ._boxed()
}

/// Returns a full-width choice row whose selected state wears the primary
/// token: a primary-tinted surface (card blended toward primary) inside a
/// 1px primary border. [`selectable_row`] is for quiet navigation lists;
/// this is for exactly-one-answer choices (the language picker) where the
/// current answer must be unmissable at a glance in either theme. Hover
/// stays the half-step tray blend, so hover never reads as selected.
pub fn primary_choice_row<'a>(
    theme: &Theme,
    selected: bool,
    content: Ui<'a>,
    on_press: crate::Message,
) -> Ui<'a> {
    let palette = tokens(theme).palette;
    let hover = blend(palette.muted, palette.card, 0.5);
    let selected_surface = blend(palette.card, palette.primary, 0.28);
    button(content)
        .width(Length::Fill)
        .padding(
            iced::Padding::new(tokens::GAP_SM)
                .left(tokens::GAP_LG)
                .right(tokens::GAP_LG),
        )
        .on_press(on_press)
        .style(move |_theme, status| {
            let (background, border_color, border_width) = if selected {
                (Some(selected_surface), palette.primary, 1.0)
            } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                (Some(hover), iced::Color::TRANSPARENT, 1.0)
            } else {
                (None, iced::Color::TRANSPARENT, 1.0)
            };
            button::Style {
                background: background.map(Background::Color),
                text_color: palette.foreground,
                border: Border {
                    color: border_color,
                    width: border_width,
                    radius: 8.0.into(),
                },
                shadow: iced::Shadow::default(),
                ..button::Style::default()
            }
        })
        ._boxed()
}

/// Step progress bar for the setup flow.
pub fn steps<'a>(current: usize, total: usize) -> Ui<'a> {
    progress(ratio(current as u64, total as u64))
}

#[cfg(test)]
mod tests {
    use crate::ui::theme::Notice;
    use crate::ui::theme::Tone;
    use crate::ui::theme::luminance;
    use crate::ui::theme::ratio;
    use crate::ui::theme::recessed;
    use crate::ui::theme::shortened;
    use crate::ui::theme::tone_for;
    use reims_platform::Level;

    #[test]
    fn preflight_levels_map_to_tones() {
        assert_eq!(tone_for(Level::Ok), Tone::Success);
        assert_eq!(tone_for(Level::Warning), Tone::Warning);
        assert_eq!(tone_for(Level::Blocker), Tone::Error);
    }

    #[test]
    fn every_tone_has_a_matching_notice_constructor() {
        for tone in [Tone::Info, Tone::Success, Tone::Warning, Tone::Error] {
            let notice = Notice::with_tone(tone, "text");
            assert_eq!(notice.tone, tone);
            assert_eq!(notice.text, "text");
        }
        assert_eq!(Notice::with_tone(Tone::Info, "a"), Notice::info("a"));
        assert_eq!(Notice::with_tone(Tone::Success, "a"), Notice::success("a"));
        assert_eq!(Notice::with_tone(Tone::Warning, "a"), Notice::warning("a"));
        assert_eq!(Notice::with_tone(Tone::Error, "a"), Notice::error("a"));
    }

    #[test]
    fn shortened_ellipsis() {
        assert_eq!(shortened("", 10), "");
        assert_eq!(shortened("short", 5), "short");
        assert_eq!(shortened("longer", 5), "long…");
        assert_eq!(shortened("ab", 1), "…");
        assert_eq!(shortened("a", 1), "a");
        assert_eq!(shortened("anything", 0), "…");
        // The limit counts characters, not bytes.
        assert_eq!(shortened("ВМ-1", 3), "ВМ…");
        let full = shortened(&"x".repeat(72), 72);
        assert_eq!(full.chars().count(), 72);
        assert!(!full.ends_with('…'));
        assert_eq!(shortened(&"x".repeat(73), 72).chars().count(), 72);
    }

    /// The recessed surface sits below the card it is cut into, in the
    /// default (dark) theme: the groove a panel or list reads against.
    #[test]
    fn recessed_sits_below_the_card() {
        let theme = crate::ui::theme_for(&crate::ui::UiPrefs::default());
        let card = shadcn_iced::tokens(&theme).palette.card;
        assert!(luminance(recessed(&theme)) < luminance(card));
    }

    #[test]
    fn progress_fractions_are_clamped_and_guard_a_zero_total() {
        assert_eq!(ratio(0, 0), 0.0);
        assert_eq!(ratio(5, 0), 0.0);
        assert_eq!(ratio(0, 4), 0.0);
        assert_eq!(ratio(4, 4), 1.0);
        assert!((ratio(1, 3) - 1.0 / 3.0).abs() < f32::EPSILON);
        // `progress` clamps the bar itself; the fraction can overshoot.
        assert!((ratio(5, 4) - 1.25).abs() < f32::EPSILON);
    }
}
