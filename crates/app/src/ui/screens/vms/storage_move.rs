//! Storage-move modal on the Machines page: destination folder field with
//! picker/default buttons, byte progress while copying, and a cancel action.

use std::sync::atomic::Ordering;

use iced::advanced::Widget as _;
use iced::widget::{column, container, row};
use iced::{Length, Theme};

use crate::Message;
use crate::Studio;
use crate::i18n::{make_args, owned_arg};
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::{format, tokens, widgets};

/// Wraps the Machines page in the storage-move modal when one is open.
pub(super) fn modal<'a>(studio: &'a Studio, theme: &'a Theme, base: Ui<'a>) -> Ui<'a> {
    let Some(state) = &studio.vms.storage_move else {
        return base;
    };
    let tr = &studio.locale;
    let rtl = tr.rtl();
    let config = studio
        .vms
        .list
        .ready()
        .and_then(|entries| entries.iter().find(|entry| entry.name == state.vm_name))
        .and_then(|entry| entry.usable_config())
        .or_else(|| {
            (studio.vm.name == state.vm_name)
                .then_some(studio.vm_config.as_ref())
                .flatten()
        });
    let current_path = config.map_or_else(
        || reims_engine_mgr::vm_dir(&studio.portable_root, &state.vm_name),
        |config| crate::vm_paths::storage_dir(&studio.portable_root, &state.vm_name, config),
    );
    let current_line = tr.tr_args(
        "vms-storage-move-current",
        &make_args([("path", owned_arg(current_path.display().to_string()))]),
    );
    let current_base = config
        .and_then(|config| config.storage_dir.clone())
        .unwrap_or_default();
    let validation = config.map(|config| {
        crate::vm_storage_move::resolve_destination(&studio.portable_root, config, &state.draft)
    });
    let destination_ok = validation.as_ref().is_some_and(Result::is_ok);
    let validation_error = if state.running || state.draft.trim() == current_base.trim() {
        None
    } else {
        validation
            .as_ref()
            .and_then(|result| result.as_ref().err().cloned())
    };
    let target_path = validation
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|destination| destination.new_storage.clone())
        .or_else(|| {
            state.running.then(|| {
                crate::vm_paths::storage_dir_from_draft(
                    &studio.portable_root,
                    &state.vm_name,
                    &state.draft,
                )
            })
        });
    let target_line = target_path.map(|path| {
        tr.tr_args(
            "vms-storage-move-target",
            &make_args([("path", owned_arg(path.display().to_string()))]),
        )
    });

    let body: Ui<'a> = if state.running {
        let copied = state.copied.load(Ordering::Relaxed);
        let total = state.total.load(Ordering::Relaxed);
        let mut items: Vec<Ui<'a>> = vec![
            t::muted(theme, current_line),
            t::body(
                theme,
                tr.tr_args(
                    "vms-storage-move-running",
                    &make_args([
                        ("done", owned_arg(format::bytes(copied))),
                        ("total", owned_arg(format::bytes(total))),
                    ]),
                ),
            ),
            t::bytes(copied, total),
        ];
        if let Some(line) = target_line {
            items.push(t::muted(theme, line));
        }
        items.push(t::secondary(
            tr.tr("vms-storage-move-cancel"),
            Message::VmStorageMoveCancel,
        ));
        column(items).spacing(tokens::GAP_SM)._boxed()
    } else {
        let mut items: Vec<Ui<'a>> = vec![
            t::muted(theme, current_line),
            row![
                container(widgets::field(
                    rtl,
                    tr.tr("cfg-storage-label"),
                    &state.draft,
                    tr.tr("cfg-storage-placeholder"),
                    Message::VmStorageMoveDraft,
                ))
                .width(Length::Fill),
                t::secondary(tr.tr("cfg-storage-browse"), Message::VmStorageMoveBrowse),
                t::secondary(
                    tr.tr("vms-storage-move-use-default"),
                    Message::VmStorageMoveUseDefault,
                ),
            ]
            .spacing(tokens::GAP_SM)
            .align_y(iced::Alignment::Center)
            .wrap()
            ._boxed(),
        ];
        if let Some(line) = target_line {
            items.push(t::muted(theme, line));
        }
        items.push(t::muted(theme, tr.tr("vms-storage-move-note")));
        if let Some(error) = validation_error {
            items.push(t::muted(theme, error));
        }
        if let Some(error) = &state.error {
            items.push(t::muted(theme, error.clone()));
        }
        column(items).spacing(tokens::GAP_SM)._boxed()
    };
    let footer: Vec<Ui<'a>> = if state.running {
        vec![t::secondary(
            tr.tr("vms-storage-move-cancel"),
            Message::VmStorageMoveCancel,
        )]
    } else {
        vec![
            t::secondary(tr.tr("update-cancel"), Message::VmStorageMoveClose),
            t::primary_enabled(
                tr.tr("vms-storage-move-start"),
                destination_ok.then_some(Message::VmStorageMoveStart),
            ),
        ]
    };
    let name = state.vm_name.clone();
    widgets::modal(
        rtl,
        base,
        tr.tr_args(
            "vms-storage-move-title",
            &make_args([("name", crate::i18n::str_arg(&name))]),
        ),
        tr.tr("vms-storage-move-desc"),
        body,
        footer,
        Message::VmStorageMoveClose,
    )
}
