//! Settings "Host integration" card: the recorded host-side changes outside
//! the portable folder, their live status, the cleanup plan, its inline
//! confirmation and the last cleanup report.

use iced::advanced::Widget as _;
use iced::widget::{column, row};
use iced::{Length, Theme};

use reims_platform::host_mutations::{CleanupItem, CleanupPlan, CleanupReport, MutationStatus};

use crate::i18n::{make_args, num_arg, owned_arg};
use crate::ui::element::Ui;
use crate::ui::format;
use crate::ui::theme as t;
use crate::ui::theme::Tone;
use crate::ui::tokens;
use crate::{Message, Studio};

/// Converts a count for Fluent's number arguments.
fn count(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

/// Localized badge label key for one host-mutation status.
pub(super) fn status_key(status: &MutationStatus) -> &'static str {
    match status {
        MutationStatus::Applied => "set-host-integration-status-applied",
        MutationStatus::Present => "set-host-integration-status-present",
        MutationStatus::Missing => "set-host-integration-status-missing",
        MutationStatus::Stale => "set-host-integration-status-stale",
        MutationStatus::Failed => "set-host-integration-status-failed",
    }
}

/// Badge tone for one host-mutation status: entries the cleanup will remove
/// read as advisory warnings; otherwise the status keeps its own semantic
/// tone.
pub(super) fn status_tone(status: &MutationStatus, will_remove: bool) -> Tone {
    if will_remove {
        return Tone::Warning;
    }
    match status {
        MutationStatus::Applied | MutationStatus::Present => Tone::Success,
        MutationStatus::Missing => Tone::Info,
        MutationStatus::Stale => Tone::Warning,
        MutationStatus::Failed => Tone::Error,
    }
}

/// The Settings card for host-side changes recorded outside the portable
/// folder.
pub(super) fn host_integration_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let state = &studio.host_integration;
    let busy = state.loading || state.running;
    let error_panel: Option<Ui<'a>> = state.error.as_ref().map(|error| {
        t::muted(
            theme,
            tr.tr_args(
                "set-host-integration-error",
                &make_args([("error", owned_arg(error.clone()))]),
            ),
        )
    });
    let loading_panel: Option<Ui<'a>> = state
        .loading
        .then(|| t::muted(theme, tr.tr("set-host-integration-loading")));
    let running_panel: Option<Ui<'a>> = state
        .running
        .then(|| t::muted(theme, tr.tr("set-host-integration-running")));
    let mut body: Vec<Ui<'a>> = vec![
        t::muted(theme, tr.tr("set-host-integration-note")),
        row![
            t::secondary_enabled(
                tr.tr("set-host-integration-refresh"),
                (!busy).then_some(Message::RefreshHostIntegration),
            ),
            format::maybe(loading_panel),
            format::maybe(running_panel),
        ]
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        .wrap()
        ._boxed(),
        format::maybe(error_panel),
    ];
    if let Some(plan) = &state.plan {
        body.extend(plan_panels(studio, theme, plan));
    }
    if let Some(report) = &state.report {
        body.push(report_panel(studio, theme, report));
    }
    t::card_headed(
        tr.rtl(),
        tr.tr("set-host-integration-eyebrow"),
        tr.tr("set-host-integration-title"),
        tr.tr("set-host-integration-meta"),
        column(body).spacing(tokens::GAP_MD)._boxed(),
    )
}

/// The plan-backed part of the card: entries, summary, the cleanup action
/// and its inline confirmation.
fn plan_panels<'a>(studio: &'a Studio, theme: &'a Theme, plan: &CleanupPlan) -> Vec<Ui<'a>> {
    let tr = &studio.locale;
    let state = &studio.host_integration;
    let mut panels: Vec<Ui<'a>> = Vec::new();
    if plan.items.is_empty() {
        panels.push(t::muted(theme, tr.tr("set-host-integration-empty")));
    } else {
        let mut rows: Vec<Ui<'a>> = Vec::new();
        for (index, item) in plan.items.iter().enumerate() {
            if index > 0 {
                rows.push(t::divider());
            }
            rows.push(item_row(studio, theme, item));
        }
        panels.push(t::list_tray(
            theme,
            column(rows).spacing(tokens::GAP_SM).width(Length::Fill),
        ));
    }
    panels.push(t::muted(
        theme,
        tr.tr_args(
            "set-host-integration-summary",
            &make_args([
                ("removable", num_arg(count(plan.removable))),
                ("skipped", num_arg(count(plan.skipped))),
            ]),
        ),
    ));
    let can_start = plan.removable > 0 && !state.loading && !state.running;
    let cleanup_action: Option<Ui<'a>> = (!state.confirming).then(|| {
        t::destructive_enabled(
            tr.tr("set-host-integration-cleanup-action"),
            can_start.then_some(Message::AskHostIntegrationCleanup),
        )
    });
    panels.push(format::maybe(cleanup_action));
    let confirmation: Option<Ui<'a>> = state
        .confirming
        .then(|| confirmation_panel(studio, theme, plan));
    panels.push(format::maybe(confirmation));
    panels
}

