//! Machines-page tract: inventory scans and per-VM operations against
//! non-active VMs, parameterized by folder name.
//!
//! Everything here works off a scanned [`VmEntry`] and never touches the
//! studio's active-VM state: a start registers and launches the named VM
//! without marking it launched in the studio, a stop goes through the
//! named VM's own `reims-ctl` client, compaction and snapshots resolve
//! paths for the named disk, and deletion refuses the active VM outright
//! (the dashboard owns that lifecycle). Tool spawning stays behind the
//! existing allowlisted doors — `start_vm_sync`, `CtlClient`, `disk`,
//! `snapshot` and `qimg` — this module only sequences their calls on
//! blocking workers, exactly like the dashboard handlers do.

use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use iced::Task;
use reims_engine_mgr::{Tool, tool};

use super::snapshots::snapshot_paths_for;
use crate::actions::ctl::CtlClient;
use crate::i18n::{Translator, make_args, owned_arg, str_arg};
use crate::installer::prepare_installer_sync;
use crate::snapshot::{SnapshotOp, list_snapshots, run_snapshot_op, validate_snapshot_name};
use crate::state::{Load, VmCloneConfirm, VmOpKind, VmSnapshotConfirm};
use crate::ui::theme::Notice;
use crate::vm_inventory::{ActiveHint, VmEntry, VmStatus, load_disk_info, scan_with};
use crate::{InstallerKind, Message, Studio};

/// Entry for `name` from the last scan, cloned out of the list borrow.
fn entry_named(studio: &Studio, name: &str) -> Option<VmEntry> {
    studio
        .vms
        .list
        .ready()
        .and_then(|entries| entries.iter().find(|entry| entry.name == name).cloned())
}

/// Scans the inventory on a blocking worker; the active entry's status
/// comes from the studio hint, never from a second pidfile mechanism.
/// A scan already in flight absorbs the request.
pub(crate) fn scan_vms_task(studio: &mut Studio) -> Task<Message> {
    if studio.vms.list.is_busy() {
        return Task::none();
    }
    studio.vms.list = Load::loading();
    let root = studio.portable_root.clone();
    let active_name = studio.vm_name.clone();
    let hint = ActiveHint {
        launched: studio.vm.launched,
        suspended: studio.suspend.info.is_some(),
        uptime_secs: studio
            .vm
            .started_at
            .filter(|_| studio.vm.launched)
            .map(|started| started.elapsed().as_secs()),
    };
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let catalog_ids = crate::vm_inventory::catalog_engine_ids(&root);
                scan_with(&root, &active_name, &catalog_ids, Some(&hint), &|pid| {
                    reims_platform::qemu_process_is_alive(pid)
                })
            })
            .await
            .map_err(|error| format!("VM scan task failed: {error}"))
        },
        Message::VmsScanned,
    )
}

/// Loads one VM's `qemu-img info` on a worker, marking its cache loading.
fn load_images_task(studio: &mut Studio, entry: &VmEntry) -> Task<Message> {
    let name = entry.name.clone();
    studio.vms.images.insert(name.clone(), Load::loading());
    let root = studio.portable_root.clone();
    let entry = entry.clone();
    let locale = studio.locale.active;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || load_disk_info(&root, &entry, locale))
                .await
                .unwrap_or_else(|error| Err(format!("image info task failed: {error}")))
        },
        move |result| Message::VmImagesLoaded {
            name: name.clone(),
            result,
        },
    )
}

/// Lists one VM's snapshots on a worker, marking its cache loading.
fn load_snapshots_task(studio: &mut Studio, entry: &VmEntry) -> Task<Message> {
    let name = entry.name.clone();
    studio.vms.snapshots.insert(name.clone(), Load::loading());
    let root = studio.portable_root.clone();
    let locale = studio.locale.active;
    let Some(engine_id) = entry.engine.installed_id().map(str::to_owned) else {
        let error = String::from("engine bundle not installed");
        studio
            .vms
            .snapshots
            .insert(name.clone(), Load::Failed(error.clone()));
        return Task::perform(async move { Err(error) }, move |result| {
            Message::VmSnapshotsLoaded {
                name: name.clone(),
                result,
            }
        });
    };
    let (img, disk) = snapshot_paths_for(&root, &name, &engine_id);
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || list_snapshots(&img, &disk, locale))
                .await
                .unwrap_or_else(|error| {
                    Err(crate::error::AppError::Task(format!(
                        "snapshot list task failed: {error}"
                    )))
                })
                .map_err(|error| error.to_string())
        },
        move |result| Message::VmSnapshotsLoaded {
            name: name.clone(),
            result,
        },
    )
}

/// Whether the cached images still match the entry's current stamp.
fn images_stale(studio: &Studio, entry: &VmEntry) -> bool {
    let current = entry.image_stamp();
    match (current, studio.vms.image_stamps.get(&entry.name)) {
        (None, _) => false,
        (Some(current), Some(loaded)) => &current != loaded,
        (Some(_), None) => !matches!(
            studio.vms.images.get(&entry.name),
            Some(Load::Loading { .. })
        ),
    }
}

