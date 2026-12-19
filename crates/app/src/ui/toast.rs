//! Locally owned copy of shadcn-iced's `toast` component (Base UI toast).
//!
//! The stock `sonner` variant fades its content while a toast moves to the
//! front. With tiny-skia's damage tracking that leaves the text dim forever.
//! This variant uses the Base UI motion (`fade: false`) and takes its colors
//! from the app theme, so the toast text stays readable while it animates.

use crate::Message;
use crate::i18n::Translator;
use crate::state::ActionResult;
use crate::ui::notice::NoticeText;
use crate::ui::tokens;
use iced::advanced::layout::Layout;
use iced::advanced::widget::{Tree, Widget, tree};
use iced::advanced::{Shell, layout, renderer};
use iced::alignment::{Horizontal, Vertical};
use iced::time::Duration;
use iced::widget::canvas::{self, Canvas, Frame};
use iced::widget::{Column, Row, Stack, container, text};
use iced::{
    Alignment, Background, Color, Event, Length, Point, Rectangle, Size, Theme, mouse, window,
};
use shadcn_iced::animation;
use shadcn_iced::icon::{Icon, lucide};
use shadcn_iced::primitive::Side;
use shadcn_iced::primitive::layer::{self, Layer};
use shadcn_iced::primitive::toaster::{self as stack, Action, Direction, Hotkey, Motion, Origin};
use shadcn_iced::tooltip::tooltip;
use shadcn_iced::{Element, button, font, spinner, style, tokens};

/// Swallows the canvas spinner's own `RedrawRequested` messages. Those force
/// tiny-skia to repaint only the spinner's bounds, which erases the rest of
/// the toast; the app's message-driven redraws repaint the whole window.
struct Ticked<'a>(Element<'a, Action<Message>>);

impl<'a> iced::advanced::widget::Meta for Ticked<'a> {}

impl<'a> Widget<Action<Message>, Theme, iced::Renderer> for Ticked<'a> {
    fn tag(&self) -> tree::Tag {
        self.0.tag()
    }

    fn state(&self) -> tree::State {
        self.0.state()
    }

    fn diff(&mut self, tree: &mut Tree) {
        self.0.diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.0.size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &iced::Renderer, limits: &layout::Limits) {
        self.0.layout(tree, renderer, limits);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.0
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        shell: &mut Shell<'_, Action<Message>>,
        viewport: &Rectangle,
    ) {
        if matches!(event, Event::Window(window::Event::RedrawRequested(_))) {
            return;
        }
        self.0
            .update(tree, event, layout, cursor, renderer, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.0
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        self.0.operate(tree, layout, viewport, renderer, operation);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: iced::Vector,
        window: Size,
    ) -> Vec<iced::advanced::overlay::Element<'b, Action<Message>, Theme, iced::Renderer>> {
        self.0
            .overlay(tree, layout, renderer, viewport, translation, window)
    }
}

/// The type of a toast, which decides its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Kind {
    /// No icon; used for plain information.
    #[default]
    Default,
    /// A check mark for a finished action.
    Success,
    /// An octagon for a failed action.
    Error,
    /// A triangle alert for a warning the user should act on (the work
    /// itself succeeded or is still fine). Mirrors the stock shadcn
    /// `Warning` toast kind.
    Warning,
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
            Kind::Warning => Some(lucide::TRIANGLE_ALERT),
            Kind::Loading => Some(lucide::LOADER_CIRCLE),
        }
    }
}

/// A toast shown in the top-right corner.
#[derive(Debug, Clone)]
pub struct Toast {
    /// Stable id used to dismiss or retitle this toast.
    pub id: u64,
    /// Short headline: a live key or finished legacy text, resolved by the
    /// toaster at frame time.
    pub title: NoticeText,
    /// Optional second line with details or live progress.
    pub description: Option<NoticeText>,
    /// Icon and expiry policy.
    pub kind: Kind,
    /// Optional action button: a label and the message its press
    /// publishes (mirrors the stock shadcn toast's `action`). The label is
    /// stored typed and resolved at frame time, like the title. The press
    /// publishes through the toaster's `Action::Publish`; the toast
    /// itself then expires on its own timer like any other.
    /// `pub(crate)`: `Message` itself is crate-private.
    pub(crate) action: Option<(NoticeText, Message)>,
    /// Optional label of the action whose result `title` reports
    /// (`{ $label } done`): resolved together with the title so the whole
    /// sentence follows a language switch.
    pub(crate) result_label: Option<NoticeText>,
}

