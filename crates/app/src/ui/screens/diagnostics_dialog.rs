//! Post-export diagnostics dialog: what the bundle contains (log and
//! Doctor findings, the file list, the summary) plus the copy/show
//! actions for filing a bug report. Opens only after a successful
//! export; the payload lives in `LogUiState::diagnostics_dialog`.

use iced::advanced::Widget as _;
use iced::widget::{column, row, text};
use iced::{Length, Theme};
use reims_platform::Level;

use crate::ui::doctor::localized_message;
use crate::ui::element::Ui;
use crate::ui::format;
use crate::ui::theme as t;
use crate::ui::{tokens, widgets};
use crate::{Message, Studio};

/// The slug of a log-finding code, following the `finding-` key naming in
/// [`crate::ui::doctor::localized_message`]: separators become hyphens
/// (and the uppercase signature codes lowercase, so `GPU_DEVICE_LOST`
/// becomes `gpu-device-lost`).
fn log_finding_slug(code: &str) -> String {
    code.to_ascii_lowercase().replace(['.', ' ', '_'], "-")
}

/// One modal section: a small heading over a recessed tray.
fn section<'a>(theme: &Theme, studio: &Studio, title_key: &str, body: Ui<'a>) -> Ui<'a> {
    column![
        t::muted_inline(theme, studio.locale.tr(title_key)),
        t::list_tray(theme, body),
    ]
    .spacing(tokens::GAP_XS)
    ._boxed()
}

/// Renders the diagnostics-export dialog over `page`.
pub(crate) fn view<'a>(page: Ui<'a>, studio: &Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let exporting = studio.logs_ui.export_in_flight;
    let data = studio.logs_ui.diagnostics_dialog.as_ref();

    let title = tr.tr(if exporting {
        "diag-export-running"
    } else {
        "diag-export-title"
    });
    let description = data.map_or_else(
        || tr.tr("diag-export-running"),
        |data| data.outcome.path.display().to_string(),
    );

    let sections: Vec<Ui<'a>> = match data {
        Some(data) => vec![
            host_section(theme, studio, data),
            log_section(theme, studio, data),
            files_section(theme, studio, data),
            summary_section(theme, studio, data),
            checklist_section(theme, studio),
        ],
        None if exporting => vec![
            t::skeleton_block(72.0),
            t::skeleton_block(72.0),
            t::skeleton_block(72.0),
        ],
        None => vec![],
    };
    let body: Ui<'a> = shadcn_iced::scroll_area::scroll_area(
        column(sections).spacing(tokens::GAP_MD).width(Length::Fill),
    )
    .id(iced::widget::Id::new("diag-export-scroll"))
    .width(Length::Fill)
    .height(Length::Fixed(420.0))
    .into();

    let copy_summary = |studio: &Studio| {
        data.map(|data| {
            Message::CopyText(crate::diagnostics::summary_for_clipboard(
                &data.outcome.summary_text,
                &crate::diagnostics::default_roots(&studio.portable_root),
            ))
        })
    };
    let copy_path = |_studio: &Studio| {
        data.map(|data| Message::CopyText(data.outcome.path.display().to_string()))
    };
    let reports_folder = |studio: &Studio| {
        data.map(|data| {
            let parent = data
                .outcome
                .path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(std::path::Path::new("."));
            Message::OpenPath(parent.display().to_string())
        })
        .or_else(|| {
            Some(Message::OpenPath(
                studio.portable_root.display().to_string(),
            ))
        })
    };
    let enabled = |message: Option<Message>| {
        if exporting { None } else { message }
    };

    widgets::modal(
        rtl,
        page,
        title,
        description,
        body,
        vec![
            t::primary_enabled(
                tr.tr("diag-export-copy-summary"),
                enabled(copy_summary(studio)),
            ),
            t::secondary_enabled(tr.tr("diag-export-copy-path"), enabled(copy_path(studio))),
            t::secondary_enabled(
                tr.tr("diag-export-show-folder"),
                enabled(reports_folder(studio)),
            ),
            t::secondary_enabled(
                tr.tr("help-close"),
                enabled(Some(Message::CloseDiagnosticsExport)),
            ),
        ],
        Message::CloseDiagnosticsExport,
    )
}

/// Doctor findings that are not `Ok`, rendered through the shared finding
/// row (Blocker/Warning tones) with localized text.
fn host_section<'a>(theme: &Theme, studio: &Studio, data: &crate::DiagnosticsDialogData) -> Ui<'a> {
    let tr = &studio.locale;
    let rows: Vec<Ui<'a>> = data
        .findings
        .iter()
        .filter(|finding| finding.level != Level::Ok)
        .map(|finding| {
            widgets::finding_row(
                theme,
                tr.rtl(),
                finding.code,
                finding.level,
                localized_message(finding, &tr.translator),
                None,
            )
        })
        .collect();
    let body: Ui<'a> = if rows.is_empty() {
        t::muted(theme, tr.tr("diag-export-host-ok"))
    } else {
        column(rows)
            .spacing(tokens::GAP_XS)
            .width(Length::Fill)
            ._boxed()
    };
    section(theme, studio, "diag-export-host", body)
}