/// Refusal text when `entry` cannot be started, or `None` to proceed. The
/// guards read the entry alone: usable contract, installed engine, both
/// boot files present, and no attached-but-missing installer (registration
/// would otherwise pass a nonexistent path to `reims-ctl`).
fn start_block_reason(studio: &Studio, entry: &VmEntry) -> Option<String> {
    if entry.is_active {
        return Some(studio.locale.tr("vms-active-manage"));
    }
    match &entry.status {
        VmStatus::Running { .. } => {
            return Some(studio.locale.tr_args(
                "vms-already-running",
                &make_args([("name", str_arg(&entry.name))]),
            ));
        }
        VmStatus::Conflict => {
            return Some(
                studio
                    .locale
                    .tr_args("vms-conflict", &make_args([("name", str_arg(&entry.name))])),
            );
        }
        VmStatus::Suspended => return Some(studio.locale.tr("vms-suspended-hint")),
        VmStatus::Broken { .. } | VmStatus::Stopped => {}
    }
    let Some(config) = entry.usable_config() else {
        return Some(studio.locale.tr_args(
            "vms-start-broken",
            &make_args([
                ("name", str_arg(&entry.name)),
                (
                    "reason",
                    owned_arg(entry.broken_reason().unwrap_or_default()),
                ),
            ]),
        ));
    };
    if entry.engine.installed_id().is_none() {
        return Some(studio.locale.tr_args(
            "vms-start-needs-engine",
            &make_args([("name", str_arg(&entry.name))]),
        ));
    }
    if entry.images.system_disk.is_none() || entry.images.boot.is_none() {
        return Some(studio.locale.tr_args(
            "vms-start-missing-files",
            &make_args([("name", str_arg(&entry.name))]),
        ));
    }
    if config.installer_attached && entry.images.installer.is_none() {
        return Some(studio.locale.tr_args(
            "vms-start-blocked-installer",
            &make_args([("name", str_arg(&entry.name))]),
        ));
    }
    None
}

/// Marks `kind` running for `name` and hands back the installed engine id
/// the operation acts through; refuses (with a notice) when a block reason
/// already decided, or silently when the VM is already busy. Every caller's
/// block already refused an entry without an installed engine, so the
/// engine lookup here cannot come up empty on the proceed path.
fn begin_op(
    studio: &mut Studio,
    entry: &VmEntry,
    kind: VmOpKind,
    block: Option<String>,
) -> Option<String> {
    if let Some(reason) = block {
        studio.status = Notice::error(reason);
        return None;
    }
    if studio.vms.busy.contains_key(&entry.name) {
        return None;
    }
    let engine_id = entry.engine.installed_id()?.to_owned();
    studio.vms.busy.insert(entry.name.clone(), kind);
    Some(engine_id)
}

/// The installed engine id of an entry owner, or the refusal text.
fn installed_engine_or_refuse(studio: &Studio, entry: &VmEntry) -> Result<String, String> {
    entry
        .engine
        .installed_id()
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            studio.locale.tr_args(
                "vms-start-needs-engine",
                &make_args([("name", str_arg(&entry.name))]),
            )
        })
}

/// Refusal when a disk-mutating op meets a running/conflicting/suspended
/// VM, using the same sentences as the dashboard's own guards.
fn disk_op_block(studio: &Studio, entry: &VmEntry, verb: &str) -> Option<String> {
    match &entry.status {
        VmStatus::Running { .. } => Some(studio.locale.tr(match verb {
            "compact" => "act-stop-vm-compact",
            "snapshot" => "act-stop-vm-snapshots",
            _ => "act-stop-vm-resize",
        })),
        VmStatus::Conflict => Some(
            studio
                .locale
                .tr_args("vms-conflict", &make_args([("name", str_arg(&entry.name))])),
        ),
        VmStatus::Suspended => Some(studio.locale.tr(match verb {
            "compact" => "act-resume-first-compact",
            "snapshot" => "act-resume-first-snapshots",
            _ => "act-resume-first-resize",
        })),
        VmStatus::Broken { .. } | VmStatus::Stopped => None,
    }
}

/// Machines-page messages.
pub(super) fn on_vms(studio: &mut Studio, message: Message) -> Task<Message> {
    match message {
        Message::RefreshVms => scan_vms_task(studio),
        Message::VmsScanned(result) => on_vms_scanned(studio, result),
        Message::VmListStart(name) => on_start(studio, name),
        Message::VmListStop(name) => on_stop(studio, name),
        Message::VmListCompact(name) => on_compact(studio, name),
        Message::VmListPrepareInstaller(name) => on_prepare_installer(studio, name),
        Message::VmOpFinished { name, kind, result } => on_op_finished(studio, name, kind, result),
        Message::VmListAskDelete(name) => on_ask_delete(studio, name),
        Message::VmListCancelDelete => {
            studio.vms.confirm_delete = None;
            Task::none()
        }
        Message::VmListConfirmDelete => match studio.vms.confirm_delete.clone() {
            Some(name) => on_confirm_delete(studio, name),
            None => Task::none(),
        },
        Message::VmListAskClone(name) => on_ask_clone(studio, name),
        Message::VmListCloneDraft(draft) => {
            if let Some(confirm) = &mut studio.vms.clone {
                confirm.draft = draft;
            }
            Task::none()
        }
        Message::VmListConfirmClone => on_confirm_clone(studio),
        Message::VmListCancelClone => {
            studio.vms.clone = None;
            Task::none()
        }
        Message::VmListDeleted { name, result } => on_deleted(studio, name, result),
        Message::VmListSnapshotOp { name, op, tag } => on_snapshot_op(studio, name, op, tag),
        Message::VmListAskSnapshotConfirm { name, op, tag } => {
            studio.vms.snapshot_confirm = Some(VmSnapshotConfirm {
                vm_name: name,
                op,
                tag,
            });
            Task::none()
        }
        Message::VmListCancelSnapshotConfirm => {
            studio.vms.snapshot_confirm = None;
            Task::none()
        }
        Message::VmSnapshotsLoaded { name, result } => {
            match result {
                Ok(mut list) => {
                    list.snapshots.reverse();
                    studio.vms.snapshots.insert(name, Load::Ready(list));
                }
                Err(error) => {
                    studio.vms.snapshots.insert(name, Load::Failed(error));
                }
            }
            Task::none()
        }
        Message::ToggleVmImages(name) => toggle_images(studio, name),
        Message::ToggleVmSettings(name) => {
            if !studio.vms.settings_expanded.remove(&name) {
                studio.vms.settings_expanded.insert(name);
            }
            Task::none()
        }
        Message::VmImagesLoaded { name, result } => on_images_loaded(studio, name, result),
        Message::ToggleVmOverflow(name) => {
            studio.vms.overflow = if studio.vms.overflow.as_deref() == Some(name.as_str()) {
                None
            } else {
                Some(name)
            };
            Task::none()
        }
        _ => Task::none(),
    }
}

