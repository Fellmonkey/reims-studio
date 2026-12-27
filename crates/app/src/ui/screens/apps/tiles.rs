//! App library body: search, skeleton/empty/error states, adaptive grid and
//! app tile cards.

use iced::advanced::Widget as _;
use iced::widget::{Image, Space, column, container, row, text};
use iced::{Length, Theme};
use shadcn_iced::prelude::Icon;
use shadcn_iced::skeleton::skeleton;

use super::{card_surface, icon_tile};
use crate::i18n::{make_args, str_arg};
use crate::state::{AppTile, AppTileState, Load, filtered_tiles, tile_state};
use crate::stream_session::StreamStatus;
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::tokens;
use crate::{Message, Studio};

/// Number of skeleton cards shown while the library loads.
pub(crate) const SKELETON_TILES: usize = 6;
/// Narrow-window threshold below which the grid uses one column.
const NARROW_VIEWPORT_W: f32 = 640.0;
/// Breakpoints for the adaptive grid: `(minimum window width, columns)`.
/// Derived from the layout chrome and a minimum 180 px card with 12 px
/// gaps: window = 192 * columns + 226.
const GRID_BREAKPOINTS: [(f32, usize); 4] =
    [(994.0, 4), (802.0, 3), (NARROW_VIEWPORT_W, 2), (0.0, 1)];

/// Column count for the app grid at `viewport_w` window width.
pub(crate) fn grid_columns(viewport_w: f32) -> usize {
    GRID_BREAKPOINTS
        .iter()
        .find(|(min_width, _)| viewport_w >= *min_width)
        .map_or(1, |(_, columns)| *columns)
}

/// The library body shown below the header when no gate card replaces it.
pub(super) fn library<'a>(studio: &'a Studio, theme: &'a Theme, status: &StreamStatus) -> Ui<'a> {
    let tr = &studio.locale;
    let mut items: Vec<Ui<'a>> = Vec::new();
    if let Some(key) = studio.apps.last_error_key {
        items.push(t::muted(theme, tr.tr(key)));
    }
    let live = super::live_for_jobs(status, studio.stream.is_active_for(&studio.vm.name));
    if let Load::Ready(list) = &studio.apps.list {
        let shown = filtered_tiles(list, &studio.apps.query).len();
        items.push(search_row(studio, shown));
    }
    let body = match &studio.apps.list {
        Load::Idle | Load::Loading { .. } => loading_grid(studio, theme),
        Load::Failed(error) => load_failed(studio, theme, error, live),
        Load::Ready(list) => {
            let filtered = filtered_tiles(list, &studio.apps.query);
            if list.is_empty() && studio.apps.query.trim().is_empty() {
                empty_library(studio, live)
            } else if filtered.is_empty() {
                search_empty(studio)
            } else {
                grid(studio, theme, &filtered)
            }
        }
    };
    items.push(body);
    column(items)
        .spacing(tokens::GAP_MD)
        .width(Length::Fill)
        ._boxed()
}

/// Search input, visible count and the note that app actions are not
/// connected yet.
fn search_row<'a>(studio: &'a Studio, shown: usize) -> Ui<'a> {
    let tr = &studio.locale;
    let input: Ui<'a> =
        shadcn_iced::prelude::input(tr.tr("apps-search-placeholder"), &studio.apps.query)
            .on_input(Message::AppsQueryChanged)
            .width(Length::Fill)
            .into();
    let count = t::muted_inline(
        &studio.theme.theme,
        tr.tr_count("apps-count", u64::try_from(shown).unwrap_or(u64::MAX)),
    );
    let mut head = vec![input, count];
    if tr.rtl() {
        head.reverse();
    }
    column![
        row(head)
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            ._boxed(),
        t::muted(&studio.theme.theme, tr.tr("apps-actions-not-connected")),
    ]
    .spacing(tokens::GAP_XS)
    .width(Length::Fill)
    ._boxed()
}

/// Six skeleton cards shown while the library loads.
fn loading_grid<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let columns = grid_columns(studio.theme.viewport_w);
    let skeletons = (0..SKELETON_TILES).map(|_| skeleton_tile()).collect();
    column![
        t::muted(theme, tr.tr("apps-loading")),
        rows(columns, skeletons),
    ]
    .spacing(tokens::GAP_MD)
    .width(Length::Fill)
    ._boxed()
}

