//! Inspector and launcher-log cards.

use iced::advanced::Widget as _;
use iced::widget::{column, container, mouse_area, row, text};
use iced::{Length, Theme};
use shadcn_iced::prelude::input;

use crate::log_view::{LogTab, visible_page_size};
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{tokens, widgets};
use crate::{Message, Studio};

/// Session details that are cheap to show and expensive to dig out by hand.
pub(super) fn inspector_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let graphics = studio.vm_config.as_ref().map_or_else(
        || tr.tr("dash-insp-no-vm-toml"),
        |config| crate::vm::graphics_name(config.graphics).to_owned(),
    );
    let disk = studio.vm_config.as_ref().map_or_else(
        || tr.tr("dash-unknown"),
        |config| crate::vm::disk_bus_name(config.disk_bus).to_owned(),
    );
    let cpu = studio.metrics.host.as_ref().map_or_else(
        || tr.tr("dash-insp-not-sampled"),
        |metrics| {
            tr.tr_args(
                "dash-insp-cpu",
                &crate::i18n::make_args([
                    (
                        "l",
                        crate::i18n::num_arg(u64::try_from(metrics.logical_cpus).unwrap_or(0)),
                    ),
                    (
                        "p",
                        crate::i18n::num_arg(
                            u64::try_from(metrics.physical_cpus.unwrap_or(0)).unwrap_or(0),
                        ),
                    ),
                ]),
            )
        },
    );
    let qmp = studio.vm.status.clone().unwrap_or_else(|| {
        if studio.vm.launched {
            tr.tr("dash-insp-qmp-no-reply")
        } else {
            tr.tr("dash-insp-qmp-not-queried")
        }
    });
    let suspended = studio.suspend.info.as_ref().map_or_else(
        || tr.tr("act-no"),
        |info| {
            format!(
                "{} · {}",
                crate::suspend::format_unix_label(info.created_at_unix),
                crate::ui::format::bytes(info.vmstate_size),
            )
        },
    );
    let specs: Ui<'a> = if widgets::wide(studio) {
        column![
            row![
                widgets::kv_cell(
                    theme,
                    studio.locale.rtl(),
                    tr.tr("dash-kv-graphics"),
                    graphics
                ),
                widgets::kv_cell(theme, studio.locale.rtl(), tr.tr("dash-kv-disk"), disk),
            ]
            .spacing(tokens::GAP_LG),
            row![
                widgets::kv_cell(theme, studio.locale.rtl(), tr.tr("dash-kv-cpu"), cpu),
                widgets::kv_cell(theme, studio.locale.rtl(), tr.tr("dash-kv-qmp"), qmp),
            ]
            .spacing(tokens::GAP_LG),
            widgets::kv(
                theme,
                studio.locale.rtl(),
                tr.tr("dash-kv-suspended"),
                suspended
            ),
        ]
        .spacing(tokens::GAP_XS)
        ._boxed()
    } else {
        column![
            widgets::kv(
                theme,
                studio.locale.rtl(),
                tr.tr("dash-kv-graphics"),
                graphics
            ),
            widgets::kv(theme, studio.locale.rtl(), tr.tr("dash-kv-disk"), disk),
            widgets::kv(theme, studio.locale.rtl(), tr.tr("dash-kv-cpu"), cpu),
            widgets::kv(theme, studio.locale.rtl(), tr.tr("dash-kv-qmp"), qmp),
            widgets::kv(
                theme,
                studio.locale.rtl(),
                tr.tr("dash-kv-suspended"),
                suspended
            ),
        ]
        .spacing(tokens::GAP_XS)
        ._boxed()
    };
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("dash-insp-eyebrow"),
        tr.tr("dash-insp-title"),
        "vm.toml",
        t::inset_panel(theme, specs),
    )
}

/// The pager's prev/next enabled states (`at_first`, `at_last`) for the raw
/// page index: `page_slice` clamps the page to the last one, so the edges are
/// judged from that same clamped value.
fn pager_edges(raw_page: usize, pages: usize) -> (bool, bool) {
    let page = raw_page.min(pages.saturating_sub(1));
    (page == 0, pages == 0 || page + 1 >= pages)
}