/// Applies a finished scan: prunes per-VM caches to surviving names, then
/// reloads lazily-loaded details for expanded cards whose stamp moved
/// (and the active VM's images on entering the page).
fn on_vms_scanned(studio: &mut Studio, result: Result<Vec<VmEntry>, String>) -> Task<Message> {
    let entries = match result {
        Ok(entries) => entries,
        Err(error) => {
            let text = studio.locale.tr_error("vms-scan-failed", error);
            studio.vms.list = Load::Failed(text.clone());
            studio.status = Notice::error(text);
            return Task::none();
        }
    };
    let present: std::collections::BTreeSet<String> =
        entries.iter().map(|entry| entry.name.clone()).collect();
    studio.vms.expanded.retain(|name| present.contains(name));
    studio
        .vms
        .settings_expanded
        .retain(|name| present.contains(name));
    studio.vms.images.retain(|name, _| present.contains(name));
    studio
        .vms
        .image_stamps
        .retain(|name, _| present.contains(name));
    studio
        .vms
        .snapshots
        .retain(|name, _| present.contains(name));
    if let Some(name) = &studio.vms.confirm_delete
        && !present.contains(name)
    {
        studio.vms.confirm_delete = None;
    }
    if let Some(confirm) = &studio.vms.clone
        && !present.contains(&confirm.source)
    {
        studio.vms.clone = None;
    }
    if studio
        .vms
        .snapshot_confirm
        .as_ref()
        .is_some_and(|confirm| !present.contains(&confirm.vm_name))
    {
        studio.vms.snapshot_confirm = None;
    }
    if studio
        .vms
        .overflow
        .as_ref()
        .is_some_and(|name| !present.contains(name))
    {
        studio.vms.overflow = None;
    }
    let expanded: Vec<VmEntry> = entries
        .iter()
        .filter(|entry| studio.vms.expanded.contains(&entry.name))
        .cloned()
        .collect();
    studio.vms.list = Load::Ready(entries);
    let mut tasks: Vec<Task<Message>> = Vec::new();
    for entry in &expanded {
        if images_stale(studio, entry) {
            tasks.push(load_images_task(studio, entry));
        }
        if !studio.vms.snapshots.contains_key(&entry.name) {
            tasks.push(load_snapshots_task(studio, entry));
        }
    }
    // Entering the page loads the active VM's disk info once, like the
    // dashboard loads its snapshot list on entry.
    if studio.stage == crate::Page::Vms
        && let Some(entries) = studio.vms.list.ready()
        && let Some(active) = entries.iter().find(|entry| entry.is_active)
        && images_stale(studio, active)
    {
        tasks.push(load_images_task(studio, &active.clone()));
    }
    Task::batch(tasks)
}

/// Registers and starts one non-active VM from its scanned entry. The
/// studio's own launched state is untouched either way; the completion
/// handler only refreshes the inventory row.
fn on_start(studio: &mut Studio, name: String) -> Task<Message> {
    let Some(entry) = entry_named(studio, &name) else {
        studio.status = Notice::error(
            studio
                .locale
                .tr_args("vms-not-found", &make_args([("name", str_arg(&name))])),
        );
        return Task::none();
    };
    let block = start_block_reason(studio, &entry);
    let Some(engine_id) = begin_op(studio, &entry, VmOpKind::Start, block) else {
        return Task::none();
    };
    let job = crate::vm_start_job_for_entry(
        &studio.portable_root,
        &name,
        &engine_id,
        &studio.gpu.select.clone(),
    );
    let reply_name = name.clone();
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || crate::start_vm_sync(&job))
                .await
                .map(|result| result.map(|_| String::new()))
                .unwrap_or_else(|error| Err(format!("VM start task failed: {error}")))
        },
        move |result| Message::VmOpFinished {
            name: reply_name.clone(),
            kind: VmOpKind::Start,
            result,
        },
    )
}

/// Gracefully stops one running non-active VM through its own engine's
/// `reims-ctl` client.
fn on_stop(studio: &mut Studio, name: String) -> Task<Message> {
    let Some(entry) = entry_named(studio, &name) else {
        studio.status = Notice::error(
            studio
                .locale
                .tr_args("vms-not-found", &make_args([("name", str_arg(&name))])),
        );
        return Task::none();
    };
    let block = if entry.is_active {
        Some(studio.locale.tr("vms-active-manage"))
    } else if !entry.status.is_running() {
        Some(
            studio
                .locale
                .tr_args("vms-not-running", &make_args([("name", str_arg(&name))])),
        )
    } else {
        installed_engine_or_refuse(studio, &entry).err()
    };
    let Some(engine_id) = begin_op(studio, &entry, VmOpKind::Stop, block) else {
        return Task::none();
    };
    let client = CtlClient::at(studio.portable_root.clone(), engine_id);
    let reply_name = name.clone();
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || client.stop(&reply_name))
                .await
                .map(|result| result.map_err(|error| error.to_string()))
                .unwrap_or_else(|error| Err(format!("VM stop task failed: {error}")))
        },
        move |result| Message::VmOpFinished {
            name: name.clone(),
            kind: VmOpKind::Stop,
            result,
        },
    )
}