/// One loading placeholder card: icon square plus two text lines and an
/// action placeholder.
fn skeleton_tile<'a>() -> Ui<'a> {
    let square: Ui<'a> = skeleton(Length::Fixed(56.0), Length::Fixed(56.0)).into();
    let line_one: Ui<'a> = skeleton(Length::Fill, Length::Fixed(14.0)).into();
    let line_two: Ui<'a> = skeleton(Length::Fixed(120.0), Length::Fixed(12.0)).into();
    let text_col: Ui<'a> = column![line_one, line_two]
        .spacing(tokens::GAP_XS)
        .width(Length::Fill)
        ._boxed();
    let action_line: Ui<'a> = skeleton(Length::Fill, Length::Fixed(12.0)).into();
    let button: Ui<'a> = skeleton(Length::Fixed(140.0), Length::Fixed(28.0)).into();
    let body = column![
        row![square, text_col]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Start),
        action_line,
        button,
    ]
    .spacing(tokens::GAP_SM)
    .width(Length::Fill)
    ._boxed();
    card_surface(body)
}

/// Failure state for the whole list (the gate card covers the normal case
/// where the guest app service is unreachable).
fn load_failed<'a>(studio: &'a Studio, theme: &'a Theme, error: &str, live: bool) -> Ui<'a> {
    let tr = &studio.locale;
    let retry = t::secondary_icon(
        tr.tr("apps-refresh"),
        "refresh-cw",
        live.then_some(Message::AppsRefresh),
    );
    column![
        t::muted(theme, tr.tr_error("apps-refresh-failed", error)),
        retry,
    ]
    .spacing(tokens::GAP_SM)
    ._boxed()
}

/// Empty library call to action.
fn empty_library<'a>(studio: &'a Studio, live: bool) -> Ui<'a> {
    let tr = &studio.locale;
    let action = t::primary_enabled(
        tr.tr("apps-install"),
        (live && studio.apps.active_job.is_none()).then_some(Message::AppsPickInstaller),
    );
    let mut empty: shadcn_iced::empty::Empty<'a, Message> =
        shadcn_iced::empty::empty(tr.tr("apps-empty-title"))
            .description(tr.tr("apps-empty-body"))
            .extra(action)
            .bordered(true);
    if let Some(icon) = Icon::from_name("app-window") {
        empty = empty.icon(icon);
    }
    empty.into()
}

/// Empty search result with a clear action.
fn search_empty<'a>(studio: &'a Studio) -> Ui<'a> {
    let tr = &studio.locale;
    let title = tr.tr_args(
        "apps-search-empty",
        &make_args([("query", str_arg(studio.apps.query.trim()))]),
    );
    let mut empty: shadcn_iced::empty::Empty<'a, Message> = shadcn_iced::empty::empty(title)
        .extra(t::secondary(
            tr.tr("apps-search-clear"),
            Message::AppsQueryChanged(String::new()),
        ))
        .bordered(true);
    if let Some(icon) = Icon::from_name("search") {
        empty = empty.icon(icon);
    }
    empty.into()
}

/// Adaptive grid of app tiles.
fn grid<'a>(studio: &'a Studio, theme: &'a Theme, tiles: &[&'a AppTile]) -> Ui<'a> {
    let columns = grid_columns(studio.theme.viewport_w);
    let cards = tiles
        .iter()
        .map(|tile| tile_card(studio, theme, tile))
        .collect();
    rows(columns, cards)
}

/// Lays `cards` into rows of `columns` equal-width cells, padding the last
/// row with blank cells so tiles keep the same width.
fn rows<'a>(columns: usize, cards: Vec<Ui<'a>>) -> Ui<'a> {
    let columns = columns.max(1);
    let mut lines: Vec<Ui<'a>> = Vec::new();
    let mut cards = cards.into_iter();
    loop {
        let row_cards: Vec<Ui<'a>> = cards.by_ref().take(columns).collect();
        if row_cards.is_empty() {
            break;
        }
        let mut cells: Vec<Ui<'a>> = row_cards
            .into_iter()
            .map(|card| container(card).width(Length::FillPortion(1))._boxed())
            .collect();
        while cells.len() < columns {
            cells.push(
                Space::new()
                    .width(Length::FillPortion(1))
                    .height(Length::Shrink)
                    ._boxed(),
            );
        }
        lines.push(
            row(cells)
                .spacing(tokens::GAP_LG)
                .width(Length::Fill)
                ._boxed(),
        );
    }
    column(lines)
        .spacing(tokens::GAP_LG)
        .width(Length::Fill)
        ._boxed()
}

