//! Disk snapshots, suspend/resume state and disk compaction for the VM.

use std::sync::atomic::Ordering;

use iced::Task;
use reims_engine_mgr::{Tool, tool};

use crate::snapshot::{SnapshotOp, list_snapshots, run_snapshot_op, validate_snapshot_name};
use crate::state::Load;
use crate::ui::theme::Notice;
use crate::{Message, Studio, vm_is_running, vm_qmp_socket};

/// Resolves the bundled `qemu-img` and one VM's disk for snapshot work.
pub(super) fn snapshot_paths_for(
    root: &std::path::Path,
    name: &str,
    engine_id: &str,
) -> (std::path::PathBuf, std::path::PathBuf) {
    let img = tool(root, engine_id, Tool::QemuImg);
    let disk = root.join("vms").join(name).join("disk.qcow2");
    (img, disk)
}

/// Resolves the bundled `qemu-img` and the active VM's disk for snapshot
/// work; the Machines page resolves other VMs through
/// [`snapshot_paths_for`] instead.
fn snapshot_paths(studio: &Studio) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let engine_id = studio.engine_id()?;
    Some(snapshot_paths_for(
        &studio.portable_root,
        &studio.vm_name,
        engine_id,
    ))
}

/// Lists disk snapshots on a worker thread; also used for the boot-time load.
pub(crate) fn list_snapshots_task(studio: &mut Studio) -> Task<Message> {
    if studio.snapshots.busy || studio.snapshots.list.is_busy() {
        return Task::none();
    }
    studio.snapshots.list = Load::loading();
    let Some((img, disk)) = snapshot_paths(studio) else {
        let error = studio.locale.tr("act-no-engine-snapshots");
        studio.snapshots.list = Load::Failed(error.clone());
        return Task::perform(async move { Err(error) }, Message::SnapshotsListed);
    };
    let locale = studio.locale.active;
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || list_snapshots(&img, &disk, locale)).await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(format!("snapshot list task failed: {error}")),
            }
        },
        Message::SnapshotsListed,
    )
}

/// Creates a timestamped snapshot of the stopped VM.
pub(super) fn on_snapshot_vm(studio: &mut Studio) -> Task<Message> {
    let draft = studio.snapshots.name.trim();
    let tag = if draft.is_empty() {
        format!(
            "studio-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
        )
    } else {
        draft.to_owned()
    };
    on_snapshot_op(studio, SnapshotOp::Create, tag)
}

/// Runs one snapshot operation for the stopped VM, on a worker thread.
pub(super) fn on_snapshot_op(studio: &mut Studio, op: SnapshotOp, name: String) -> Task<Message> {
    if let Some(config) = &studio.vm_config
        && let Err(error) =
            crate::disk::ensure_image_disk(config, &studio.locale.tr("disk-raw-unsupported"))
    {
        studio.status = Notice::error(error);
        return Task::none();
    }
    if studio.suspend.info.is_some() {
        studio.status = Notice::error(studio.locale.tr("act-resume-first-snapshots"));
        return Task::none();
    }
    if vm_is_running(studio) {
        studio.status = Notice::error(studio.locale.tr("act-stop-vm-snapshots"));
        return Task::none();
    }
    if studio.snapshots.busy {
        return Task::none();
    }
    let name = match validate_snapshot_name(&name, &studio.locale.translator) {
        Ok(name) => name,
        Err(error) => {
            studio.status = Notice::error(error);
            return Task::none();
        }
    };
    let Some((img, disk)) = snapshot_paths(studio) else {
        studio.status = Notice::error(studio.locale.tr("act-no-engine-snapshots"));
        return Task::none();
    };
    studio.snapshots.busy = true;
    studio.snapshots.confirm = None;
    let working_key = match op {
        SnapshotOp::Create => "act-snap-working-create",
        SnapshotOp::Restore => "act-snap-working-restore",
        SnapshotOp::Delete => "act-snap-working-delete",
    };
    studio
        .toasts
        .busy(studio.locale.tr(working_key), Some(name.clone()));
    let reply_name = name.clone();
    let locale = studio.locale.active;
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                run_snapshot_op(&img, &disk, op, &name, locale)
            })
            .await
            {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(format!("snapshot task failed: {error}")),
            }
        },
        move |result| Message::SnapshotFinished {
            op,
            name: reply_name.clone(),
            result,
        },
    )
}