/// The launcher log is a troubleshooting tool, not home-screen content: it
/// stays collapsed to one line until the user asks for the full panel.
/// Expanded it offers App/QEMU/Serial tabs, search with an errors-only
/// filter and match pager, follow-the-tail scrolling, a resizable pane
/// and copy/export actions.
pub(super) fn log_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let ui = &studio.logs_ui;
    let toggle = t::icon_action(
        if studio.logs_ui.show_logs {
            "chevron-up"
        } else {
            "chevron-down"
        },
        if studio.logs_ui.show_logs {
            tr.tr("dash-log-hide")
        } else {
            tr.tr("dash-log-show")
        },
        Some(Message::ToggleLogs),
    );
    let summary = if studio.logs.is_empty() {
        tr.tr("dash-log-empty")
    } else {
        studio.logs.page(studio.logs.len() - 1, 1)
    };
    let mut header_items: Vec<Ui<'a>> = vec![
        container(t::muted(theme, summary))
            .width(Length::Fill)
            ._boxed(),
    ];
    if !studio.logs_ui.show_logs && ui.unseen_errors > 0 {
        let badge: Ui<'a> = t::hint(
            t::badge(
                studio.locale.digits(&ui.unseen_errors.to_string()),
                t::Tone::Error,
            ),
            tr.tr_count("dash-log-unseen", ui.unseen_errors as u64),
        );
        header_items.push(badge);
    }
    header_items.push(toggle);
    let header: Ui<'a> = row(header_items)
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        ._boxed();
    let mut items: Vec<Ui<'a>> = vec![header];
    if studio.logs_ui.show_logs {
        let rtl = studio.locale.rtl();
        let tabs: Ui<'a> = widgets::enum_tabs(
            vec![
                tr.tr("dash-log-tab-app"),
                tr.tr("dash-log-tab-qemu"),
                tr.tr("dash-log-tab-serial"),
            ],
            ui.tab,
            LogTab::from_index,
            Message::LogTabSelected,
        );
        let search: Ui<'a> = input(tr.tr("dash-log-search-placeholder"), &ui.query)
            .on_input(Message::LogQueryChanged)
            .width(Length::Fill)
            .into();
        let errors_switch: Ui<'a> = shadcn_iced::switch::switch(ui.errors_only)
            .on_toggle(Message::LogErrorsOnly)
            .into();
        let mut errors_items: Vec<Ui<'a>> = vec![
            errors_switch,
            text(tr.tr("dash-log-errors-only")).size(13.0)._boxed(),
        ];
        if rtl {
            errors_items.reverse();
        }
        let errors_row: Ui<'a> = row(errors_items)
            .spacing(tokens::GAP_XS)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed();
        let mut controls: Vec<Ui<'a>> = vec![tabs, search, errors_row];
        if !ui.query.trim().is_empty() {
            let page_size = visible_page_size(ui.height_px);
            let pages = crate::log_view::page_count(ui.filtered_cache.len(), page_size);
            // `page_slice` clamps the raw page to the last page: judge
            // first/last from the same clamped value, or the pager shows
            // "next" enabled on the last page and "prev" disabled there.
            let (at_first, at_last) = pager_edges(ui.match_page, pages);
            let mut match_items: Vec<Ui<'a>> = vec![
                t::muted_inline(
                    theme,
                    tr.tr_count("dash-log-matches", ui.filtered_cache.len() as u64),
                ),
                t::secondary_enabled(
                    tr.tr("dash-log-match-prev"),
                    (!at_first).then_some(Message::LogMatchesPage(-1)),
                ),
                t::secondary_enabled(
                    tr.tr("dash-log-match-next"),
                    (!at_last).then_some(Message::LogMatchesPage(1)),
                ),
            ];
            if rtl {
                match_items.reverse();
            }
            controls.push(
                row(match_items)
                    .spacing(tokens::GAP_XS)
                    .align_y(iced::Alignment::Center)
                    .wrap()
                    ._boxed(),
            );
        }
        if let Some(tail) = ui.tail(ui.tab)
            && tail.truncated
        {
            controls.push(t::badge(tr.tr("dash-log-truncated"), t::Tone::Warning));
        }
        if ui.query.trim().is_empty() && ui.filtered_cache.len() > crate::log_view::LOG_RENDER_CAP {
            controls.push(t::badge(
                tr.tr_args(
                    "dash-log-showing-last",
                    &crate::i18n::make_args([
                        (
                            "shown",
                            crate::i18n::num_arg(crate::log_view::LOG_RENDER_CAP as u64),
                        ),
                        (
                            "total",
                            crate::i18n::num_arg(ui.filtered_cache.len() as u64),
                        ),
                    ]),
                ),
                t::Tone::Info,
            ));
        }
        let pane = crate::log_view::pane_body(studio);
        let body: Ui<'a> = if pane.empty {
            let key = match ui.tab {
                LogTab::App => "dash-log-empty-app",
                LogTab::Qemu => "dash-log-empty-qemu",
                LogTab::Serial => "dash-log-empty-serial",
            };
            t::muted(theme, tr.tr(key))
        } else {
            text(pane.text)
                .size(12.0)
                .font(iced::Font::MONOSPACE)
                .width(Length::Fill)
                // Log lines are LTR data (commands, paths, timestamps)
                // even in an RTL locale; left alignment keeps their
                // bidi order sane.
                .align_x(iced::alignment::Horizontal::Left)
                ._boxed()
        };
        // Own scroll area (id + on_scroll): follow mode needs the
        // distance-to-end on every scroll, which scroll_box_dir cannot
        // report. Fixed height, not Fill: a Fill-height scroll area
        // inside the masonry column measured against an unbounded
        // parent collapsed the whole column's layout.
        let scroll: Ui<'a> = shadcn_iced::scroll_area::scroll_area(
            container(body)
                .width(Length::Fill)
                .padding(iced::Padding {
                    top: 0.0,
                    right: if rtl { 0.0 } else { tokens::SCROLL_GUTTER },
                    bottom: 0.0,
                    left: if rtl { tokens::SCROLL_GUTTER } else { 0.0 },
                })
                ._boxed(),
        )
        .id(iced::widget::Id::new(crate::log_view::LOG_SCROLL_ID))
        .on_scroll(|viewport| Message::LogScrolled(viewport.distance_to_end().y.max(0.0)))
        .width(Length::Fill)
        .height(Length::Fixed(ui.height_px))
        .into();
        let grip: Ui<'a> = container(text("⋯").size(12.0).font(iced::Font::MONOSPACE))
            .width(Length::Fill)
            .height(Length::Fixed(14.0))
            .align_x(if rtl {
                iced::alignment::Horizontal::Right
            } else {
                iced::alignment::Horizontal::Left
            })
            .align_y(iced::alignment::Vertical::Center)
            ._boxed();
        let handle: Ui<'a> = t::hint(
            mouse_area(grip)
                .on_press(Message::LogResizeStart)
                .on_move(|point| Message::LogResizeMove(point.y))
                .on_release(Message::LogResizeEnd)
                .on_exit(Message::LogResizeEnd)
                .on_double_click(Message::LogResizeReset)
                .interaction(iced::mouse::Interaction::ResizingVertically)
                ._boxed(),
            tr.tr("dash-log-resize-hint"),
        );
        let mut actions: Vec<Ui<'a>> = vec![
            t::secondary(
                tr.tr(if studio.logs_ui.paused {
                    "dash-log-resume"
                } else {
                    "dash-log-pause"
                }),
                Message::Pause,
            ),
            t::secondary(tr.tr("dash-log-refresh"), Message::LogRefresh),
            t::secondary(tr.tr("dash-log-copy-visible"), Message::CopyLogsVisible),
            t::secondary(tr.tr("dash-log-copy-all"), Message::CopyLogsAll),
            t::secondary_enabled(
                tr.tr(if ui.export_in_flight {
                    "diag-export-running"
                } else {
                    "dash-log-export"
                }),
                (!ui.export_in_flight).then_some(Message::ExportDiagnostics),
            ),
        ];
        if !ui.follow {
            actions.insert(
                1,
                t::secondary(tr.tr("dash-log-latest"), Message::LogJumpLatest),
            );
        }
        controls.push(t::list_tray(theme, column![scroll, handle].spacing(0)));
        controls.push(widgets::action_bar(rtl, Vec::new(), actions));
        items.push(column(controls).spacing(tokens::GAP_SM)._boxed());
    }
    t::card(
        studio.locale.rtl(),
        tr.tr("dash-log-title"),
        column(items).spacing(tokens::GAP_SM)._boxed(),
    )
}

#[cfg(test)]
mod tests {
    use super::pager_edges;

    /// The pager judges first/last from the page `page_slice` clamps to,
    /// not from the raw stored index.
    #[test]
    fn pager_edges_judge_the_clamped_page() {
        assert_eq!(pager_edges(0, 4), (true, false));
        assert_eq!(pager_edges(2, 4), (false, false));
        assert_eq!(pager_edges(3, 4), (false, true));
        // A raw page past the end clamps to the last page: prev enabled,
        // next disabled (the old raw comparison enabled next).
        assert_eq!(pager_edges(99, 4), (false, true));
        // No pages and one page: both edges at once, nothing to page.
        assert_eq!(pager_edges(0, 0), (true, true));
        assert_eq!(pager_edges(5, 0), (true, true));
        assert_eq!(pager_edges(0, 1), (true, true));
    }
}