/// One app tile card with icon, name, version, state badge and actions.
fn tile_card<'a>(studio: &'a Studio, theme: &'a Theme, tile: &'a AppTile) -> Ui<'a> {
    let tr = &studio.locale;
    let state = tile_state(tile, &studio.apps);
    let icon: Ui<'a> = match tile
        .icon_key
        .as_ref()
        .and_then(|key| studio.apps.icons.get(key))
    {
        Some(handle) => Image::new(handle.clone())
            .width(Length::Fixed(56.0))
            .height(Length::Fixed(56.0))
            ._boxed(),
        None => icon_tile("app-window", 56.0),
    };
    let name = text(tile.name.clone())
        .size(14.0)
        .font(shadcn_iced::font::medium())
        .color(shadcn_iced::tokens(theme).palette.foreground)
        .width(Length::Fill)
        ._boxed();
    let mut subtitle: Vec<Ui<'a>> = Vec::new();
    if let Some(version) = &tile.version {
        subtitle.push(t::muted_inline(theme, version.clone()));
    }
    match state {
        AppTileState::Running { windows } => {
            subtitle.push(t::muted_inline(
                theme,
                if windows > 0 {
                    tr.tr_count("apps-tile-window-count", u64::from(windows))
                } else {
                    tr.tr("apps-badge-running")
                },
            ));
        }
        AppTileState::Installing { removing } => {
            let key = if removing {
                "apps-tile-removing-name"
            } else {
                "apps-tile-installing-name"
            };
            subtitle.push(t::muted_inline(
                theme,
                tr.tr_args(key, &make_args([("name", str_arg(&tile.name))])),
            ));
        }
        AppTileState::Failed => {
            if let Some(failure) = studio
                .apps
                .failed
                .as_ref()
                .filter(|failure| failure.bundle == tile.bundle)
            {
                subtitle.push(t::muted_inline(
                    theme,
                    tr.tr_args(
                        "apps-error-inline",
                        &make_args([("error", str_arg(&failure.message))]),
                    ),
                ));
            }
        }
        AppTileState::Installed => {}
    }
    let mut header_items: Vec<Ui<'a>> = vec![icon];
    let mut text_items: Vec<Ui<'a>> = vec![name];
    if let Some(badge) = state_badge(studio, state) {
        text_items.push(badge);
    }
    text_items.extend(subtitle);
    let text_col = column(text_items)
        .spacing(tokens::GAP_2XS)
        .width(Length::Fill)
        ._boxed();
    header_items.push(text_col);
    if tr.rtl() {
        header_items.reverse();
    }
    let mut actions: Vec<Ui<'a>> = Vec::new();
    let unavailable = tr.tr("apps-actions-not-connected");
    actions.push(t::hint(
        t::primary_icon(tr.tr("apps-action-open"), "play", None),
        unavailable.clone(),
    ));
    if matches!(state, AppTileState::Running { windows } if windows > 0) {
        actions.push(t::hint(
            t::secondary_icon(tr.tr("apps-action-show"), "app-window", None),
            unavailable.clone(),
        ));
    }
    if tile.managed {
        actions.push(t::hint(
            t::secondary_enabled(tr.tr("apps-action-uninstall"), None),
            unavailable.clone(),
        ));
    }
    if matches!(state, AppTileState::Failed) {
        actions.push(t::secondary(
            tr.tr("apps-dismiss-error"),
            Message::AppsDismissError(tile.bundle.clone()),
        ));
    }
    if tr.rtl() {
        actions.reverse();
    }
    let body = column![
        row(header_items)
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Start)
            ._boxed(),
        row(actions)
            .spacing(tokens::GAP_XS)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed(),
    ]
    .spacing(tokens::GAP_SM)
    .width(Length::Fill)
    ._boxed();
    card_surface(body)
}

/// State badge for a tile, with a spinner while a job runs.
fn state_badge<'a>(studio: &'a Studio, state: AppTileState) -> Option<Ui<'a>> {
    let tr = &studio.locale;
    match state {
        AppTileState::Installed => None,
        AppTileState::Running { .. } => Some(t::badge(tr.tr("apps-badge-running"), Tone::Success)),
        AppTileState::Installing { .. } => {
            let spinner: Ui<'a> = shadcn_iced::spinner::spinner().size(12.0).into();
            Some(
                row![
                    spinner,
                    t::badge(tr.tr("apps-badge-installing"), Tone::Info)
                ]
                .spacing(tokens::GAP_2XS)
                .align_y(iced::Alignment::Center)
                ._boxed(),
            )
        }
        AppTileState::Failed => Some(t::badge(tr.tr("apps-badge-failed"), Tone::Error)),
    }
}