/// Compacts one stopped VM's disk, generalizing the dashboard compaction
/// by folder name with its own progress slot.
fn on_compact(studio: &mut Studio, name: String) -> Task<Message> {
    let Some(entry) = entry_named(studio, &name) else {
        studio.status = Notice::error(
            studio
                .locale
                .tr_args("vms-not-found", &make_args([("name", str_arg(&name))])),
        );
        return Task::none();
    };
    if entry.is_active {
        studio.status = Notice::error(studio.locale.tr("vms-active-manage"));
        return Task::none();
    }
    let block = disk_op_block(studio, &entry, "compact")
        .or_else(|| installed_engine_or_refuse(studio, &entry).err());
    let Some(engine_id) = begin_op(studio, &entry, VmOpKind::Compact, block) else {
        return Task::none();
    };
    let (img, disk) = snapshot_paths_for(&studio.portable_root, &name, &engine_id);
    let progress = Arc::new(AtomicU64::new(0));
    studio.vms.progress.insert(name.clone(), progress.clone());
    let locale = studio.locale.active;
    let reply_name = name.clone();
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                crate::disk::compact_disk(&img, &disk, &progress, locale).map(|compacted| {
                    Translator::new(locale).format_args(
                        "act-compacted-status",
                        Some(&make_args([
                            (
                                "reclaimed",
                                owned_arg(crate::ui::format::bytes(compacted.reclaimed_bytes)),
                            ),
                            (
                                "before",
                                owned_arg(crate::ui::format::bytes(compacted.before_bytes)),
                            ),
                            (
                                "after",
                                owned_arg(crate::ui::format::bytes(compacted.after_bytes)),
                            ),
                        ])),
                    )
                })
            })
            .await
            .map(|result| result.map_err(|error| error.to_string()))
            .unwrap_or_else(|error| Err(format!("compaction task failed: {error}")))
        },
        move |result| Message::VmOpFinished {
            name: reply_name.clone(),
            kind: VmOpKind::Compact,
            result,
        },
    )
}

/// Prepares the installer image of one stopped VM through the parameterized
/// installer job, resolving tools from the VM's own engine.
fn on_prepare_installer(studio: &mut Studio, name: String) -> Task<Message> {
    let Some(entry) = entry_named(studio, &name) else {
        studio.status = Notice::error(
            studio
                .locale
                .tr_args("vms-not-found", &make_args([("name", str_arg(&name))])),
        );
        return Task::none();
    };
    if entry.is_active {
        studio.status = Notice::error(studio.locale.tr("vms-active-manage"));
        return Task::none();
    }
    let block = disk_op_block(studio, &entry, "snapshot")
        .or_else(|| installed_engine_or_refuse(studio, &entry).err());
    let Some(engine_id) = begin_op(studio, &entry, VmOpKind::PrepareInstaller, block) else {
        return Task::none();
    };
    let root = studio.portable_root.clone();
    let util = tool(&root, &engine_id, Tool::ReimsUtil);
    let img = tool(&root, &engine_id, Tool::QemuImg);
    let vm_dir = root.join("vms").join(&name);
    let installers = root.join("installers");
    let version = crate::installer::installer_version(&studio.form.macos_version);
    let full_version = studio.form.macos_version.clone();
    let locale = studio.locale.active;
    let done = Arc::new(AtomicU64::new(0));
    let total = Arc::new(AtomicU64::new(0));
    let reply_name = name.clone();
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let tr = Translator::new(locale);
                prepare_installer_sync(crate::installer::InstallerJob {
                    util: &util,
                    img: &img,
                    kind: InstallerKind::Online,
                    version: &version,
                    full_version: &full_version,
                    custom: "",
                    installers: &installers,
                    vm_dir: &vm_dir,
                    done: &done,
                    total: &total,
                    tr: &tr,
                })
            })
            .await
            .unwrap_or_else(|error| Err(format!("installer task failed: {error}")))
            .map(|()| String::new())
        },
        move |result| Message::VmOpFinished {
            name: reply_name.clone(),
            kind: VmOpKind::PrepareInstaller,
            result,
        },
    )
}

/// Applies a finished per-VM operation: clears its busy/progress slots,
/// reports the outcome, invalidates the details the operation rewrote,
/// and rescans so the card shows the new status.
fn on_op_finished(
    studio: &mut Studio,
    name: String,
    kind: VmOpKind,
    result: Result<String, String>,
) -> Task<Message> {
    studio.vms.busy.remove(&name);
    studio.vms.progress.remove(&name);
    match result {
        Ok(summary) => {
            let text = match kind {
                VmOpKind::Start => studio
                    .locale
                    .tr_args("vms-started", &make_args([("name", str_arg(&name))])),
                VmOpKind::Stop => studio
                    .locale
                    .tr_args("vms-stopped", &make_args([("name", str_arg(&name))])),
                VmOpKind::PrepareInstaller => studio.locale.tr_args(
                    "vms-installer-prepared",
                    &make_args([("name", str_arg(&name))]),
                ),
                VmOpKind::Compact
                | VmOpKind::SnapshotCreate
                | VmOpKind::SnapshotRestore
                | VmOpKind::SnapshotDelete
                | VmOpKind::Clone
                | VmOpKind::Delete => summary,
            };
            studio.status = Notice::success(text.clone());
            studio.push_log(text);
            if matches!(
                kind,
                VmOpKind::Compact | VmOpKind::SnapshotRestore | VmOpKind::PrepareInstaller
            ) {
                // The disk (or its installer) changed: drop the cached
                // info so the next expand (or the rescan's expanded
                // reload) reads it fresh.
                studio.vms.images.remove(&name);
                studio.vms.image_stamps.remove(&name);
            }
            if matches!(
                kind,
                VmOpKind::SnapshotCreate | VmOpKind::SnapshotRestore | VmOpKind::SnapshotDelete
            ) {
                studio.vms.snapshots.remove(&name);
            }
        }
        Err(error) => {
            let text = format!("{name}: {error}");
            studio.status = Notice::error(text.clone());
            studio.push_log(text);
        }
    }
    scan_vms_task(studio)
}

