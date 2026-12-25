//! Upkeep cards at the bottom of the Settings page: ports and the rendered
//! command, rare maintenance actions and the data-folder migration (the
//! portable root, the VM folder count, progress and cleanup confirmation).

use iced::Theme;
use iced::advanced::Widget as _;
use iced::widget::{column, row};

use crate::ui::element::Ui;
use crate::ui::format;
use crate::ui::theme as t;
use crate::ui::tokens;
use crate::ui::widgets::field;
use crate::{Field, Message, Studio};

use super::toggle_row_with_note_enabled;

/// Ports, GPU selection and the rendered command: the advanced form.
pub(super) fn ports<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("set-ports-eyebrow"),
        tr.tr("set-ports-title"),
        "settings.toml",
        column![
            field(
                studio.locale.rtl(),
                tr.tr("set-bridge-port"),
                &studio.form.bridge_port,
                crate::constants::DEFAULT_BRIDGE_PORT,
                |value| Message::Edit(Field::BridgePort, value),
            ),
            field(
                studio.locale.rtl(),
                tr.tr("set-qmp-port"),
                &studio.form.qmp_port,
                crate::constants::DEFAULT_QMP_PORT,
                |value| Message::Edit(Field::QmpPort, value),
            ),
            field(
                studio.locale.rtl(),
                tr.tr("set-vulkan-gpu"),
                &studio.gpu.select,
                tr.tr("set-gpu-placeholder"),
                |value| Message::Edit(Field::GpuSelect, value),
            ),
            t::muted(theme, tr.tr("set-ports-note")),
            row![
                t::primary(tr.tr("set-save-settings"), Message::SaveSettings),
                t::secondary(tr.tr("set-render-command"), Message::BuildCommand),
            ]
            .spacing(tokens::GAP_MD)
            .wrap(),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}

/// Rare actions, kept together and away from the primary controls.
pub(super) fn maintenance<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let mut actions = vec![
        t::secondary(tr.tr("set-rerun-setup"), Message::RerunSetup),
        t::secondary(
            tr.tr("about-open-folder"),
            Message::OpenPath(studio.portable_root.display().to_string()),
        ),
    ];
    // The arm64 button is always visible (parking it on Linux hid
    // the feature entirely elsewhere): off Linux it renders
    // disabled with the needs-host note — the handler's own refusal
    // names the same requirement. One predicate
    // (`arm64_vm_supported`) is shared with the handler and the
    // ambrosia firmware check.
    let arm64_supported = crate::vm::arm64_vm_supported();
    actions.push(t::secondary_enabled(
        tr.tr("set-create-arm"),
        arm64_supported.then_some(Message::CreateArmVm),
    ));
    t::card_headed(
        studio.locale.rtl(),
        tr.tr("set-maint-eyebrow"),
        tr.tr("set-maint-title"),
        tr.tr("set-maint-meta"),
        column![
            t::muted(theme, tr.tr("set-maint-body")),
            row(actions).spacing(tokens::GAP_SM).wrap(),
            format::maybe((!arm64_supported).then(|| t::muted(theme, tr.tr("act-arm-needs-host")))),
        ]
        .spacing(tokens::GAP_MD)
        ._boxed(),
    )
}

/// Number of VM folders for the data-folder card's summary line:
/// the cached inventory scan's entry count — the same value the
/// Machines rail badge shows, refreshed when the scan lands —
/// never a directory listing per render. Zero until the first
/// scan completes.
fn vm_folder_count(studio: &Studio) -> usize {
    studio.vms.list.ready().map_or(0, |entries| entries.len())
}

/// Data folder: where the portable root lives, how many VM folders
/// it holds, and the move to a new folder (destination field plus
/// picker, optional delete-old behind its confirmation, progress
/// while copying, and the done panel afterwards). The total size
/// is deliberately not walked here — rendering must stay cheap;
/// `data migrate --check` reports sizes on demand.
pub(super) fn data_folder_card<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    t::card_headed(
        tr.rtl(),
        tr.tr("set-data-eyebrow"),
        tr.tr("set-data-title"),
        tr.tr("set-data-meta"),
        data_folder_body(studio, theme),
    )
}

