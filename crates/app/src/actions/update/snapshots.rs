//! Disk snapshots, suspend/resume state and disk compaction for the VM.

use std::sync::atomic::Ordering;

use iced::Task;
use reims_engine_mgr::{Tool, tool};

use crate::snapshot::{SnapshotOp, list_snapshots, run_snapshot_op_in, validate_snapshot_name};
use crate::state::Load;
use crate::ui::theme::{Notice, Tone};
use crate::{Message, Studio, vm_is_running, vm_qmp_socket};

/// Resolves the bundled `qemu-img` and one VM's disk for snapshot work.
pub(super) fn snapshot_paths_for(
    root: &std::path::Path,
    name: &str,
    engine_id: &str,
) -> (std::path::PathBuf, std::path::PathBuf) {
    let img = tool(root, engine_id, Tool::QemuImg);
    let disk = crate::load_vm_config(root, name).map_or_else(
        || root.join("vms").join(name).join("disk.qcow2"),
        |config| crate::vm_paths::disk_path(root, name, &config),
    );
    (img, disk)
}

/// Resolves the bundled `qemu-img` and the active VM's disk for snapshot
/// work; the Machines page resolves other VMs through
/// [`snapshot_paths_for`] instead.
fn snapshot_paths(studio: &Studio) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let engine_id = studio.engine_id()?;
    Some(snapshot_paths_for(
        &studio.portable_root,
        &studio.vm.name,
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
    let root = studio.portable_root.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                run_snapshot_op_in(&root, &img, &disk, op, &name, locale)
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
    if studio.stream.is_active_for(&studio.vm.name) {
        studio.status = Notice::key(Tone::Error, "act-stream-suspend-refused");
        studio.push_log(studio.locale.tr("act-stream-suspend-refused"));
        return Task::none();
    }
    if !studio.suspend.supported {
        studio.status = Notice::error(studio.locale.tr("act-suspend-unsupported"));
        return Task::none();
    }
    let dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &studio.vm.name);
    let ram_bytes = studio
        .form
        .ram
        .trim()
        .parse::<u64>()
        .unwrap_or(0)
        .saturating_mul(1024 * 1024);
    let need = ram_bytes.saturating_add(1024 * 1024 * 1024);
    let expected = crate::suspend_expectation(studio);
    let socket = vm_qmp_socket(studio);
    studio.suspend.busy = true;
    studio.suspend.progress.store(0, Ordering::Relaxed);
    let progress = studio.suspend.progress.clone();
    let locale = studio.locale.active;
    studio.toasts.busy(
        studio.locale.tr("act-suspending-vm"),
        Some(studio.locale.tr("act-saving-guest-state")),
    );
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                // The free-space check runs here, on the worker, with the
                // suspend itself: it locks the process-wide metrics mutex
                // and may enumerate disks, which must never happen on the
                // UI thread. A refusal travels back as the task's error.
                if let Some(free) = reims_platform::free_bytes_at(&dir)
                    && free < need
                {
                    return Err(suspend_space_refusal(free, need, locale));
                }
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

/// The localized refusal when the VM folder's volume cannot hold the
/// suspend image. Rendered on the worker that ran the free-space check,
/// so the UI thread never touches the metrics mutex or the disk list.
fn suspend_space_refusal(free: u64, need: u64, locale: crate::i18n::Locale) -> String {
    crate::i18n::Translator::new(locale).format_args(
        "act-suspend-space",
        Some(&crate::i18n::make_args([
            (
                "need",
                crate::i18n::owned_arg(crate::ui::format::bytes(need)),
            ),
            (
                "free",
                crate::i18n::owned_arg(crate::ui::format::bytes(free)),
            ),
        ])),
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
        name: studio.vm.name.clone(),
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

/// Deletes a suspended VM's saved state without resuming it, on a worker.
///
/// The flow (QMP mutex wait, migration dial, query-migrate/status,
/// reconnect and quit) can take tens of seconds, so it never runs on the
/// update thread: the worker posts its answer back through a `Tick`, and
/// [`tick_discard_suspend`] applies it.
pub(super) fn on_discard_suspend(studio: &mut Studio) -> Task<Message> {
    if studio.vm.launched || studio.suspend.busy {
        return Task::none();
    }
    let dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &studio.vm.name);
    let socket = vm_qmp_socket(studio);
    let vm_name = studio.vm.name.clone();
    studio.suspend.busy = true;
    Task::perform(
        async move {
            let result = tokio::task::spawn_blocking(move || {
                crate::suspend::discard_suspend_state(&socket, &dir)
            })
            .await
            .unwrap_or_else(|error| Err(format!("discard task failed: {error}")));
            *crate::qmp::lock_unpoisoned(&DISCARD_ANSWER) = Some((vm_name, result));
            Message::Tick
        },
        std::convert::identity,
    )
}

/// Answer of the off-thread suspend discard, posted back with a `Tick`:
/// the tick phase [`tick_discard_suspend`] applies it to the studio. A
/// static mailbox is where the answer travels without a new `Message`
/// variant, and the tick runs every frame anyway.
static DISCARD_ANSWER: std::sync::Mutex<Option<(String, Result<(), String>)>> =
    std::sync::Mutex::new(None);

/// Applies a finished discard answer, from the tick: clears the busy gate
/// and reports the outcome. The saved-state fields are only cleared for the
/// VM the discard actually ran for (the user may have switched VMs while it
/// was in flight).
pub(super) fn tick_discard_suspend(studio: &mut Studio) {
    let Some((vm_name, result)) = crate::qmp::lock_unpoisoned(&DISCARD_ANSWER).take() else {
        return;
    };
    apply_discard_outcome(studio, &vm_name, result);
}

/// One discard outcome applied to `studio` (see [`tick_discard_suspend`]).
fn apply_discard_outcome(studio: &mut Studio, vm_name: &str, result: Result<(), String>) {
    studio.suspend.busy = false;
    match result {
        Ok(()) => {
            if vm_name == studio.vm.name {
                studio.suspend.info = None;
                studio.vm.launch_error = None;
            }
            studio.status = Notice::success(studio.locale.tr("act-suspend-discarded"));
            studio.push_log(studio.locale.tr("act-suspend-discarded-log"));
        }
        Err(error) => {
            studio.status =
                Notice::error(studio.locale.tr_error("act-discard-failed", error.clone()));
            studio.push_log(studio.locale.tr_error("act-discard-failed-log", error));
        }
    }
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
    let root = studio.portable_root.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                crate::disk::resize_disk_in(&root, &img, &disk, &spec, locale)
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
    let disk = crate::read_vm_config(&studio.portable_root, &studio.vm.name)
        .ok()
        .or_else(|| studio.vm_config.clone())
        .map_or_else(
            || {
                studio
                    .portable_root
                    .join("vms")
                    .join(&studio.vm.name)
                    .join("disk.qcow2")
            },
            |config| crate::vm_paths::disk_path(&studio.portable_root, &studio.vm.name, &config),
        );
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
    let options = crate::disk::CompactOptions {
        extended_l2: studio.snapshots.extended_l2,
        compress: studio.snapshots.compress,
    };
    studio.toasts.busy(
        studio.locale.tr("act-compacting-disk"),
        Some(studio.locale.tr("act-compacting-desc")),
    );
    let locale = studio.locale.active;
    let root = studio.portable_root.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                crate::disk::compact_disk_with_options_in(
                    &root, &img, &disk, &progress, options, locale,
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

#[cfg(test)]
mod tests {
    use super::{apply_discard_outcome, suspend_space_refusal};
    use crate::Message;

    #[test]
    fn compact_finished_mentions_zstd_compression_in_status_and_log() {
        let (_directory, mut studio) = crate::test_support::test_studio();
        let _ = crate::update(
            &mut studio,
            Message::CompactFinished(Ok(crate::disk::CompactResult {
                before_bytes: 100,
                after_bytes: 40,
                reclaimed_bytes: 60,
                extended_l2_enabled: false,
                compressed: true,
            })),
        );
        let text = studio.status.resolve(&studio.locale.translator);
        assert!(text.contains("zstd compressed"), "{text}");
        assert!(!studio.snapshots.busy && !studio.snapshots.compacting);
    }

    #[test]
    fn compress_toggle_is_per_run_and_not_written_to_vm_toml() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        let vm = studio.vm.name.clone();
        let dir = directory.path().join("vms").join(&vm);
        std::fs::create_dir_all(&dir).expect("vm dir");
        let config = reims_core::prelude::VmConfig::new(vm.clone());
        crate::fsutil::write_toml(&dir.join("vm.toml"), &config).expect("vm.toml");
        let _ = crate::update(&mut studio, Message::ToggleCompactCompress(true));
        assert!(studio.snapshots.compress);
        let saved: reims_core::prelude::VmConfig =
            reims_core::contracts::load_toml(&dir.join("vm.toml")).expect("vm.toml");
        assert_eq!(
            serde_json::to_value(&saved).expect("json"),
            serde_json::to_value(&config).expect("json"),
            "the per-run compress checkbox must not touch vm.toml"
        );
        let _ = crate::update(&mut studio, Message::ToggleCompactCompress(false));
        assert!(!studio.snapshots.compress);
    }

    /// The space refusal is rendered where the check runs (a worker) and
    /// names both sides the user needs: what the suspend needs and what
    /// the VM folder's volume has free.
    #[test]
    fn suspend_space_refusal_names_need_and_free() {
        let need = 8 * 1024 * 1024 * 1024_u64;
        let free = 3 * 1024 * 1024 * 1024_u64;
        let text = suspend_space_refusal(free, need, crate::i18n::Locale::ENGLISH);
        assert!(
            text.contains(&crate::ui::format::bytes(need)),
            "the refusal names the needed bytes: {text}"
        );
        assert!(
            text.contains(&crate::ui::format::bytes(free)),
            "the refusal names the free bytes: {text}"
        );
    }

    /// A discard answer clears the busy gate and the saved-state fields for
    /// the VM it ran for; a late answer for another VM (the user switched
    /// while it was in flight) must not clear this VM's saved state.
    #[test]
    fn a_discard_answer_clears_the_suspend_state_only_for_its_own_vm() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        let own_vm = studio.vm.name.clone();
        studio.suspend.info = Some(crate::test_support::suspended_info(&studio));
        studio.suspend.busy = true;

        apply_discard_outcome(&mut studio, &own_vm, Ok(()));
        assert!(!studio.suspend.busy, "the busy gate is cleared");
        assert!(studio.suspend.info.is_none(), "the saved state is gone");

        studio.suspend.info = Some(crate::test_support::suspended_info(&studio));
        studio.suspend.busy = true;
        apply_discard_outcome(&mut studio, "another-vm", Ok(()));
        assert!(!studio.suspend.busy);
        assert!(
            studio.suspend.info.is_some(),
            "another VM's discard must not clear this VM's saved state"
        );
    }
}