impl Toast {
    /// Creates a plain toast with the given id and title.
    pub fn new(id: u64, title: impl Into<NoticeText>) -> Self {
        Self {
            id,
            title: title.into(),
            description: None,
            kind: Kind::Default,
            action: None,
            result_label: None,
        }
    }

    /// Sets the optional description line.
    pub fn description(mut self, description: impl Into<NoticeText>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Sets the icon and expiry policy.
    pub fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    /// The title as the toaster renders it: the sentence plus, when this
    /// toast reports a finished action, its label, both resolved in `tr`'s
    /// locale now.
    pub(crate) fn resolved_title(&self, tr: &Translator) -> String {
        match &self.result_label {
            Some(label) => {
                let label = label.resolve(tr);
                self.title.resolve_with(tr, &[("label", &label)])
            }
            None => self.title.resolve(tr),
        }
    }
}

/// Maximum live toasts kept by [`Store::push`]. Non-loading toasts expire
/// through the toaster widget's own timer, but that dismissal is a widget
/// callback: a hidden or unmounted window would let the queue grow for the
/// whole session. The cap makes the bound ours, not the widget's — the
/// oldest non-busy toast is dropped first, so the tracked spinner and the
/// newest toasts always survive.
pub(crate) const MAX_LIVE_TOASTS: usize = 8;

/// The toast queue plus the one entry that tracks a running action.
///
/// The launcher used to keep `toasts`, `toast_seq` and `busy_toast` next to
/// each other in its state, so every call site had to remember to update all
/// three. The store owns that invariant: [`Store::busy`] replaces the previous
/// spinner and [`Store::finish`] turns it into a result toast.
#[derive(Debug, Default)]
pub(crate) struct Store {
    seq: u64,
    items: Vec<Toast>,
    busy: Option<u64>,
}

impl Store {
    /// Pushes a toast and returns its id.
    ///
    /// `description` is still finished text (legacy); use
    /// [`Store::push_notice`] for a description that follows the language.
    pub(crate) fn push(
        &mut self,
        title: impl Into<NoticeText>,
        description: Option<String>,
        kind: Kind,
    ) -> u64 {
        self.push_inner(
            title.into(),
            description.map(NoticeText::legacy),
            kind,
            None,
        )
    }

    /// Pushes a toast with an action button and returns its id. The
    /// button publishes `message` when pressed (see the `action`
    /// field on [`Toast`]); `label` is stored typed and resolved at
    /// frame time.
    pub(crate) fn push_with_action(
        &mut self,
        title: impl Into<NoticeText>,
        description: Option<String>,
        kind: Kind,
        label: NoticeText,
        message: Message,
    ) -> u64 {
        self.push_inner(
            title.into(),
            description.map(NoticeText::legacy),
            kind,
            Some((label, message)),
        )
    }

    /// Pushes a toast whose title and description are both typed notice
    /// text, resolved by the toaster at frame time.
    pub(crate) fn push_notice(
        &mut self,
        title: NoticeText,
        description: Option<NoticeText>,
        kind: Kind,
    ) -> u64 {
        self.push_inner(title, description, kind, None)
    }

    fn push_inner(
        &mut self,
        title: NoticeText,
        description: Option<NoticeText>,
        kind: Kind,
        action: Option<(NoticeText, Message)>,
    ) -> u64 {
        self.seq += 1;
        let id = self.seq;
        let mut toast = Toast::new(id, title).kind(kind);
        if let Some(description) = description {
            toast = toast.description(description);
        }
        toast.action = action;
        self.items.push(toast);
        // Bound the queue (see MAX_LIVE_TOASTS): drop the oldest toast
        // that is not the tracked busy spinner until the cap holds.
        while self.items.len() > MAX_LIVE_TOASTS {
            let Some(oldest) = self
                .items
                .iter()
                .position(|toast| Some(toast.id) != self.busy)
            else {
                break;
            };
            self.items.remove(oldest);
        }
        id
    }

    /// Replaces the current busy toast with a new loading one and tracks it.
    pub(crate) fn busy(
        &mut self,
        title: impl Into<NoticeText>,
        description: Option<String>,
    ) -> u64 {
        self.clear_busy();
        let id = self.push(title, description, Kind::Loading);
        self.busy = Some(id);
        id
    }