/// Asks to confirm deleting one non-active VM. The active VM is refused
/// here (Phase 1): its deletion stays on the dashboard.
fn on_ask_delete(studio: &mut Studio, name: String) -> Task<Message> {
    let Some(entry) = entry_named(studio, &name) else {
        studio.status = Notice::error(
            studio
                .locale
                .tr_args("vms-not-found", &make_args([("name", str_arg(&name))])),
        );
        return Task::none();
    };
    if entry.is_active {
        studio.status = Notice::error(studio.locale.tr("vms-active-manage"));
        return Task::none();
    }
    if studio.vms.busy.contains_key(&name) {
        return Task::none();
    }
    match &entry.status {
        VmStatus::Running { .. } | VmStatus::Conflict | VmStatus::Suspended => {
            studio.status = Notice::error(studio.locale.tr("act-stop-vm-delete"));
            return Task::none();
        }
        VmStatus::Broken { .. } | VmStatus::Stopped => {}
    }
    studio.vms.overflow = None;
    studio.vms.confirm_delete = Some(name);
    Task::none()
}

/// Deletes the confirmed VM: registration removal through its installed
/// engine when it has one, manual folder cleanup always.
fn on_confirm_delete(studio: &mut Studio, name: String) -> Task<Message> {
    let Some(entry) = entry_named(studio, &name) else {
        studio.vms.confirm_delete = None;
        return Task::none();
    };
    if entry.is_active || studio.vms.busy.contains_key(&name) {
        studio.vms.confirm_delete = None;
        return Task::none();
    }
    match &entry.status {
        VmStatus::Running { .. } | VmStatus::Conflict | VmStatus::Suspended => {
            studio.vms.confirm_delete = None;
            studio.status = Notice::error(studio.locale.tr("act-stop-vm-delete"));
            return Task::none();
        }
        VmStatus::Broken { .. } | VmStatus::Stopped => {}
    }
    studio.vms.confirm_delete = None;
    studio.vms.busy.insert(name.clone(), VmOpKind::Delete);
    let engine = entry.engine.installed_id().map(str::to_owned);
    let root = studio.portable_root.clone();
    let reply_name = name.clone();
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                crate::delete_vm_sync(&root, &reply_name, engine.as_deref(), false)
            })
            .await
            .map(|result| result.map_err(|error| error.to_string()))
            .unwrap_or_else(|error| Err(format!("delete task failed: {error}")))
        },
        move |result| Message::VmListDeleted {
            name: name.clone(),
            result,
        },
    )
}

/// Asks for the clone new name: arms the dialog with the default clone
/// name when the VM is stopped, usable, has a disk and an installed engine,
/// and carries no attached installer. Unlike deletion the active VM may be
/// cloned from here (the clone is a new folder; the source is never
/// touched), as the card's overflow menu offers it on both cards.
fn on_ask_clone(studio: &mut Studio, name: String) -> Task<Message> {
    let Some(entry) = entry_named(studio, &name) else {
        studio.status = Notice::error(
            studio
                .locale
                .tr_args("vms-not-found", &make_args([("name", str_arg(&name))])),
        );
        return Task::none();
    };
    if studio.vms.busy.contains_key(&name) {
        return Task::none();
    }
    let block = match &entry.status {
        VmStatus::Running { .. } => Some(studio.locale.tr_args(
            "vms-already-running",
            &make_args([("name", str_arg(&name))]),
        )),
        VmStatus::Conflict => Some(
            studio
                .locale
                .tr_args("vms-conflict", &make_args([("name", str_arg(&name))])),
        ),
        VmStatus::Suspended => Some(studio.locale.tr("vms-suspended-hint")),
        VmStatus::Broken { .. } | VmStatus::Stopped => None,
    };
    if let Some(block) = block {
        studio.status = Notice::error(block);
        return Task::none();
    }
    let Some(config) = entry.usable_config() else {
        studio.status = Notice::error(studio.locale.tr_args(
            "vms-start-broken",
            &make_args([
                ("name", str_arg(&name)),
                (
                    "reason",
                    owned_arg(entry.broken_reason().unwrap_or_default()),
                ),
            ]),
        ));
        return Task::none();
    };
    if config.installer_attached {
        studio.status = Notice::error(studio.locale.tr("vms-clone-installer"));
        return Task::none();
    }
    if entry.images.system_disk.is_none() {
        studio.status = Notice::error(studio.locale.tr_args(
            "vms-start-missing-files",
            &make_args([("name", str_arg(&name))]),
        ));
        return Task::none();
    }
    if let Err(reason) = installed_engine_or_refuse(studio, &entry) {
        studio.status = Notice::error(reason);
        return Task::none();
    }
    let taken: Vec<String> = studio
        .vms
        .list
        .ready()
        .map(|entries| entries.iter().map(|entry| entry.name.clone()).collect())
        .unwrap_or_default();
    let draft = crate::vm_clone::default_clone_name(&name, &taken);
    studio.vms.overflow = None;
    studio.vms.clone = Some(VmCloneConfirm {
        source: name,
        draft,
    });
    Task::none()
}

