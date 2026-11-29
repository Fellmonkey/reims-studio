//! Locally owned copy of shadcn-iced's `toast` component (Base UI toast).
//!
//! The stock `sonner` variant fades its content while a toast moves to the
//! front. With tiny-skia's damage tracking that leaves the text dim forever.
//! This variant uses the Base UI motion (`fade: false`) and takes its colors
//! from the app theme, so the toast text stays readable while it animates.

use crate::Message;
use iced::advanced::layout::Layout;
use iced::advanced::widget::{Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, layout, renderer};
use iced::alignment::{Horizontal, Vertical};
use iced::time::Duration;
use iced::widget::canvas::{self, Canvas, Frame};
use iced::widget::{Column, Row, Stack, container, text};
use iced::{
    Alignment, Background, Color, Event, Length, Point, Rectangle, Size, Theme, mouse, window,
};
use shadcn_iced::animation;
use shadcn_iced::icon::{Icon, lucide};
use shadcn_iced::primitive::layer::{self, Layer};
use shadcn_iced::primitive::toaster::{self as stack, Action, Direction, Hotkey, Motion, Origin};
use shadcn_iced::{Element, button, font, spinner, style, tokens};

/// Swallows the canvas spinner's own `RedrawRequested` messages. Those force
/// tiny-skia to repaint only the spinner's bounds, which erases the rest of
/// the toast; the app's message-driven redraws repaint the whole window.
struct Ticked<'a, M>(Element<'a, Action<M>>);

impl<'a, M: 'a> Widget<Action<M>, Theme, iced::Renderer> for Ticked<'a, M> {
    fn tag(&self) -> tree::Tag {
        self.0.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.0.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.0.as_widget().children()
    }

    fn diff(&self, tree: &mut Tree) {
        self.0.as_widget().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.0.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.0.as_widget_mut().layout(tree, renderer, limits)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.0
            .as_widget()
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Action<M>>,
        viewport: &Rectangle,
    ) {
        if matches!(event, Event::Window(window::Event::RedrawRequested(_))) {
            return;
        }
        self.0.as_widget_mut().update(
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.0
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        self.0
            .as_widget_mut()
            .operate(tree, layout, renderer, operation);
    }
}

/// The type of a toast, which decides its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Kind {
    #[default]
    Default,
    Success,
    Error,
    /// Loading toasts never expire. The rotating glyph is part of the title
    /// and description, advanced by `Message::AnimationTick` in `main.rs`.
    Loading,
}

impl Kind {
    fn icon(self) -> Option<Icon> {
        match self {
            Kind::Default => None,
            Kind::Success => Some(lucide::CIRCLE_CHECK),
            Kind::Error => Some(lucide::OCTAGON_X),
            Kind::Loading => Some(lucide::LOADER_CIRCLE),
        }
    }
}

/// A toast shown in the top-right corner.
#[derive(Debug, Clone)]
pub struct Toast<Message> {
    pub id: u64,
    pub title: String,
    pub description: Option<String>,
    pub kind: Kind,
    pub action: Option<(String, Message)>,
}

impl<Message> Toast<Message> {
    pub fn new(id: u64, title: impl Into<String>) -> Self {
        Self {
            id,
            title: title.into(),
            description: None,
            kind: Kind::Default,
            action: None,
        }
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    #[allow(dead_code)]
    pub fn action(mut self, label: impl Into<String>, message: Message) -> Self {
        self.action = Some((label.into(), message));
        self
    }
}

fn foreground(color: iced::Color) -> impl Fn(&Theme) -> text::Style {
    move |_theme| text::Style { color: Some(color) }
}

/// Fills the whole toast with a fully transparent quad whose RGB changes on
/// every frame. tiny-skia compares quad colors to compute its damage regions,
/// so this keeps the entire toast repainted while the spinner animates.
struct RepaintAll;

impl<M> canvas::Program<M> for RepaintAll {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let phase = iced::time::Instant::now().elapsed().subsec_nanos() % 1000;
        frame.fill_rectangle(
            Point::ORIGIN,
            bounds.size(),
            Color {
                r: phase as f32 / 1000.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            },
        );
        vec![frame.into_geometry()]
    }
}