    /// Retitles a live toast; returns false when it is already gone.
    pub(crate) fn retitle(
        &mut self,
        id: u64,
        title: impl Into<NoticeText>,
        description: Option<String>,
    ) -> bool {
        match self.items.iter_mut().find(|toast| toast.id == id) {
            Some(toast) => {
                toast.title = title.into();
                toast.description = description.map(NoticeText::legacy);
                true
            }
            None => false,
        }
    }

    /// Replaces the description of a live toast, keeping its timer running.
    pub(crate) fn describe(&mut self, id: u64, description: impl Into<String>) -> bool {
        match self.items.iter_mut().find(|toast| toast.id == id) {
            Some(toast) => {
                toast.description = Some(NoticeText::legacy(description));
                true
            }
            None => false,
        }
    }

    /// Removes one toast; dismissing an unknown or repeated id is harmless.
    pub(crate) fn dismiss(&mut self, id: u64) {
        self.items.retain(|toast| toast.id != id);
        if self.busy == Some(id) {
            self.busy = None;
        }
    }

    /// Drops the tracked busy toast without producing a result toast.
    pub(crate) fn clear_busy(&mut self) {
        if let Some(id) = self.busy.take() {
            self.items.retain(|toast| toast.id != id);
        }
    }

    /// Replaces the busy toast with a result toast for `result`.
    ///
    /// `label` is the typed label of the finished action: it is stored next
    /// to the title, and both are resolved at frame time, so the whole
    /// sentence follows a language switch while the toast is on screen.
    pub(crate) fn finish(
        &mut self,
        result: ActionResult,
        detail: NoticeText,
        label: NoticeText,
    ) -> u64 {
        self.clear_busy();
        let (key, kind) = match result {
            ActionResult::Succeeded => ("toast-done", Kind::Success),
            ActionResult::Failed => ("toast-failed", Kind::Error),
        };
        let id = self.push_notice(NoticeText::key(key), Some(detail), kind);
        if let Some(toast) = self.items.iter_mut().find(|toast| toast.id == id) {
            toast.result_label = Some(label);
        }
        id
    }

    /// The id of the tracked busy toast, if one is showing.
    pub(crate) fn busy_id(&self) -> Option<u64> {
        self.busy
    }

    /// All live toasts, oldest first.
    pub(crate) fn items(&self) -> &[Toast] {
        &self.items
    }

    /// Whether any toast is showing.
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Whether a spinner is on screen and therefore wants animation frames.
    pub(crate) fn needs_animation(&self) -> bool {
        self.items.iter().any(|toast| toast.kind == Kind::Loading)
    }
}

fn foreground(color: iced::Color) -> impl Fn(&Theme) -> text::Style {
    move |_theme| text::Style {
        color: Some(color),
        selection: None,
    }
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
        // The phase is one of a thousand values, so the narrowing is exact.
        let phase = u16::try_from(phase).unwrap_or(0);
        frame.fill_rectangle(
            Point::ORIGIN,
            bounds.size(),
            Color {
                r: f32::from(phase) / 1000.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            },
        );
        vec![frame.into_geometry()]
    }
}

