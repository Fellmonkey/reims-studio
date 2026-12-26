//! Machines-page "Move storage" flow: open the destination modal, run the
//! copy on a blocking worker with progress/cancel atomics, then update the
//! active VM's in-memory contract and rescan the inventory.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use iced::Task;

use crate::i18n::{make_args, owned_arg, str_arg};
use crate::state::{VmOpKind, VmStorageMoveUiState};
use crate::ui::theme::{Notice, NoticeArg, Tone};
use crate::{Message, Studio};

use super::gates::entry_named;

/// Opens the storage-move modal for `name`, prefilled with the VM's current
/// storage base (empty for the default placement). Running, suspended, raw
/// and broken VMs refuse with the shared block notice.
pub(super) fn on_ask(studio: &mut Studio, name: String) -> Task<Message> {
    let Some(entry) = entry_named(studio, &name) else {
        studio.status = Notice::key_args(
            Tone::Error,
            "vms-not-found",
            [("name", NoticeArg::text(name))],
        );
        return Task::none();
    };
    if studio.vms.busy.contains_key(&name)
        || studio
            .vms
            .storage_move
            .as_ref()
            .is_some_and(|state| state.running)
    {
        return Task::none();
    }
    if let Some(block) = crate::vm_storage_move::move_block_reason(studio, &entry) {
        studio.status = block.notice();
        return Task::none();
    }
    let draft = entry
        .usable_config()
        .and_then(|config| config.storage_dir.clone())
        .unwrap_or_default();
    studio.vms.overflow = None;
    studio.vms.storage_move = Some(VmStorageMoveUiState {
        vm_name: name,
        draft,
        running: false,
        copied: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        total: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        error: None,
    });
    Task::none()
}

/// Updates the destination draft as typed; ignored while a copy runs.
pub(super) fn on_draft(studio: &mut Studio, draft: String) -> Task<Message> {
    if let Some(state) = studio.vms.storage_move.as_mut()
        && !state.running
    {
        state.draft = draft;
        state.error = None;
    }
    Task::none()
}

/// Clears the draft to choose the default storage folder.
pub(super) fn on_use_default(studio: &mut Studio) -> Task<Message> {
    if let Some(state) = studio.vms.storage_move.as_mut()
        && !state.running
    {
        state.draft.clear();
        state.error = None;
    }
    Task::none()
}

/// Opens the native folder picker for the storage base; cancelling leaves
/// the typed draft untouched. The text field remains the fallback on hosts
/// where `rfd` has no backend.
pub(super) fn on_browse(studio: &mut Studio) -> Task<Message> {
    let Some(state) = studio.vms.storage_move.as_ref() else {
        return Task::none();
    };
    if state.running {
        return Task::none();
    }
    let picked = rfd::FileDialog::new()
        .set_title(studio.locale.tr("cfg-storage-browse"))
        .pick_folder();
    if let Some(path) = picked {
        if let Some(state) = studio.vms.storage_move.as_mut() {
            state.draft = path.display().to_string();
            state.error = None;
        }
    } else {
        #[cfg(target_os = "linux")]
        {
            studio.status = Notice::key(Tone::Warning, "cfg-storage-browse-failed");
            studio.push_log(studio.locale.tr("cfg-storage-browse-failed"));
        }
    }
    Task::none()
}

/// Validates the drafted destination and starts the copy worker. Refusals
/// stay in the modal so the field can be corrected.
pub(super) fn on_start(studio: &mut Studio) -> Task<Message> {
    let Some((name, draft)) = studio
        .vms
        .storage_move
        .as_ref()
        .filter(|state| !state.running)
        .map(|state| (state.vm_name.clone(), state.draft.clone()))
    else {
        return Task::none();
    };
    let Some(entry) = entry_named(studio, &name) else {
        studio.status = Notice::key_args(
            Tone::Error,
            "vms-not-found",
            [("name", NoticeArg::text(name))],
        );
        studio.vms.storage_move = None;
        return Task::none();
    };
    if studio.vms.busy.contains_key(&name) {
        return Task::none();
    }
    if let Some(block) = crate::vm_storage_move::move_block_reason(studio, &entry) {
        let reason = block.notice().resolve(&studio.locale.translator);
        studio.status = block.notice();
        if let Some(state) = studio.vms.storage_move.as_mut() {
            state.error = Some(reason);
        }
        return Task::none();
    }
    let Some(config) = entry.usable_config() else {
        return Task::none();
    };
    if let Err(error) =
        crate::vm_storage_move::resolve_destination(&studio.portable_root, config, &draft)
    {
        let text = studio.locale.tr_args(
            "vms-storage-move-failed",
            &make_args([("error", owned_arg(error.clone()))]),
        );
        studio.status = Notice::key_error("vms-storage-move-failed", &error);
        studio.push_log(text.clone());
        if let Some(state) = studio.vms.storage_move.as_mut() {
            state.error = Some(text);
        }
        return Task::none();
    }
    let engine_id = entry.engine.installed_id().map(str::to_owned);
    let Some(state) = studio.vms.storage_move.as_mut() else {
        return Task::none();
    };
    state.running = true;
    state.error = None;
    state.copied.store(0, Ordering::Relaxed);
    state.total.store(0, Ordering::Relaxed);
    state.cancel.store(false, Ordering::Relaxed);
    let copied = state.copied.clone();
    let total = state.total.clone();
    let cancel = state.cancel.clone();
    studio.vms.busy.insert(name.clone(), VmOpKind::MoveStorage);
    let root = studio.portable_root.clone();
    let reply_name = name.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                let progress = |done: u64, all: u64| {
                    copied.store(done, Ordering::Relaxed);
                    total.store(all, Ordering::Relaxed);
                };
                crate::vm_storage_move::move_vm_storage_sync(
                    &root,
                    &name,
                    engine_id.as_deref(),
                    &draft,
                    &progress,
                    &cancel,
                )
            })
            .await
            {
                Ok(Ok(report)) => Message::VmStorageMoveFinished {
                    name: reply_name,
                    cancelled: false,
                    result: Ok(report),
                },
                Ok(Err(error)) => {
                    let cancelled =
                        matches!(error, crate::vm_storage_move::VmStorageMoveError::Cancelled);
                    Message::VmStorageMoveFinished {
                        name: reply_name,
                        cancelled,
                        result: Err(error.to_string()),
                    }
                }
                Err(error) => Message::VmStorageMoveFinished {
                    name: reply_name,
                    cancelled: false,
                    result: Err(format!("storage move task failed: {error}")),
                },
            }
        },
        |message| message,
    )
}