/// Clones the confirmed VM under the drafted name on a blocking worker;
/// the finish lands as a `VmOpFinished` of kind Clone (keyed by the
/// source, whose busy slot the work holds), and its rescan surfaces the
/// new card.
fn on_confirm_clone(studio: &mut Studio) -> Task<Message> {
    let Some(confirm) = studio.vms.clone.take() else {
        return Task::none();
    };
    let draft = confirm.draft.trim().to_owned();
    if draft.is_empty()
        || draft.eq_ignore_ascii_case(&confirm.source)
        || !reims_core::contracts::is_safe_name(&draft)
    {
        // The dialog disables its confirm button in exactly these states;
        // restore it rather than lose the typed draft on a stray confirm.
        studio.vms.clone = Some(confirm);
        return Task::none();
    }
    if studio.vms.busy.contains_key(&confirm.source) {
        studio.vms.clone = Some(confirm);
        return Task::none();
    }
    let source = confirm.source.clone();
    studio.vms.busy.insert(source.clone(), VmOpKind::Clone);
    let root = studio.portable_root.clone();
    let gpu_select = studio.gpu.select.clone();
    let locale = studio.locale.active;
    let reply_name = source.clone();
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || {
                crate::clone_vm_sync(&root, &source, Some(&draft), &gpu_select, locale)
            })
            .await
            {
                Ok(Ok(outcome)) => Ok(Translator::new(locale).format_args(
                    "vms-cloned",
                    Some(&make_args([
                        ("name", str_arg(&outcome.name)),
                        ("source", str_arg(&outcome.source)),
                    ])),
                )),
                Ok(Err(error)) => Err(error.to_string()),
                Err(error) => Err(format!("clone task failed: {error}")),
            }
        },
        move |result| Message::VmOpFinished {
            name: reply_name.clone(),
            kind: VmOpKind::Clone,
            result,
        },
    )
}

/// Applies a finished deletion: drops every per-VM cache entry and
/// rescans. Deleting through this page can never name the active VM (the
/// ask/confirm guards refused it), so no studio run state resets here.
fn on_deleted(
    studio: &mut Studio,
    name: String,
    result: Result<crate::VmDeleteOutcome, String>,
) -> Task<Message> {
    studio.vms.busy.remove(&name);
    studio.vms.progress.remove(&name);
    studio.vms.confirm_delete = None;
    studio.vms.expanded.remove(&name);
    studio.vms.images.remove(&name);
    studio.vms.image_stamps.remove(&name);
    studio.vms.snapshots.remove(&name);
    if studio.vms.overflow.as_deref() == Some(name.as_str()) {
        studio.vms.overflow = None;
    }
    match result {
        Ok(_) => {
            let text = studio
                .locale
                .tr_args("vms-deleted", &make_args([("name", str_arg(&name))]));
            studio.status = Notice::success(text.clone());
            studio.push_log(text);
        }
        Err(error) => {
            let text = format!("{name}: {error}");
            studio.status = Notice::error(text.clone());
            studio.push_log(text);
        }
    }
    scan_vms_task(studio)
}

/// Runs one snapshot operation against a non-active VM's disk.
fn on_snapshot_op(studio: &mut Studio, name: String, op: SnapshotOp, tag: String) -> Task<Message> {
    let Some(entry) = entry_named(studio, &name) else {
        studio.status = Notice::error(
            studio
                .locale
                .tr_args("vms-not-found", &make_args([("name", str_arg(&name))])),
        );
        return Task::none();
    };
    if entry.is_active {
        studio.status = Notice::error(studio.locale.tr("vms-active-manage"));
        return Task::none();
    }
    let block = disk_op_block(studio, &entry, "snapshot")
        .or_else(|| installed_engine_or_refuse(studio, &entry).err());
    let kind = match op {
        SnapshotOp::Create => VmOpKind::SnapshotCreate,
        SnapshotOp::Restore => VmOpKind::SnapshotRestore,
        SnapshotOp::Delete => VmOpKind::SnapshotDelete,
    };
    let Some(engine_id) = begin_op(studio, &entry, kind, block) else {
        return Task::none();
    };
    let tag = if op == SnapshotOp::Create && tag.trim().is_empty() {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        format!("studio-{secs}")
    } else {
        tag
    };
    let tag = match validate_snapshot_name(&tag, &studio.locale.translator) {
        Ok(tag) => tag,
        Err(error) => {
            studio.vms.busy.remove(&name);
            studio.status = Notice::error(error);
            return Task::none();
        }
    };
    studio.vms.snapshot_confirm = None;
    let (img, disk) = snapshot_paths_for(&studio.portable_root, &name, &engine_id);
    let locale = studio.locale.active;
    let reply_name = name.clone();
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || run_snapshot_op(&img, &disk, op, &tag, locale))
                .await
                .map(|result| result.map_err(|error| error.to_string()))
                .unwrap_or_else(|error| Err(format!("snapshot task failed: {error}")))
        },
        move |result| Message::VmOpFinished {
            name: reply_name.clone(),
            kind,
            result,
        },
    )
}