fn view<'a>(
    toast: &Toast,
    title_color: iced::Color,
    muted_color: iced::Color,
    rtl: bool,
    dismiss_label: &str,
    tr: &Translator,
) -> Element<'a, Action<Message>> {
    let kind = toast.kind;
    let icon: Element<'a, Action<Message>> = if kind == Kind::Loading {
        Ticked(spinner::spinner().size(16.0).color(title_color).into())._boxed()
    } else {
        kind.icon()
            .map(|icon| icon.sized(16).style(foreground(title_color))._boxed())
            .unwrap_or_else(|| iced::widget::Space::new()._boxed())
    };

    let start = if rtl {
        Horizontal::Right
    } else {
        Horizontal::Left
    };
    let mut body_children: Vec<Element<'_, Action<Message>>> = Vec::new();
    let title = toast.resolved_title(tr);
    if !title.is_empty() {
        body_children.push(
            text(title)
                .size(style::text::SM)
                .line_height(style::text::leading(style::text::SM))
                .font(font::medium())
                .align_x(start)
                .style(foreground(title_color))
                ._boxed(),
        );
    }
    if let Some(description) = &toast.description {
        body_children.push(
            text(description.resolve(tr))
                .size(style::text::SM)
                .line_height(style::text::leading(style::text::SM))
                .align_x(start)
                .style(move |_theme| text::Style {
                    color: Some(muted_color),
                    selection: None,
                })
                ._boxed(),
        );
    }
    let mut body = Column::with_children(body_children);
    body = body.spacing(tokens::GAP_2XS).width(Length::Fill);
    let body: Element<'_, Action<Message>> = body._boxed();

    let close = button::icon_button(lucide::X)
        .variant(button::Variant::Ghost)
        .size(button::Size::IconSm)
        .text_color(|theme: &Theme| tokens(theme).palette.muted_foreground)
        .on_press(Action::Dismiss);

    let close: Element<'_, Action<Message>> = close.into();
    let close: Element<'_, Action<Message>> = tooltip(close, dismiss_label.to_owned())
        .side(Side::Top)
        .offset(6.0)
        .into();
    // The optional action button (stock shadcn placement: between the
    // body and the close control, mirrored in RTL). Its press publishes
    // the stored app message through the stack (`Action::Publish`).
    let action: Option<Element<'_, Action<Message>>> =
        toast.action.as_ref().map(|(label, message)| {
            button::button(label.resolve(tr))
                .variant(button::Variant::Outline)
                .size(button::Size::Sm)
                .on_press(Action::Publish(message.clone()))
                .into()
        });
    let mut children: Vec<Element<'_, Action<Message>>> = Vec::new();
    if rtl {
        children.push(close);
        if let Some(action) = action {
            children.push(action);
        }
        children.push(body);
        children.push(icon);
    } else {
        children.push(icon);
        children.push(body);
        if let Some(action) = action {
            children.push(action);
        }
        children.push(close);
    }
    let row: Element<'_, Action<Message>> = Row::with_children(children)
        .spacing(tokens::GAP_LG)
        .align_y(Alignment::Center)
        ._boxed();
    let content = container(row)
        .padding(tokens::TOAST_PADDING)
        .width(Length::Fill)
        ._boxed();
    let repaint = Canvas::new(RepaintAll)
        .width(Length::Fill)
        .height(Length::Fill)
        ._boxed();
    Stack::with_children(vec![content, repaint])._boxed()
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

fn ease(t: f32) -> f32 {
    animation::cubic_bezier(0.22, 1.0, 0.36, 1.0, t)
}

/// Expiry of a toast: loading toasts live until they are replaced or
/// dismissed, every other kind expires after the toast lifetime.
fn duration(kind: Kind) -> Option<Duration> {
    (kind != Kind::Loading).then_some(crate::constants::TOAST_LIFETIME)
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

/// Renders the store's toasts over `base` in the top corner at the
/// reading-start side (top-right in LTR, top-left in RTL).
pub fn toaster<'a>(
    base: impl iced::advanced::widget::Widget<Message, Theme, iced::Renderer> + 'a,
    store: &Store,
    on_close: impl Fn(u64) -> Message + 'a,
    theme: &Theme,
    rtl: bool,
    dismiss_label: &str,
    tr: &Translator,
) -> Element<'a, Message> {
    let t = tokens(theme);
    let title_color = t.palette.popover_foreground;
    let muted_color = t.palette.muted_foreground;
    let open = !store.is_empty();
    let stack_toasts = store
        .items()
        .iter()
        .map(|toast| {
            stack::Toast::new(
                toast.id,
                view(toast, title_color, muted_color, rtl, dismiss_label, tr),
            )
            .duration(duration(toast.kind))
        })
        .collect();
    let swipe = if rtl {
        Direction::Left
    } else {
        Direction::Right
    };
    let stack = stack::Toaster::new(stack_toasts, on_close)
        .gap(tokens::TOAST_GAP)
        .visible(tokens::TOAST_VISIBLE)
        .expand(true)
        .swipe_directions([Direction::Up, swipe])
        .motion(motion())
        .hotkey(None::<Hotkey>)
        .surface(surface);
    Layer::new(
        base,
        container(stack)
            .width(Length::Fit.max(tokens::TOAST_MAX_W))
            ._boxed(),
        open,
    )
    .backdrop(None)
    .modal(false)
    .animation(layer::Animation::None)
    .align_x(if rtl {
        Horizontal::Left
    } else {
        Horizontal::Right
    })
    .align_y(Vertical::Top)
    .padding(tokens::TOAST_EDGE_PADDING)
    ._boxed()
}

#[cfg(test)]
mod tests {
    use crate::Kind;
    use crate::i18n::{Locale, Translator};
    use crate::state::ActionResult;
    use crate::ui::notice::NoticeText;
    use crate::ui::toast::Store;
    use crate::ui::toast::duration;
    use crate::ui::toast::ease;