/// Signals the worker to stop at the next chunk; the original files stay in
/// place until the worker reports back.
pub(super) fn on_cancel(studio: &mut Studio) -> Task<Message> {
    let running = studio
        .vms
        .storage_move
        .as_ref()
        .is_some_and(|state| state.running);
    if running {
        if let Some(state) = studio.vms.storage_move.as_mut() {
            state.cancel.store(true, Ordering::Relaxed);
        }
        studio.status = Notice::key(Tone::Warning, "vms-storage-move-cancelling");
        studio.push_log(studio.locale.tr("vms-storage-move-cancelling"));
    }
    Task::none()
}

/// Closes the modal when no copy is running.
pub(super) fn on_close(studio: &mut Studio) -> Task<Message> {
    if !studio
        .vms
        .storage_move
        .as_ref()
        .is_some_and(|state| state.running)
    {
        studio.vms.storage_move = None;
    }
    Task::none()
}

/// Applies a finished move: success closes the modal, updates the active
/// contract/draft, drops stale image caches and rescans; failure or cancel
/// stays in the modal with the reason.
pub(super) fn on_finished(
    studio: &mut Studio,
    name: String,
    cancelled: bool,
    result: Result<crate::vm_storage_move::VmStorageMoveReport, String>,
) -> Task<Message> {
    studio.vms.busy.remove(&name);
    if let Some(state) = studio.vms.storage_move.as_mut() {
        state.running = false;
        state.cancel.store(false, Ordering::Relaxed);
    }
    match result {
        Ok(report) => {
            studio.vms.storage_move = None;
            let bytes = crate::ui::format::bytes(report.moved_bytes);
            let path = report.to.display().to_string();
            let text = studio.locale.tr_args(
                "vms-storage-move-done",
                &make_args([
                    ("name", str_arg(&report.name)),
                    ("bytes", str_arg(&bytes)),
                    ("path", str_arg(&path)),
                ]),
            );
            studio.status = Notice::key_args(
                Tone::Success,
                "vms-storage-move-done",
                [
                    ("name", NoticeArg::text(report.name.clone())),
                    ("bytes", NoticeArg::text(bytes)),
                    ("path", NoticeArg::text(path)),
                ],
            );
            studio.push_log(text);
            for warning in &report.warnings {
                studio.push_log(warning.clone());
            }
            if report.name == studio.vm.name {
                studio.vm_config = Some(report.config.clone());
                studio.form.storage_dir_draft = report.new_base.clone().unwrap_or_default();
            }
            studio.vms.images.remove(&report.name);
            studio.vms.image_stamps.remove(&report.name);
            studio.vms.snapshots.remove(&report.name);
            super::scan_vms_task(studio)
        }
        Err(error) => {
            let error_text = if cancelled {
                studio.locale.tr("vms-storage-move-cancelled")
            } else {
                studio.locale.tr_args(
                    "vms-storage-move-failed",
                    &make_args([("error", owned_arg(error.clone()))]),
                )
            };
            if cancelled {
                studio.status = Notice::key(Tone::Warning, "vms-storage-move-cancelled");
            } else {
                studio.status = Notice::key_error("vms-storage-move-failed", &error);
            }
            studio.push_log(error_text.clone());
            if let Some(state) = studio.vms.storage_move.as_mut() {
                state.error = Some(error_text);
            }
            Task::none()
        }
    }
}
