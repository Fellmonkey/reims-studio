//! Disk snapshots, suspend/resume state and disk compaction for the VM.

use std::sync::atomic::Ordering;

use iced::Task;
use reims_engine_mgr::{Tool, tool};

use crate::snapshot::{SnapshotOp, list_snapshots, run_snapshot_op, validate_snapshot_name};
use crate::state::Load;
use crate::ui::theme::Notice;
use crate::{Message, Studio, selected, vm_is_running, vm_qmp_socket};

/// Resolves the bundled `qemu-img` and the VM disk for snapshot work.
fn snapshot_paths(studio: &Studio) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let engine_id = studio
        .installed_engine_id
        .clone()
        .or_else(|| selected(studio).map(|engine| engine.engine_id.clone()))?;
    let img = tool(&studio.portable_root, &engine_id, Tool::QemuImg);
    let disk = studio
        .portable_root
        .join("vms")
        .join(&studio.vm_name)
        .join("disk.qcow2");
    Some((img, disk))
}

/// Lists disk snapshots on a worker thread; also used for the boot-time load.
pub(crate) fn list_snapshots_task(studio: &mut Studio) -> Task<Message> {
    if studio.snapshots.busy || studio.snapshots.list.is_busy() {
        return Task::none();
    }
    studio.snapshots.list = Load::loading();
    let Some((img, disk)) = snapshot_paths(studio) else {
        let error = String::from("No engine selected for snapshots.");
        studio.snapshots.list = Load::Failed(error.clone());
        return Task::perform(async move { Err(error) }, Message::SnapshotsListed);
    };
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || list_snapshots(&img, &disk)).await {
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
    if studio.suspend.info.is_some() {
        studio.status =
            Notice::error("Resume or discard the suspend state before changing snapshots.");
        return Task::none();
    }
    if vm_is_running(studio) {
        studio.status = Notice::error("Stop the VM before changing snapshots.");
        return Task::none();
    }
    if studio.snapshots.busy {
        return Task::none();
    }
    let name = match validate_snapshot_name(&name) {
        Ok(name) => name,
        Err(error) => {
            studio.status = Notice::error(error);
            return Task::none();
        }
    };
    let Some((img, disk)) = snapshot_paths(studio) else {
        studio.status = Notice::error("No engine selected for snapshots.");
        return Task::none();
    };
    studio.snapshots.busy = true;
    studio.snapshots.confirm = None;
    studio.toasts.busy(op.working(), Some(name.clone()));
    let reply_name = name.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || run_snapshot_op(&img, &disk, op, &name)).await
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
        studio.status = Notice::error(
            "This engine build cannot suspend the guest: it does not advertise the vm-suspend capability.",
        );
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
            studio.status = Notice::error(format!(
                "Not enough free space to suspend: need about {} free, only {} available.",
                crate::ui::format::bytes(need),
                crate::ui::format::bytes(free)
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
        "Suspending VM",
        Some(String::from("Saving guest state to disk")),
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
    let Some(engine_id) = studio
        .installed_engine_id
        .clone()
        .or_else(|| selected(studio).map(|engine| engine.engine_id.clone()))
    else {
        studio.status = Notice::error("No engine selected to resume the VM.");
        return Task::none();
    };
    let job = crate::VmResumeJob {
        root: studio.portable_root.clone(),
        name: studio.vm_name.clone(),
        engine_id,
        expected: crate::suspend_expectation(studio),
        progress: studio.suspend.progress.clone(),
    };
    studio.suspend.busy = true;
    studio.suspend.progress.store(0, Ordering::Relaxed);
    studio.toasts.busy(
        "Resuming VM",
        Some(String::from("Restoring saved guest state")),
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
    match crate::suspend::remove_suspend_state(&dir) {
        Ok(()) => {
            studio.suspend.info = None;
            studio.vm.launch_error = None;
            studio.status = Notice::success("Suspend state discarded.");
            studio.push_log("suspend state discarded");
        }
        Err(error) => {
            studio.status = Notice::error(format!("Could not discard suspend state: {error}"));
            studio.push_log(format!("discard suspend failed: {error}"));
        }
    }
    Task::none()
}

/// Compacts the stopped VM's disk on a worker thread.
pub(super) fn on_compact_disk(studio: &mut Studio) -> Task<Message> {
    if studio.suspend.info.is_some() {
        studio.status =
            Notice::error("Resume or discard the suspend state before compacting the disk.");
        return Task::none();
    }
    if vm_is_running(studio) {
        studio.status = Notice::error("Stop the VM before compacting its disk.");
        return Task::none();
    }
    if studio.snapshots.busy {
        return Task::none();
    }
    let Some((img, disk)) = snapshot_paths(studio) else {
        studio.status = Notice::error("No engine selected for disk compaction.");
        return Task::none();
    };
    studio.snapshots.busy = true;
    studio.snapshots.compacting = true;
    studio
        .snapshots
        .compact_progress
        .store(0, Ordering::Relaxed);
    let progress = studio.snapshots.compact_progress.clone();
    studio.toasts.busy(
        "Compacting disk",
        Some(String::from("Rebuilding disk.qcow2 without deleted blocks")),
    );
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                crate::disk::compact_disk(&img, &disk, &progress)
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