/// One recorded host mutation: description and status badge, target, steps
/// and the producer's note.
fn item_row<'a>(studio: &'a Studio, theme: &'a Theme, item: &CleanupItem) -> Ui<'a> {
    let tr = &studio.locale;
    let mut lines: Vec<Ui<'a>> = vec![
        row![
            t::body(theme, item.description.as_str()),
            t::badge(
                tr.tr(status_key(&item.status)),
                status_tone(&item.status, item.will_remove),
            ),
        ]
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center)
        ._boxed(),
        t::muted(theme, format!("{} · {}", item.kind, item.target)),
    ];
    if !item.steps.is_empty() {
        lines.push(t::muted(theme, item.steps.join(" · ")));
    }
    if let Some(note) = &item.note {
        lines.push(t::muted(theme, note.as_str()));
    }
    column(lines)
        .spacing(tokens::GAP_2XS)
        .width(Length::Fill)
        ._boxed()
}

/// Inline confirmation before the destructive cleanup: the warning, the
/// manifest-owned entries that will be removed and the cancel/confirm row.
fn confirmation_panel<'a>(studio: &'a Studio, theme: &'a Theme, plan: &CleanupPlan) -> Ui<'a> {
    let tr = &studio.locale;
    let mut lines: Vec<Ui<'a>> = vec![t::muted(theme, tr.tr("set-host-integration-confirm-note"))];
    let to_remove: Vec<&CleanupItem> = plan.items.iter().filter(|item| item.will_remove).collect();
    if !to_remove.is_empty() {
        let items: Vec<Ui<'a>> = to_remove
            .iter()
            .map(|item| {
                let mut item_lines: Vec<Ui<'a>> = vec![
                    t::body(theme, item.description.as_str()),
                    t::muted(theme, format!("{} · {}", item.kind, item.target)),
                ];
                if !item.steps.is_empty() {
                    item_lines.push(t::muted(theme, item.steps.join(" · ")));
                }
                column(item_lines)
                    .spacing(tokens::GAP_2XS)
                    .width(Length::Fill)
                    ._boxed()
            })
            .collect();
        lines.push(t::list_tray(
            theme,
            column(items).spacing(tokens::GAP_XS).width(Length::Fill),
        ));
    }
    lines.push(
        row![
            t::secondary(
                tr.tr("set-host-integration-confirm-cancel"),
                Message::CancelHostIntegrationCleanup,
            ),
            t::destructive_enabled(
                tr.tr("set-host-integration-confirm-apply"),
                (!studio.host_integration.running)
                    .then_some(Message::ConfirmHostIntegrationCleanup),
            ),
        ]
        .spacing(tokens::GAP_SM)
        .wrap()
        ._boxed(),
    );
    column(lines)
        .spacing(tokens::GAP_XS)
        .width(Length::Fill)
        ._boxed()
}

/// The last cleanup report: counts and any failed entries.
fn report_panel<'a>(studio: &'a Studio, theme: &'a Theme, report: &CleanupReport) -> Ui<'a> {
    let tr = &studio.locale;
    let mut lines: Vec<Ui<'a>> = vec![t::muted(
        theme,
        tr.tr_args(
            "set-host-integration-report",
            &make_args([
                ("removed", num_arg(count(report.removed))),
                ("already_absent", num_arg(count(report.already_absent))),
                ("skipped", num_arg(count(report.skipped))),
                ("failed", num_arg(count(report.failed))),
            ]),
        ),
    )];
    if report.failed > 0 {
        lines.push(t::muted(theme, tr.tr("set-host-integration-report-failed")));
        for result in &report.results {
            if result.outcome.as_str() == "failed" {
                lines.push(t::muted(
                    theme,
                    format!("{}: {}", result.item.description, result.detail),
                ));
            }
        }
    }
    column(lines)
        .spacing(tokens::GAP_XS)
        .width(Length::Fill)
        ._boxed()
}