/// Known log signatures: plain-language title and description per code,
/// with the (already redacted) first matching log line as muted detail.
fn log_section<'a>(theme: &Theme, studio: &Studio, data: &crate::DiagnosticsDialogData) -> Ui<'a> {
    let tr = &studio.locale;
    let translator = &tr.translator;
    let rows: Vec<Ui<'a>> = data
        .outcome
        .log_findings
        .iter()
        .map(|finding| {
            let slug = log_finding_slug(finding.code);
            let title_key = format!("diagfinding-{slug}-title");
            let desc_key = format!("diagfinding-{slug}-desc");
            let title = if translator.has(&title_key) {
                translator.format(&title_key)
            } else {
                finding.code.to_owned()
            };
            let desc = if translator.has(&desc_key) {
                translator.format(&desc_key)
            } else {
                String::new()
            };
            let mut items: Vec<Ui<'a>> = vec![
                text(title).size(14.0).width(Length::Fill)._boxed(),
                format::maybe((!desc.is_empty()).then(|| t::body(theme, desc))),
            ];
            if !finding.detail.is_empty() {
                items.push(t::muted(theme, finding.detail.clone()));
            }
            column(items)
                .spacing(tokens::GAP_2XS)
                .width(Length::Fill)
                ._boxed()
        })
        .collect();
    let body: Ui<'a> = if rows.is_empty() {
        t::muted(theme, tr.tr("diag-export-no-log-findings"))
    } else {
        column(rows)
            .spacing(tokens::GAP_SM)
            .width(Length::Fill)
            ._boxed()
    };
    section(theme, studio, "diag-export-log", body)
}

/// The bundle's final entries with their post-processing sizes.
fn files_section<'a>(
    theme: &Theme,
    studio: &Studio,
    data: &crate::DiagnosticsDialogData,
) -> Ui<'a> {
    let rows: Vec<Ui<'a>> = data
        .outcome
        .entries
        .iter()
        .map(|entry| {
            row![
                text(entry.name.clone()).size(13.0).width(Length::Fill),
                t::muted_inline(theme, format::bytes(entry.size)),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            ._boxed()
        })
        .collect();
    let body: Ui<'a> = column(rows)
        .spacing(tokens::GAP_XS)
        .width(Length::Fill)
        ._boxed();
    section(theme, studio, "diag-export-files", body)
}

/// The finished `summary.txt` in its own fixed-height scroll block.
fn summary_section<'a>(
    theme: &Theme,
    studio: &Studio,
    data: &crate::DiagnosticsDialogData,
) -> Ui<'a> {
    let block: Ui<'a> =
        shadcn_iced::scroll_area::scroll_area(t::code(theme, data.outcome.summary_text.clone()))
            .id(iced::widget::Id::new("diag-export-summary-scroll"))
            .width(Length::Fill)
            .height(Length::Fixed(120.0))
            .into();
    section(theme, studio, "diag-export-summary", block)
}

/// What to do with the archive before sending it.
fn checklist_section<'a>(theme: &Theme, studio: &Studio) -> Ui<'a> {
    let tr = &studio.locale;
    let rows: Vec<Ui<'a>> = [
        "diag-export-check-attach",
        "diag-export-check-steps",
        "diag-export-check-vmjson",
        "diag-export-check-secrets",
    ]
    .iter()
    .map(|key| t::body(theme, tr.tr(key)))
    .collect();
    let body: Ui<'a> = column(rows)
        .spacing(tokens::GAP_XS)
        .width(Length::Fill)
        ._boxed();
    section(theme, studio, "diag-export-checklist", body)
}

#[cfg(test)]
mod tests {
    use super::log_finding_slug;

    #[test]
    fn log_finding_codes_slug_like_finding_keys() {
        assert_eq!(log_finding_slug("GPU_DEVICE_LOST"), "gpu-device-lost");
        assert_eq!(log_finding_slug("GPU_VULKAN_FLOOR"), "gpu-vulkan-floor");
        assert_eq!(log_finding_slug("WHPX_UNAVAILABLE"), "whpx-unavailable");
        assert_eq!(log_finding_slug("QMP_CLOSED"), "qmp-closed");
        assert_eq!(log_finding_slug("HOST_MEMORY_LIMIT"), "host-memory-limit");
        assert_eq!(log_finding_slug("LOW_MEMORY_HINT"), "low-memory-hint");
    }
}