/// Expands or collapses one Images section; expanding lazily loads the
/// disk info (when its stamp moved) and the snapshot list (when absent).
fn toggle_images(studio: &mut Studio, name: String) -> Task<Message> {
    if studio.vms.expanded.remove(&name) {
        return Task::none();
    }
    let Some(entry) = entry_named(studio, &name) else {
        return Task::none();
    };
    studio.vms.expanded.insert(name.clone());
    let mut tasks: Vec<Task<Message>> = Vec::new();
    if images_stale(studio, &entry)
        || (!studio.vms.images.contains_key(&name)
            && matches!(studio.vms.images.get(&name), None | Some(Load::Failed(_))))
    {
        tasks.push(load_images_task(studio, &entry));
    }
    if !studio.vms.snapshots.contains_key(&name)
        || matches!(studio.vms.snapshots.get(&name), Some(Load::Failed(_)))
    {
        tasks.push(load_snapshots_task(studio, &entry));
    }
    Task::batch(tasks)
}

/// Stores a finished images load and its stamp; an uninstalled engine
/// lands as a failed load the card renders as metadata-only.
fn on_images_loaded(
    studio: &mut Studio,
    name: String,
    result: Result<crate::qimg::Qcow2Info, String>,
) -> Task<Message> {
    match result {
        Ok(info) => {
            if let Load::Ready(entries) = &mut studio.vms.list
                && let Some(entry) = entries.iter_mut().find(|entry| entry.name == name)
            {
                entry.disk_info = Some(info.clone());
                if let Some(stamp) = entry.image_stamp() {
                    studio.vms.image_stamps.insert(name.clone(), stamp);
                }
            }
            studio.vms.images.insert(name, Load::Ready(info));
        }
        Err(error) => {
            studio.vms.images.insert(name, Load::Failed(error));
        }
    }
    Task::none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Load;
    use reims_core::prelude::VmConfig;
    use std::path::Path;

    /// Two VM folders on a temp root: the studio's active VM and one other,
    /// each with a config, a disk and a registration folder, then a scan
    /// loaded into the studio exactly as `VmsScanned` would store it.
    fn studio_with_two_vms(root: &Path) -> Studio {
        let mut studio = crate::test_support::boot_with_root(root);
        for name in [studio.vm_name.clone(), String::from("other-vm")] {
            let vm_dir = root.join("vms").join(&name);
            std::fs::create_dir_all(&vm_dir).expect("vm dir");
            let config = VmConfig::new(&name);
            std::fs::write(
                vm_dir.join("vm.toml"),
                toml::to_string(&config).expect("serialize"),
            )
            .expect("vm.toml");
            std::fs::write(vm_dir.join("disk.qcow2"), b"disk-bytes").expect("disk");
            std::fs::write(vm_dir.join("OpenCore.qcow2"), b"oc").expect("opencore");
            let ctl_dir = crate::actions::ctl::ctl_vm_dir(root, &name);
            std::fs::create_dir_all(&ctl_dir).expect("ctl dir");
            std::fs::write(ctl_dir.join("vm.toml"), "name = \"x\"\n").expect("ctl vm.toml");
        }
        let entries = crate::vm_inventory::scan_with(root, &studio.vm_name, &[], None, &|_| false);
        studio.vms.list = Load::Ready(entries);
        studio
    }

    #[test]
    fn ask_delete_refuses_the_active_vm_and_arms_for_others() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = studio_with_two_vms(directory.path());
        let active = studio.vm_name.clone();

        let _ = crate::update(&mut studio, Message::VmListAskDelete(active.clone()));
        assert!(
            studio.vms.confirm_delete.is_none(),
            "active VM delete refused"
        );
        assert!(
            studio.status.text.contains("Dashboard"),
            "refusal names the dashboard: {}",
            studio.status.text
        );

        let _ = crate::update(
            &mut studio,
            Message::VmListAskDelete(String::from("other-vm")),
        );
        assert_eq!(studio.vms.confirm_delete.as_deref(), Some("other-vm"));

        let _ = crate::update(&mut studio, Message::VmListCancelDelete);
        assert!(studio.vms.confirm_delete.is_none());
    }

    /// The confirm path arms the worker (busy + cleared confirmation); the
    /// worker body itself is `delete_vm_sync`, covered by its own tests —
    /// here the thin end-to-end check runs that body for the armed name and
    /// proves the neighbour VM stays byte-for-byte intact.
    /// Makes `other-vm` cloneable in the two-VM fixture: installer detached
    /// and an installed engine recorded, then rescans into the studio.
    fn make_cloneable(studio: &mut Studio, root: &Path) {
        let vm_dir = root.join("vms/other-vm");
        let mut config = VmConfig::new("other-vm");
        config.installer_attached = false;
        std::fs::write(
            vm_dir.join("vm.toml"),
            toml::to_string(&config).expect("serialize"),
        )
        .expect("vm.toml");
        let engine = root.join("engines/test-engine");
        std::fs::create_dir_all(&engine).expect("engine dir");
        let mut manifest = reims_testkit::manifest();
        manifest.engine_id = String::from("test-engine");
        std::fs::write(
            engine.join("manifest.json"),
            serde_json::to_string(&manifest).expect("manifest json"),
        )
        .expect("manifest");
        std::fs::write(vm_dir.join("engine.id"), "test-engine").expect("engine.id");
        let entries = crate::vm_inventory::scan_with(root, &studio.vm_name, &[], None, &|_| false);
        studio.vms.list = Load::Ready(entries);
    }

    #[test]
    fn ask_clone_arms_the_dialog_draft_edits_and_confirm_arms_the_worker() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let mut studio = studio_with_two_vms(root);
        make_cloneable(&mut studio, root);

        let _ = crate::update(
            &mut studio,
            Message::VmListAskClone(String::from("other-vm")),
        );
        let confirm = studio.vms.clone.as_ref().expect("clone dialog armed");
        assert_eq!(confirm.source, "other-vm");
        assert_eq!(confirm.draft, "other-vm-clone", "default name seeded");

        let _ = crate::update(
            &mut studio,
            Message::VmListCloneDraft(String::from("my-copy")),
        );
        assert_eq!(studio.vms.clone.as_ref().expect("dialog").draft, "my-copy");

        let _task = crate::update(&mut studio, Message::VmListConfirmClone);
        assert_eq!(
            studio.vms.busy.get("other-vm"),
            Some(&crate::state::VmOpKind::Clone)
        );
        assert!(studio.vms.clone.is_none(), "dialog cleared on confirm");

        // Cancel dismisses without arming anything.
        let _ = crate::update(
            &mut studio,
            Message::VmListAskClone(String::from("other-vm")),
        );
        // Busy now: ask is absorbed, so clear busy first to re-arm.
        studio.vms.busy.remove("other-vm");
        let _ = crate::update(
            &mut studio,
            Message::VmListAskClone(String::from("other-vm")),
        );
        assert!(studio.vms.clone.is_some());
        let _ = crate::update(&mut studio, Message::VmListCancelClone);
        assert!(studio.vms.clone.is_none());
    }

    #[test]
    fn ask_clone_refuses_an_attached_installer() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let mut studio = studio_with_two_vms(root);
        // The fixture config attaches the installer by default.
        let _ = crate::update(
            &mut studio,
            Message::VmListAskClone(String::from("other-vm")),
        );
        assert!(
            studio.vms.clone.is_none(),
            "no dialog for an attached installer"
        );
        assert!(
            studio.status.text.contains("installer"),
            "refusal names the installer: {}",
            studio.status.text
        );
    }

    #[test]
    fn confirm_delete_arms_and_the_worker_body_removes_only_the_target() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let mut studio = studio_with_two_vms(root);
        let active = studio.vm_name.clone();
        let neighbour_disk = root.join("vms").join(&active).join("disk.qcow2");
        let neighbour_bytes = std::fs::read(&neighbour_disk).expect("neighbour disk");

        let _ = crate::update(
            &mut studio,
            Message::VmListAskDelete(String::from("other-vm")),
        );
        let _task = crate::update(&mut studio, Message::VmListConfirmDelete);
        assert_eq!(
            studio.vms.busy.get("other-vm"),
            Some(&crate::state::VmOpKind::Delete)
        );
        assert!(studio.vms.confirm_delete.is_none());

        // The exact worker body the spawned task runs for the armed name.
        let outcome = crate::delete_vm_sync(root, "other-vm", None, false).expect("worker body");
        assert!(outcome.vm_dir_removed && outcome.registration_removed);
        assert!(!root.join("vms").join("other-vm").exists());
        assert!(!crate::actions::ctl::ctl_vm_dir(root, "other-vm").exists());
        assert_eq!(
            std::fs::read(&neighbour_disk).expect("neighbour disk"),
            neighbour_bytes,
            "neighbour VM untouched byte-for-byte"
        );
    }

    #[test]
    fn start_is_blocked_when_the_attached_installer_is_missing() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let mut studio = studio_with_two_vms(root);
        // The fixture config attaches the installer by default and no
        // installer.img was written; also give the VM an installed engine
        // so the installer guard is the one that fires.
        let engine = root.join("engines").join("test-engine");
        std::fs::create_dir_all(&engine).expect("engine dir");
        let mut manifest = reims_testkit::manifest();
        manifest.engine_id = String::from("test-engine");
        std::fs::write(
            engine.join("manifest.json"),
            serde_json::to_string(&manifest).expect("manifest json"),
        )
        .expect("manifest");
        std::fs::write(
            root.join("vms").join("other-vm").join("engine.id"),
            "test-engine",
        )
        .expect("engine.id");
        let entries = crate::vm_inventory::scan_with(root, &studio.vm_name, &[], None, &|_| false);
        studio.vms.list = Load::Ready(entries);

        let _ = crate::update(&mut studio, Message::VmListStart(String::from("other-vm")));
        assert!(
            studio.status.text.contains("installer.img"),
            "notice names the missing installer: {}",
            studio.status.text
        );
        assert!(!studio.vms.busy.contains_key("other-vm"), "no job spawned");
    }

    #[test]
    fn toggle_images_expands_once_and_collapses() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = studio_with_two_vms(directory.path());
        let _ = crate::update(
            &mut studio,
            Message::ToggleVmImages(String::from("other-vm")),
        );
        assert!(studio.vms.expanded.contains("other-vm"));
        assert!(
            studio.vms.images.contains_key("other-vm"),
            "lazy load armed"
        );
        assert!(
            studio.vms.snapshots.contains_key("other-vm"),
            "snapshot load armed"
        );
        let _ = crate::update(
            &mut studio,
            Message::ToggleVmImages(String::from("other-vm")),
        );
        assert!(!studio.vms.expanded.contains("other-vm"));
    }

    #[test]
    fn toggle_vm_settings_expands_once_and_collapses() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = studio_with_two_vms(directory.path());
        let active = studio.vm_name.clone();
        let _ = crate::update(&mut studio, Message::ToggleVmSettings(active.clone()));
        assert!(studio.vms.settings_expanded.contains(&active));
        let _ = crate::update(&mut studio, Message::ToggleVmSettings(active.clone()));
        assert!(!studio.vms.settings_expanded.contains(&active));
    }
}