    #[test]
    fn duration_depends_on_kind() {
        for kind in [Kind::Default, Kind::Success, Kind::Error, Kind::Warning] {
            assert_eq!(
                duration(kind),
                Some(crate::constants::TOAST_LIFETIME),
                "{kind:?}"
            );
        }
        assert_eq!(duration(Kind::Loading), None);
    }

    #[test]
    fn ease_is_monotonic() {
        assert!(ease(0.0).abs() < f32::EPSILON);
        assert!((ease(1.0) - 1.0).abs() < 1e-5);
        let mut previous = ease(0.0);
        for step in 1_u8..=100_u8 {
            let value = ease(f32::from(step) / 100.0);
            assert!(value >= previous, "ease fell at step {step}");
            assert!((0.0..=1.0).contains(&value), "ease left 0..=1 at {step}");
            previous = value;
        }
    }

    #[test]
    fn push_caps_live_toasts_dropping_the_oldest_but_keeping_busy() {
        use crate::ui::toast::MAX_LIVE_TOASTS;
        let mut store = Store::default();
        let busy_id = store.busy("Working", None);
        let mut first_ids = Vec::new();
        for index in 0..(MAX_LIVE_TOASTS + 4) {
            first_ids.push(store.push(format!("toast-{index}"), None, Kind::Success));
        }
        assert_eq!(store.items().len(), MAX_LIVE_TOASTS);
        assert_eq!(
            store.busy_id(),
            Some(busy_id),
            "the tracked spinner is never evicted"
        );
        assert!(
            store.items().iter().any(|toast| toast.id == busy_id),
            "the busy toast stays live under the cap"
        );
        // The oldest non-busy toasts went first; the newest ones survive.
        assert!(
            !store.items().iter().any(|toast| toast.id == first_ids[0]),
            "the oldest success toast is dropped"
        );
        assert_eq!(
            store.items().last().expect("newest toast").id,
            *first_ids.last().expect("last push")
        );
        // Without a busy toast the cap is a plain last-N window: pushing
        // three more drops the two oldest survivors (s5, s6 above).
        store.clear_busy();
        let mut last_extra = 0;
        for index in 0..3 {
            last_extra = store.push(format!("extra-{index}"), None, Kind::Success);
        }
        assert_eq!(store.items().len(), MAX_LIVE_TOASTS);
        assert!(
            !store.items().iter().any(|toast| toast.id == first_ids[5]),
            "the oldest surviving success toast is dropped next"
        );
        assert_eq!(store.items().last().expect("newest toast").id, last_extra);
    }

    #[test]
    fn push_with_action_carries_the_label_and_message() {
        let mut store = Store::default();
        let plain = store.push("Saved", None, Kind::Success);
        assert!(store.items()[0].action.is_none());
        let id = store.push_with_action(
            "Guest agent still uses port 8080",
            None,
            Kind::Warning,
            NoticeText::key("toast-action-reinstall"),
            crate::Message::ReinstallGuestAgent,
        );
        let toast = store
            .items()
            .iter()
            .find(|toast| toast.id == id)
            .expect("action toast");
        assert_eq!(toast.kind, Kind::Warning);
        let (label, message) = toast.action.as_ref().expect("action");
        assert_eq!(
            label.resolve(&Translator::new(Locale::ENGLISH)),
            "Reinstall"
        );
        // The label is live: a switch relabels the button too.
        assert_eq!(
            label.resolve(&Translator::new(Locale::RUSSIAN)),
            "Переустановить"
        );
        assert!(matches!(message, crate::Message::ReinstallGuestAgent));
        // The plain push before it is untouched.
        assert_eq!(store.items()[0].id, plain);
    }

    #[test]
    fn loading_toasts_never_expire_in_the_model() {
        let mut store = Store::default();
        let id = store.push("Working", None, Kind::Loading);
        // There is no expiry: only an explicit dismiss removes a loading toast.
        for _ in 0..10 {
            let _ = store.describe(id, "still working");
        }
        assert_eq!(store.items().len(), 1);
        assert_eq!(store.items()[0].id, id);
    }

    #[test]
    fn busy_replaces_only_the_previous_spinner() {
        let mut store = Store::default();
        let first = store.busy("Doctor", None);
        let done = store.push("Saved", None, Kind::Success);
        let second = store.busy("Install", None);
        assert_ne!(first, second);
        assert!(second > done);
        assert_eq!(store.busy_id(), Some(second));
        let ids: Vec<u64> = store.items().iter().map(|toast| toast.id).collect();
        assert_eq!(ids, vec![done, second]);
    }