fn view<'a, M: Clone + 'a>(
    toast: &Toast<M>,
    title_color: iced::Color,
    muted_color: iced::Color,
) -> Element<'a, Action<M>> {
    let kind = toast.kind;
    let icon: Element<'a, Action<M>> = if kind == Kind::Loading {
        Element::new(Ticked(
            spinner::spinner().size(16.0).color(title_color).into(),
        ))
    } else {
        kind.icon()
            .map(|icon| icon.sized(16).style(foreground(title_color)).into())
            .unwrap_or_else(|| iced::widget::Space::new().into())
    };

    let mut body = Column::new();
    if !toast.title.is_empty() {
        body = body.push(
            text(toast.title.clone())
                .size(style::text::SM)
                .line_height(style::text::leading(style::text::SM))
                .font(font::medium())
                .style(foreground(title_color)),
        );
    }
    if let Some(description) = &toast.description {
        body = body.push(
            text(description.clone())
                .size(style::text::SM)
                .line_height(style::text::leading(style::text::SM))
                .style(move |_theme| text::Style {
                    color: Some(muted_color),
                }),
        );
    }
    let body = body.spacing(4).width(Length::Fill);

    let action = toast.action.clone().map(|(label, message)| {
        button::button(label)
            .variant(button::Variant::Outline)
            .size(button::Size::Sm)
            .on_press(Action::Publish(message))
    });

    let close = button::icon_button(lucide::X)
        .variant(button::Variant::Ghost)
        .size(button::Size::IconSm)
        .text_color(|theme: &Theme| tokens(theme).palette.muted_foreground)
        .on_press(Action::Dismiss);

    let content = container(
        Row::new()
            .push(icon)
            .push(body)
            .push(action)
            .push(close)
            .spacing(12)
            .align_y(Alignment::Center),
    )
    .padding(17)
    .width(Length::Fill);
    let repaint = Canvas::new(RepaintAll)
        .width(Length::Fill)
        .height(Length::Fill);
    Stack::new().push(content).push_under(repaint).into()
}

/// The style of a toast (`rounded-2xl border bg-popover text-popover-foreground`).
pub fn surface(theme: &Theme) -> container::Style {
    let t = tokens(theme);
    container::Style {
        background: Some(Background::Color(t.palette.popover)),
        text_color: Some(t.palette.popover_foreground),
        border: style::border(t.palette.border, t.radius_2xl()),
        // No shadow: tiny-skia's damage tracking never repaints pixels
        // outside a quad, so a shadow leaves a dark artifact behind the toast.
        ..container::Style::default()
    }
}

/// `[--gap:0.75rem]`, between expanded toasts.
const GAP: f32 = 12.0;

fn ease(t: f32) -> f32 {
    animation::cubic_bezier(0.22, 1.0, 0.36, 1.0, t)
}

/// No transitions at all. The toaster draws an invisible quad with a changing
/// RGB whenever a transition is in progress; under tiny-skia's damage tracking
/// that slowly paints over the toast text. Zero durations keep it from ever
/// happening, at the cost of toasts appearing instantly.
fn motion() -> Motion {
    Motion {
        travel: 0.0,
        fade: false,
        presence: Duration::ZERO,
        duration: Duration::ZERO,
        easing: ease,
        peek: None,
        shrink: 0.0,
        origin: Origin::Top,
        unmount: Duration::ZERO,
    }
}

/// Renders `toasts` over `base` in the top-right corner.
pub fn toaster<'a>(
    base: impl Into<Element<'a, Message>>,
    toasts: &[Toast<Message>],
    on_close: impl Fn(u64) -> Message + 'a,
    theme: &Theme,
) -> Element<'a, Message> {
    let t = tokens(theme);
    let title_color = t.palette.popover_foreground;
    let muted_color = t.palette.muted_foreground;
    let open = !toasts.is_empty();
    let stack_toasts = toasts
        .iter()
        .map(|toast| {
            stack::Toast::new(toast.id, view(toast, title_color, muted_color))
                .duration((toast.kind != Kind::Loading).then_some(Duration::from_secs(5)))
        })
        .collect();
    let stack = stack::Toaster::new(stack_toasts, on_close)
        .gap(GAP)
        .visible(3)
        .expand(true)
        .swipe_directions([Direction::Up, Direction::Right])
        .motion(motion())
        .hotkey(None::<Hotkey>)
        .surface(surface);
    Layer::new(base, container(stack).max_width(384), open)
        .backdrop(None)
        .modal(false)
        .animation(layer::Animation::None)
        .align_x(Horizontal::Right)
        .align_y(Vertical::Top)
        .padding(24)
        .into()
}
