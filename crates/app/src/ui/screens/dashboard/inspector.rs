//! Inspector and launcher-log cards.

use iced::advanced::Widget as _;
use iced::widget::{column, container, row, text};
use iced::{Length, Theme};

use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{tokens, widgets};
use crate::{Message, Studio};

/// Log page as an `f32` position for the Latest button; log pages stay
/// far below 2^24, where `f32` is exact.
#[expect(
    clippy::cast_precision_loss,
    reason = "log page counts stay below 2^24"
)]
fn page_position(page: usize) -> f32 {
    page as f32
}

/// Session details that are cheap to show and expensive to dig out by hand.
pub(super) fn inspector_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let graphics = studio.vm_config.as_ref().map_or_else(
        || tr.tr("dash-insp-no-vm-toml"),
        |config| format!("{:?}", config.graphics),
    );
    let disk = studio.vm_config.as_ref().map_or_else(
        || tr.tr("dash-unknown"),
        |config| format!("{:?}", config.disk_bus),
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

/// The launcher log is a troubleshooting tool, not home-screen content: it
/// stays collapsed to one line until the user asks for the full buffer.
pub(super) fn log_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let toggle = t::icon_action(
        if studio.show_logs {
            "chevron-up"
        } else {
            "chevron-down"
        },
        if studio.show_logs {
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
    let header: Ui<'a> = row![
        container(t::muted(theme, summary)).width(Length::Fill),
        toggle,
    ]
    .spacing(tokens::GAP_SM)
    .align_y(iced::Alignment::Center)
    ._boxed();
    let mut items: Vec<Ui<'a>> = vec![header];
    if studio.show_logs {
        // The log always shows its last page: earlier pages stay one
        // copy away (CopyLogs copies the whole journal), so a page
        // slider would only let the view drift from the newest lines.
        let last_page = studio.logs.len().saturating_sub(crate::LOG_LINES);
        let log_page = last_page;
        items.push(
            column![
                // Fixed height, not Fill: a Fill-height scroll area inside
                // the masonry column measured against an unbounded parent
                // collapsed the whole column's layout.
                t::list_tray(
                    theme,
                    container(t::scroll_box_dir(
                        studio.locale.rtl(),
                        text(studio.logs.page(log_page, crate::LOG_LINES))
                            .size(12.0)
                            .font(iced::Font::MONOSPACE)
                            .width(Length::Fill)
                            // Log lines are LTR data (commands, paths,
                            // timestamps) even in an RTL locale; left
                            // alignment keeps their bidi order sane.
                            .align_x(iced::alignment::Horizontal::Left),
                    ))
                    .height(Length::Fixed(220.0))
                    .width(Length::Fill),
                ),
                widgets::action_bar(
                    studio.locale.rtl(),
                    Vec::new(),
                    vec![
                        t::secondary(
                            tr.tr(if studio.paused {
                                "dash-log-resume"
                            } else {
                                "dash-log-pause"
                            }),
                            Message::Pause
                        ),
                        t::secondary(
                            tr.tr("dash-log-latest"),
                            Message::LogPage(page_position(last_page)),
                        ),
                        t::secondary(tr.tr("dash-log-copy"), Message::CopyLogs),
                    ],
                ),
            ]
            .spacing(tokens::GAP_SM)
            ._boxed(),
        );
    }
    t::card(
        studio.locale.rtl(),
        tr.tr("dash-log-title"),
        column(items).spacing(tokens::GAP_SM)._boxed(),
    )
}