/// Body controls shared by the Settings card and the setup wizard's data
/// folder dialog: current root, VM folder count, destination field,
/// move/browse controls, progress, delete-old confirmation and done panel.
pub(crate) fn data_folder_body<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let tr = &studio.locale;
    let state = &studio.data_migrate;
    let running = state.running;
    let copied = state.copied.load(std::sync::atomic::Ordering::Relaxed);
    let total = state.total.load(std::sync::atomic::Ordering::Relaxed);
    let confirm_row: Option<Ui<'a>> = state.delete_old_confirm.then(|| {
        column![
            t::muted(theme, tr.tr("set-data-delete-old-confirm")),
            row![
                t::secondary(
                    tr.tr("set-data-delete-old-no"),
                    Message::CancelDeleteOldData
                ),
                t::primary(
                    tr.tr("set-data-delete-old-yes"),
                    Message::ConfirmDeleteOldData
                ),
            ]
            .spacing(tokens::GAP_SM)
            .wrap(),
        ]
        .spacing(tokens::GAP_XS)
        ._boxed()
    });
    let progress_row: Option<Ui<'a>> = running.then(|| {
        column![
            t::muted(
                theme,
                tr.tr_args(
                    "set-data-running",
                    &crate::i18n::make_args([
                        ("done", crate::i18n::owned_arg(format::bytes(copied))),
                        ("total", crate::i18n::owned_arg(format::bytes(total))),
                    ]),
                ),
            ),
            row![t::secondary(
                tr.tr("set-data-cancel"),
                Message::CancelDataMigration
            )]
            .spacing(tokens::GAP_SM),
        ]
        .spacing(tokens::GAP_XS)
        ._boxed()
    });
    let done_panel: Option<Ui<'a>> = match (&state.report, &state.done_dst) {
        (Some(report), Some(dst)) => {
            let mut lines: Vec<Ui<'a>> = vec![t::body(
                theme,
                tr.tr_args(
                    "set-data-done",
                    &crate::i18n::make_args([(
                        "path",
                        crate::i18n::owned_arg(dst.display().to_string()),
                    )]),
                ),
            )];
            if report.old_root_cleaned {
                lines.push(t::muted(theme, tr.tr("set-data-done-cleaned")));
            }
            if !report.warnings.is_empty() {
                lines.push(t::muted(
                    theme,
                    tr.tr_args(
                        "set-data-done-warnings",
                        &crate::i18n::make_args([(
                            "count",
                            crate::i18n::num_arg(
                                u64::try_from(report.warnings.len()).unwrap_or(u64::MAX),
                            ),
                        )]),
                    ),
                ));
            }
            Some(column(lines).spacing(tokens::GAP_XS)._boxed())
        }
        _ => state
            .error
            .as_ref()
            .map(|error| t::muted(theme, error.clone())),
    };
    column![
        t::body(
            theme,
            tr.tr_args(
                "set-data-current",
                &crate::i18n::make_args([(
                    "path",
                    crate::i18n::owned_arg(studio.portable_root.display().to_string()),
                )]),
            ),
        ),
        t::muted(
            theme,
            tr.tr_args(
                "set-data-vms",
                &crate::i18n::make_args([(
                    "count",
                    crate::i18n::num_arg(
                        u64::try_from(vm_folder_count(studio)).unwrap_or(u64::MAX),
                    ),
                )]),
            ),
        ),
        t::muted(theme, tr.tr("set-data-note")),
        t::divider(),
        field(
            tr.rtl(),
            tr.tr("set-data-dest-label"),
            &state.dest_text,
            tr.tr("set-data-dest-placeholder"),
            Message::DataDestEdited,
        ),
        row![
            t::primary_enabled(
                tr.tr("set-data-move"),
                (!running).then_some(Message::StartDataMigration),
            ),
            t::secondary_enabled(
                tr.tr("set-data-browse"),
                (!running).then_some(Message::PickDataDest),
            ),
        ]
        .spacing(tokens::GAP_SM)
        .wrap(),
        format::maybe(progress_row),
        toggle_row_with_note_enabled(
            studio,
            theme,
            "set-data-delete-old",
            state.delete_old,
            !running,
            |on| {
                if on {
                    Message::AskDeleteOldData
                } else {
                    Message::ToggleDeleteOldData(false)
                }
            },
            tr.tr("set-data-delete-old-note"),
        ),
        format::maybe(confirm_row),
        format::maybe(done_panel),
    ]
    .spacing(tokens::GAP_MD)
    ._boxed()
}