/// Suspends the running VM to disk over QMP, on a worker thread.
pub(super) fn on_suspend_vm(studio: &mut Studio) -> Task<Message> {
    if !studio.vm.launched || studio.suspend.busy || studio.suspend.info.is_some() {
        return Task::none();
    }
    if !studio.suspend.supported {
        studio.status = Notice::error(studio.locale.tr("act-suspend-unsupported"));
        return Task::none();
    }
    let dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &studio.vm_name);
    let ram_bytes = studio
        .form
        .ram
        .trim()
        .parse::<u64>()
        .unwrap_or(0)
        .saturating_mul(1024 * 1024);
    if let Some(free) = reims_platform::free_bytes_at(&dir) {
        let need = ram_bytes.saturating_add(1024 * 1024 * 1024);
        if free < need {
            studio.status = Notice::error(studio.locale.tr_args(
                "act-suspend-space",
                &crate::i18n::make_args([
                    (
                        "need",
                        crate::i18n::owned_arg(crate::ui::format::bytes(need)),
                    ),
                    (
                        "free",
                        crate::i18n::owned_arg(crate::ui::format::bytes(free)),
                    ),
                ]),
            ));
            return Task::none();
        }
    }
    let expected = crate::suspend_expectation(studio);
    let socket = vm_qmp_socket(studio);
    studio.suspend.busy = true;
    studio.suspend.progress.store(0, Ordering::Relaxed);
    let progress = studio.suspend.progress.clone();
    studio.toasts.busy(
        studio.locale.tr("act-suspending-vm"),
        Some(studio.locale.tr("act-saving-guest-state")),
    );
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                crate::suspend::suspend_to_file(&socket, &dir, &expected, &progress)
            })
            .await
            {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(format!("suspend task failed: {error}")),
            }
        },
        Message::SuspendFinished,
    )
}

/// Resumes a suspended VM on a worker thread.
pub(super) fn on_resume_vm(studio: &mut Studio) -> Task<Message> {
    if studio.vm.launched || studio.suspend.busy || studio.suspend.info.is_none() {
        return Task::none();
    }
    let Some(engine_id) = studio.engine_id().map(str::to_owned) else {
        studio.status = Notice::error(studio.locale.tr("act-no-engine-resume"));
        return Task::none();
    };
    let job = crate::VmResumeJob {
        root: studio.portable_root.clone(),
        name: studio.vm_name.clone(),
        engine_id,
        expected: crate::suspend_expectation(studio),
        progress: studio.suspend.progress.clone(),
        locale: studio.locale.active,
    };
    studio.suspend.busy = true;
    studio.suspend.progress.store(0, Ordering::Relaxed);
    studio.toasts.busy(
        studio.locale.tr("act-resuming-vm"),
        Some(studio.locale.tr("act-restoring-state")),
    );
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || crate::resume_vm_sync(&job)).await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(format!("resume task failed: {error}")),
            }
        },
        Message::ResumeFinished,
    )
}

/// Deletes a suspended VM's saved state without resuming it.
pub(super) fn on_discard_suspend(studio: &mut Studio) -> Task<Message> {
    if studio.vm.launched || studio.suspend.busy {
        return Task::none();
    }
    let dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &studio.vm_name);
    let socket = vm_qmp_socket(studio);
    match crate::suspend::discard_suspend_state(&socket, &dir) {
        Ok(()) => {
            studio.suspend.info = None;
            studio.vm.launch_error = None;
            studio.status = Notice::success(studio.locale.tr("act-suspend-discarded"));
            studio.push_log(studio.locale.tr("act-suspend-discarded-log"));
        }
        Err(error) => {
            studio.status =
                Notice::error(studio.locale.tr_error("act-discard-failed", error.clone()));
            studio.push_log(studio.locale.tr_error("act-discard-failed-log", error));
        }
    }
    Task::none()
}