    #[test]
    fn retitle_after_dismiss_is_reported() {
        let mut store = Store::default();
        let id = store.push("Saved", None, Kind::Success);
        assert!(store.retitle(id, "Synced", None));
        store.dismiss(id);
        assert!(!store.retitle(id, "Synced", None));
        assert!(!store.describe(id, "text"));
    }

    #[test]
    fn dismiss_is_idempotent_and_clears_the_busy_marker() {
        let mut store = Store::default();
        let id = store.busy("Doctor", None);
        store.dismiss(id);
        store.dismiss(id);
        assert!(store.is_empty());
        assert_eq!(store.busy_id(), None);
    }

    #[test]
    fn needs_animation_only_with_a_loading_toast() {
        let mut store = Store::default();
        assert!(!store.needs_animation());
        let id = store.push("Saved", None, Kind::Success);
        assert!(!store.needs_animation());
        store.push("Working", None, Kind::Loading);
        assert!(store.needs_animation());
        store.dismiss(id);
        assert!(store.needs_animation());
    }

    #[test]
    fn finish_turns_the_busy_toast_into_a_result() {
        let tr = Translator::new(Locale::ENGLISH);
        let mut store = Store::default();
        store.busy("Installing engine", Some(String::from("Downloading")));
        let id = store.finish(
            ActionResult::Succeeded,
            NoticeText::legacy("Completed in 5 ms"),
            NoticeText::key("action-kind-install"),
        );
        let toast = store
            .items()
            .iter()
            .find(|toast| toast.id == id)
            .expect("result toast");
        assert_eq!(toast.resolved_title(&tr), "Engine install done");
        assert_eq!(toast.kind, Kind::Success);
        assert_eq!(
            toast.description.as_ref().map(|text| text.resolve(&tr)),
            Some(String::from("Completed in 5 ms"))
        );
        assert_eq!(store.busy_id(), None);

        store.busy("Installing engine", None);
        let id = store.finish(
            ActionResult::Failed,
            NoticeText::legacy("no network"),
            NoticeText::key("action-kind-install"),
        );
        let toast = store
            .items()
            .iter()
            .find(|toast| toast.id == id)
            .expect("result toast");
        assert_eq!(toast.resolved_title(&tr), "Engine install failed");
        assert_eq!(toast.kind, Kind::Error);
        assert_eq!(
            toast.description.as_ref().map(|text| text.resolve(&tr)),
            Some(String::from("no network"))
        );
    }

    #[test]
    fn a_finished_toast_follows_a_language_switch() {
        let mut store = Store::default();
        store.busy("Installing engine", None);
        let id = store.finish(
            ActionResult::Succeeded,
            NoticeText::key_args(
                "act-completed-in",
                [("ms", crate::ui::notice::NoticeArg::number(5))],
            ),
            NoticeText::key("action-kind-install"),
        );
        let toast = store
            .items()
            .iter()
            .find(|toast| toast.id == id)
            .expect("result toast");
        // The view resolves the toast through `resolved_title`, so both the
        // sentence and its label switch language together.
        let english = toast.resolved_title(&Translator::new(Locale::ENGLISH));
        let russian = toast.resolved_title(&Translator::new(Locale::RUSSIAN));
        assert_eq!(english, "Engine install done");
        assert_eq!(russian, "Установка движка — готово");
        assert_eq!(
            toast
                .description
                .as_ref()
                .map(|text| text.resolve(&Translator::new(Locale::RUSSIAN))),
            Some(String::from("Выполнено за 5 мс"))
        );
    }

    #[test]
    fn the_toaster_view_builds_after_a_language_switch() {
        let mut store = Store::default();
        store.busy("Installing engine", None);
        let _ = store.finish(
            ActionResult::Succeeded,
            NoticeText::key_args(
                "act-completed-in",
                [("ms", crate::ui::notice::NoticeArg::number(5))],
            ),
            NoticeText::key("action-kind-install"),
        );
        let theme = crate::ui::theme_for(&crate::ui::UiPrefs::default());
        let tr = Translator::new(Locale::RUSSIAN);
        // The real toaster layer: title, description and action label all
        // resolve through the post-switch translator while building.
        let _ = super::toaster(
            iced::widget::Space::new(),
            &store,
            |_| crate::Message::Tick,
            &theme,
            false,
            "dismiss",
            &tr,
        );
    }
}