/// Grows the stopped VM's disk to the dialog's drafted size on a worker
/// thread. The draft is validated against the loaded size first, so a bad
/// size (or a dialog confirmed over a stale list) never spawns the tool.
pub(super) fn on_resize_disk(studio: &mut Studio) -> Task<Message> {
    if let Some(config) = &studio.vm_config
        && let Err(error) =
            crate::disk::ensure_image_disk(config, &studio.locale.tr("disk-raw-unsupported"))
    {
        studio.status = Notice::error(error);
        return Task::none();
    }
    if studio.suspend.info.is_some() {
        studio.status = Notice::error(studio.locale.tr("act-resume-first-resize"));
        return Task::none();
    }
    if vm_is_running(studio) {
        studio.status = Notice::error(studio.locale.tr("act-stop-vm-resize"));
        return Task::none();
    }
    if studio.snapshots.busy || studio.snapshots.resizing {
        return Task::none();
    }
    let Some((img, disk)) = snapshot_paths(studio) else {
        studio.status = Notice::error(studio.locale.tr("act-no-engine-resize"));
        return Task::none();
    };
    let Load::Ready(list) = &studio.snapshots.list else {
        return Task::none();
    };
    let spec = studio.snapshots.resize_draft.clone();
    if let Err(error) =
        crate::disk::parse_resize_target(list.disk_virtual_bytes, &spec, &studio.locale.translator)
    {
        studio.status = Notice::error(error);
        return Task::none();
    }
    studio.snapshots.busy = true;
    studio.snapshots.resizing = true;
    studio.snapshots.resize_open = false;
    studio
        .toasts
        .busy(studio.locale.tr("act-resizing-disk"), None);
    let locale = studio.locale.active;
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                crate::disk::resize_disk(&img, &disk, &spec, locale)
            })
            .await
            {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(format!("resize task failed: {error}")),
            }
        },
        Message::ResizeFinished,
    )
}

/// Records that the guest APFS volume was expanded by hand: the marker
/// beside the disk goes away and the dashboard banner clears with it.
pub(super) fn on_mark_guest_expanded(studio: &mut Studio) -> Task<Message> {
    let disk = studio
        .portable_root
        .join("vms")
        .join(&studio.vm_name)
        .join("disk.qcow2");
    crate::disk::clear_pending_resize(&disk);
    studio.snapshots.pending_resize = None;
    let text = studio.locale.tr("act-resize-expanded-marked");
    studio.status = Notice::success(text.clone());
    studio.push_log(text);
    Task::none()
}

/// Compacts the stopped VM's disk on a worker thread.
pub(super) fn on_compact_disk(studio: &mut Studio) -> Task<Message> {
    if let Some(config) = &studio.vm_config
        && let Err(error) =
            crate::disk::ensure_image_disk(config, &studio.locale.tr("disk-raw-unsupported"))
    {
        studio.status = Notice::error(error);
        return Task::none();
    }
    if studio.suspend.info.is_some() {
        studio.status = Notice::error(studio.locale.tr("act-resume-first-compact"));
        return Task::none();
    }
    if vm_is_running(studio) {
        studio.status = Notice::error(studio.locale.tr("act-stop-vm-compact"));
        return Task::none();
    }
    if studio.snapshots.busy {
        return Task::none();
    }
    let Some((img, disk)) = snapshot_paths(studio) else {
        studio.status = Notice::error(studio.locale.tr("act-no-engine-compact"));
        return Task::none();
    };
    studio.snapshots.busy = true;
    studio.snapshots.compacting = true;
    studio
        .snapshots
        .compact_progress
        .store(0, Ordering::Relaxed);
    let progress = studio.snapshots.compact_progress.clone();
    let enable_extended_l2 = studio.snapshots.extended_l2;
    studio.toasts.busy(
        studio.locale.tr("act-compacting-disk"),
        Some(studio.locale.tr("act-compacting-desc")),
    );
    let locale = studio.locale.active;
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                crate::disk::compact_disk_with_l2(
                    &img,
                    &disk,
                    &progress,
                    enable_extended_l2,
                    locale,
                )
            })
            .await
            {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(format!("compaction task failed: {error}")),
            }
        },
        Message::CompactFinished,
    )
}
