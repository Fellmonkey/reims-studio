//! App job orchestration: refresh/list, launch, raise, uninstall and the
//! asynchronous wait plumbing over the bridge's `AppsJobService`.
//!
//! Every job is enqueued synchronously on the UI thread (the service call
//! only validates and queues) and waited for on a background task. Results
//! come back as [`Message::AppsJobDone`] and are applied to the per-VM
//! registry, icon cache and Apps UI state here.

use std::collections::BTreeMap;
use std::time::Instant;

use iced::Task;
use reims_guest_bridge::{AppErrorCode, AppOp, AppsChannel, AppsJobService};
use reims_stream::session_sm::SessionStatus;
use reims_stream::types::WindowSnapshot;
use serde_json::Value;

use crate::apps_registry::{self, AppsRegistry, StagedInstall};
use crate::bridge::apps::{AppsClientError, AppsJobClient, AppsJobReceipt};
use crate::i18n::make_args;
use crate::state::{AppJobView, DeferredWait, Load, PendingJob, PendingJobKind, RunningApp};
use crate::ui::theme::{Notice, NoticeText, Tone};
use crate::{Kind, Message, Stage, Studio};

use super::problem::{
    AppProblem, announce_key, clear_active_job, report_problem, report_refresh_error,
};

/// Current host wall-clock time in Unix milliseconds.
pub(super) fn now_ms() -> u64 {
    crate::bridge::windows::now_unix_ms()
}

/// Whether the VM has a live (Connected or Paused) in-process Stream session.
pub(super) fn session_live(studio: &Studio, vm: &str) -> bool {
    studio.stream.is_active_for(vm)
        && matches!(
            crate::stream_session::status_for(studio, vm).status,
            SessionStatus::Connected | SessionStatus::Paused
        )
}

/// Loads the registry for `vm` into the visible Apps state (tiles, icons).
pub(super) fn apply_registry_to_ui(studio: &mut Studio, vm: &str, registry: &AppsRegistry) {
    let root = studio.portable_root.clone();
    studio.apps.list = Load::Ready(registry.tiles());
    apps_registry::refresh_handles(&root, vm, &registry.apps, &mut studio.apps.icons);
}

fn apply_list_to_registry(
    root: &std::path::Path,
    vm: &str,
    value: &Value,
    now: u64,
) -> Result<(AppsRegistry, apps_registry::RefreshSummary), String> {
    let mut registry = AppsRegistry::load(root, vm);
    let summary = registry.apply_list_result(root, vm, value, now)?;
    Ok((registry, summary))
}

/// Resumes an idle/user-paused Stream session so queued app jobs run.
pub(super) fn wake_if_paused(studio: &mut Studio, vm: &str) {
    let status = crate::stream_session::status_for(studio, vm);
    if status.active
        && matches!(status.status, SessionStatus::Paused)
        && let Err(error) = crate::stream_session::resume(studio, vm)
    {
        studio.push_log(format!("apps: {vm}: could not wake the paused VM: {error}"));
    }
}

/// Submits one app job on `vm` and returns its token plus the wait task.
pub(super) fn submit_job(
    studio: &mut Studio,
    vm: &str,
    channel: AppsChannel,
    op: AppOp,
    args: Value,
    kind: PendingJobKind,
) -> Result<(u64, Task<Message>), Box<AppProblem>> {
    wake_if_paused(studio, vm);
    let service = if vm == studio.vm.name {
        crate::bridge::sessions::active_apps_jobs(studio)
    } else {
        crate::bridge::sessions::apps_jobs(studio, vm)
    };
    let service = service.ok_or_else(|| {
        Box::new(AppProblem::local_failed(
            "Failed",
            "apps-error-failed",
            String::from("the guest app service for this VM is not connected"),
        ))
    })?;
    let client = AppsJobClient::new(service.clone());
    let receipt = client
        .submit(channel, op, args)
        .map_err(|error| Box::new(AppProblem::from_client(&error)))?;
    let token = studio.apps.next_token();
    studio.apps.pending.insert(
        token,
        PendingJob {
            vm: vm.to_owned(),
            kind,
        },
    );
    Ok((token, spawn_wait(service, receipt, token, vm.to_owned())))
}

/// Spawns the asynchronous wait for one receipt.
pub(super) fn spawn_wait(
    service: AppsJobService,
    receipt: AppsJobReceipt,
    token: u64,
    vm: String,
) -> Task<Message> {
    let client = AppsJobClient::new(service);
    let timeout = receipt.wait_timeout();
    Task::perform(
        async move {
            let outcome = client.wait(&receipt, timeout).await;
            Message::AppsJobDone { token, vm, outcome }
        },
        |message| message,
    )
}

/// Fresh list request that follows `icons_truncated` with per-bundle icon
/// requests (chunks of at most 48 bundles) before returning the merged value.
async fn wait_list_with_icons(
    client: &AppsJobClient,
    receipt: &AppsJobReceipt,
) -> Result<Value, AppsClientError> {
    let mut result = client.wait(receipt, receipt.wait_timeout()).await?;
    for _ in 0..8 {
        let truncated = result
            .get("icons_truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !truncated {
            break;
        }
        let Some(apps) = result.get("apps").and_then(Value::as_array) else {
            break;
        };
        let have: Vec<String> = result
            .get("icons")
            .and_then(Value::as_array)
            .map(|icons| {
                icons
                    .iter()
                    .filter_map(|icon| icon.get("bundle").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let missing: Vec<String> = apps
            .iter()
            .filter_map(|app| app.get("bundle").and_then(Value::as_str))
            .filter(|bundle| !bundle.is_empty() && !have.iter().any(|known| known == bundle))
            .take(48)
            .map(str::to_owned)
            .collect();
        if missing.is_empty() {
            break;
        }
        let args = crate::bridge::apps::list_apps_args(true, Some(256), Some(48), Some(missing));
        let Ok(follow) = client
            .submit_and_wait(AppsChannel::User, AppOp::ListApps, args)
            .await
        else {
            // The main list already succeeded; remaining icons are best effort.
            break;
        };
        if let Some(new_icons) = follow.get("icons").and_then(Value::as_array).cloned()
            && let Some(icons) = result.get_mut("icons").and_then(Value::as_array_mut)
        {
            for icon in new_icons {
                let bundle = icon.get("bundle").and_then(Value::as_str);
                if let Some(bundle) = bundle
                    && !icons.iter().any(|existing| {
                        existing.get("bundle").and_then(Value::as_str) == Some(bundle)
                    })
                {
                    icons.push(icon);
                }
            }
        }
        let still_truncated = follow
            .get("icons_truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Some(object) = result.as_object_mut() {
            object.insert("icons_truncated".into(), Value::Bool(still_truncated));
        }
    }
    Ok(result)
}

/// Starts a `list_apps` refresh for `vm`; `announce` shows the success toast.
pub(super) fn start_refresh(studio: &mut Studio, vm: &str, announce: bool) -> Task<Message> {
    let service = match crate::bridge::sessions::apps_jobs(studio, vm) {
        Some(service) => service,
        None => {
            let problem = AppProblem::local_failed(
                "Failed",
                "apps-error-failed",
                String::from("the guest app service for this VM is not connected"),
            );
            if vm == studio.vm.name {
                report_refresh_error(studio, vm, &problem);
            }
            return Task::none();
        }
    };
    let client = AppsJobClient::new(service);
    let receipt = match client.submit(
        AppsChannel::User,
        AppOp::ListApps,
        crate::bridge::apps::list_apps_args(true, Some(256), Some(48), None),
    ) {
        Ok(receipt) => receipt,
        Err(error) => {
            let problem = AppProblem::from_client(&error);
            if vm == studio.vm.name {
                report_refresh_error(studio, vm, &problem);
            }
            return Task::none();
        }
    };
    if vm == studio.vm.name {
        if !matches!(studio.apps.list, Load::Ready(_)) {
            studio.apps.list = Load::loading();
        }
        studio.apps.clear_banner();
    }
    let token = studio.apps.next_token();
    studio.apps.pending.insert(
        token,
        PendingJob {
            vm: vm.to_owned(),
            kind: PendingJobKind::Refresh { announce },
        },
    );
    if vm == studio.vm.name {
        studio.apps.active_job = Some(AppJobView {
            id: token,
            op: String::from("list_apps"),
            label: studio.locale.tr("apps-refresh"),
            bundle: None,
            started: Instant::now(),
        });
    }
    let vm_owned = vm.to_owned();
    Task::perform(
        async move {
            let outcome = wait_list_with_icons(&client, &receipt).await;
            Message::AppsJobDone {
                token,
                vm: vm_owned,
                outcome,
            }
        },
        |message| message,
    )
}

/// Handles the Refresh button.
pub(super) fn on_refresh(studio: &mut Studio) -> Task<Message> {
    let vm = studio.vm.name.clone();
    if studio.apps.active_job.is_some() {
        studio.status = Notice::key(Tone::Warning, "apps-install-busy");
        return Task::none();
    }
    if !session_live(studio, &vm) {
        let status = crate::stream_session::status_for(studio, &vm);
        let key = if matches!(status.status, SessionStatus::Paused) {
            "apps-gate-paused-note"
        } else {
            "apps-gate-vm-stopped-body"
        };
        studio.status = Notice::key(Tone::Warning, key);
        return Task::none();
    }
    wake_if_paused(studio, &vm);
    start_refresh(studio, &vm, true)
}

fn tile_info(studio: &Studio, bundle: &str) -> Option<(String, String)> {
    studio
        .apps
        .list
        .ready()
        .and_then(|tiles| tiles.iter().find(|tile| tile.bundle == bundle))
        .map(|tile| (tile.bundle.clone(), tile.name.clone()))
}

/// Opens an app from the library tile.
pub(super) fn on_open(studio: &mut Studio, bundle: String) -> Task<Message> {
    let vm = studio.vm.name.clone();
    let Some((bundle, name)) = tile_info(studio, &bundle) else {
        let problem = AppProblem::local_failed(
            "NotFound",
            "apps-error-not-found",
            String::from("app not found in the library"),
        );
        report_problem(studio, &vm, &problem, None, true);
        return Task::none();
    };
    if bundle.is_empty() {
        let problem = AppProblem::local_failed(
            "InvalidPath",
            "apps-error-invalid-path",
            String::from("app has no bundle identifier"),
        );
        report_problem(studio, &vm, &problem, Some((bundle, name)), true);
        return Task::none();
    }
    let kind = PendingJobKind::Launch {
        bundle: Some(bundle.clone()),
        name: name.clone(),
        target: bundle.clone(),
        notify_launch: false,
    };
    match submit_job(
        studio,
        &vm,
        AppsChannel::User,
        AppOp::Launch,
        crate::bridge::apps::launch_bundle_args(&bundle),
        kind,
    ) {
        Ok(_) => Task::none(),
        Err(problem) => {
            report_problem(studio, &vm, &problem, Some((bundle, name)), true);
            Task::none()
        }
    }
}

/// Raises the window of a running app via `raise_window`.
pub(super) fn on_show(studio: &mut Studio, bundle: String) -> Task<Message> {
    let vm = studio.vm.name.clone();
    let Some((bundle, name)) = tile_info(studio, &bundle) else {
        return Task::none();
    };
    let Some(running) = studio.apps.running.get(&bundle).copied() else {
        let problem = AppProblem::local_failed(
            "NotFound",
            "apps-error-not-found",
            String::from("app is not running in the guest"),
        );
        report_problem(studio, &vm, &problem, Some((bundle, name)), true);
        return Task::none();
    };
    if running.pid <= 0 {
        let problem = AppProblem::local_failed(
            "Failed",
            "apps-error-failed",
            String::from("running app has no process id"),
        );
        report_problem(studio, &vm, &problem, Some((bundle, name)), true);
        return Task::none();
    }
    let args = crate::bridge::apps::raise_window_args(running.pid, running.window_id);
    let kind = PendingJobKind::Raise {
        bundle: bundle.clone(),
        name: name.clone(),
    };
    match submit_job(
        studio,
        &vm,
        AppsChannel::User,
        AppOp::RaiseWindow,
        args,
        kind,
    ) {
        Ok(_) => Task::none(),
        Err(problem) => {
            report_problem(studio, &vm, &problem, Some((bundle, name)), true);
            Task::none()
        }
    }
}

/// Opens the uninstall confirmation for one managed app.
pub(super) fn on_ask_uninstall(studio: &mut Studio, bundle: String) -> Task<Message> {
    let vm = studio.vm.name.clone();
    let registry = AppsRegistry::load(&studio.portable_root, &vm);
    if registry.managed(&bundle).is_none() {
        let problem =
            AppProblem::local_failed("NotManaged", "apps-error-not-managed", String::new());
        let tile = tile_info(studio, &bundle);
        report_problem(studio, &vm, &problem, tile, true);
        return Task::none();
    }
    studio.apps.confirm_uninstall = Some(bundle);
    Task::none()
}

/// Confirms and submits the uninstall job.
pub(super) fn on_uninstall_confirm(studio: &mut Studio, bundle: String) -> Task<Message> {
    studio.apps.confirm_uninstall = None;
    let vm = studio.vm.name.clone();
    let tile = tile_info(studio, &bundle);
    let name = tile
        .as_ref()
        .map(|(_, name)| name.clone())
        .unwrap_or_else(|| bundle.clone());
    if studio.apps.active_job.is_some() {
        studio.status = Notice::key(Tone::Warning, "apps-install-busy");
        return Task::none();
    }
    let registry = AppsRegistry::load(&studio.portable_root, &vm);
    let Some(record) = registry.managed(&bundle) else {
        let problem =
            AppProblem::local_failed("NotManaged", "apps-error-not-managed", String::new());
        report_problem(studio, &vm, &problem, tile, true);
        return Task::none();
    };
    if !apps_registry::valid_guest_install_path(&record.path) {
        let problem =
            AppProblem::local_failed("InvalidPath", "apps-error-invalid-path", String::new());
        report_problem(studio, &vm, &problem, tile, true);
        return Task::none();
    }
    let kind = PendingJobKind::Uninstall {
        bundle: bundle.clone(),
        name: name.clone(),
        external: false,
    };
    match submit_job(
        studio,
        &vm,
        AppsChannel::User,
        AppOp::Uninstall,
        crate::bridge::apps::uninstall_args(&bundle),
        kind,
    ) {
        Ok((token, task)) => {
            studio.apps.clear_banner();
            studio.apps.active_job = Some(AppJobView {
                id: token,
                op: String::from("uninstall"),
                label: studio.locale.tr_args(
                    "apps-tile-removing-name",
                    &make_args([("name", crate::i18n::str_arg(&name))]),
                ),
                bundle: Some(bundle),
                started: Instant::now(),
            });
            announce_key(
                studio,
                &vm,
                "apps-toast-uninstall-started",
                "app",
                name,
                Tone::Info,
                Kind::Default,
            );
            task
        }
        Err(problem) => {
            report_problem(studio, &vm, &problem, tile, true);
            Task::none()
        }
    }
}

/// Starts an uninstall requested from outside the Apps page (pipe/CLI).
/// Validates the managed registry entry and submits the guest job; errors
/// are returned as a localized message for the pipe reply.
pub(crate) fn start_uninstall_external(
    studio: &mut Studio,
    vm: &str,
    bundle: &str,
) -> Result<Task<Message>, String> {
    let registry = AppsRegistry::load(&studio.portable_root, vm);
    let Some(record) = registry.managed(bundle) else {
        return Err(format!(
            "app {bundle} is not installed through Reims Studio in VM {vm}"
        ));
    };
    let name = record.name.clone();
    if !apps_registry::valid_guest_install_path(&record.path) {
        return Err(format!("app {bundle} has no valid installed path"));
    }
    let pending_busy = studio.apps.pending.values().any(|job| {
        job.vm == vm
            && matches!(
                job.kind,
                PendingJobKind::Install { .. }
                    | PendingJobKind::Uninstall { .. }
                    | PendingJobKind::Refresh { .. }
            )
    });
    if (vm == studio.vm.name && studio.apps.active_job.is_some()) || pending_busy {
        return Err(String::from("another app job is running"));
    }
    let kind = PendingJobKind::Uninstall {
        bundle: bundle.to_owned(),
        name: name.clone(),
        external: true,
    };
    let (token, task) = submit_job(
        studio,
        vm,
        AppsChannel::User,
        AppOp::Uninstall,
        crate::bridge::apps::uninstall_args(bundle),
        kind,
    )
    .map_err(|problem| problem.localized(&studio.locale.translator))?;
    if vm == studio.vm.name {
        studio.apps.clear_banner();
        studio.apps.active_job = Some(AppJobView {
            id: token,
            op: String::from("uninstall"),
            label: studio.locale.tr_args(
                "apps-tile-removing-name",
                &make_args([("name", crate::i18n::str_arg(&name))]),
            ),
            bundle: Some(bundle.to_owned()),
            started: Instant::now(),
        });
    }
    announce_key(
        studio,
        vm,
        "apps-toast-uninstall-started",
        "app",
        name,
        Tone::Info,
        Kind::Default,
    );
    Ok(task)
}

/// Spawns the off-thread cleanup that removes an owned shortcut after its
/// app was uninstalled.
pub(crate) fn retire_shortcut_task(root: std::path::PathBuf, bundle: String) -> Task<Message> {
    Task::perform(
        async move {
            let result = tokio::task::spawn_blocking(move || {
                crate::app_integration::remove_shortcut_for_uninstalled(&root, &bundle)
            })
            .await
            .unwrap_or_else(|error| Err(format!("shortcut cleanup task failed: {error}")));
            Message::AppsShortcutRetired { result }
        },
        |message| message,
    )
}

/// Enqueues a `launch` job for the `--launch-app` hook without blocking; the
/// wait task is spawned on the next tick (the hook returns no iced task).
///
/// # Errors
///
/// Returns a short failure detail when the target or service refuses the job.
pub(crate) fn enqueue_launch_target(
    studio: &mut Studio,
    vm: &str,
    raw_target: &str,
) -> Result<(), String> {
    let target = crate::launch_app::flow::parse_target(raw_target)
        .map_err(|reason| format!("InvalidTarget: {reason}"))?;
    let service = crate::bridge::sessions::apps_jobs(studio, vm).ok_or_else(|| {
        String::from("Failed: the guest app service for this VM is not connected")
    })?;
    wake_if_paused(studio, vm);
    let client = AppsJobClient::new(service.clone());
    let receipt = match &target {
        crate::launch_app::flow::LaunchTarget::BundleId(bundle) => client
            .submit_launch_bundle(bundle)
            .map_err(|error| enqueue_detail(&error))?,
        crate::launch_app::flow::LaunchTarget::AppPath(path) => client
            .submit_launch_path(path)
            .map_err(|error| enqueue_detail(&error))?,
    };
    let token = studio.apps.next_token();
    let bundle = match &target {
        crate::launch_app::flow::LaunchTarget::BundleId(bundle) => Some(bundle.clone()),
        crate::launch_app::flow::LaunchTarget::AppPath(_) => None,
    };
    studio.apps.pending.insert(
        token,
        PendingJob {
            vm: vm.to_owned(),
            kind: PendingJobKind::Launch {
                bundle,
                name: raw_target.to_owned(),
                target: raw_target.to_owned(),
                notify_launch: true,
            },
        },
    );
    studio.apps.deferred_waits.push(DeferredWait {
        token,
        vm: vm.to_owned(),
        receipt,
        service,
    });
    Ok(())
}

fn enqueue_detail(error: &AppsClientError) -> String {
    match error {
        AppsClientError::Busy => String::from("Busy"),
        AppsClientError::Unsupported(op) => format!("Unsupported: {op}"),
        AppsClientError::InvalidArgs(reason) => format!("InvalidArgs: {reason}"),
        AppsClientError::Timeout => String::from("Timeout"),
        AppsClientError::UnknownJob => String::from("UnknownJob"),
        AppsClientError::Guest { code, .. } => code.as_str().to_owned(),
    }
}

/// Derives running apps and window ids from the latest `/windows` snapshot.
pub(crate) fn derive_running(snapshot: &WindowSnapshot) -> BTreeMap<String, RunningApp> {
    let mut running: BTreeMap<String, RunningApp> = BTreeMap::new();
    for window in &snapshot.windows {
        if window.bundle.is_empty() || window.layer < 0 {
            continue;
        }
        let entry = running
            .entry(window.bundle.clone())
            .or_insert_with(|| RunningApp {
                pid: window.pid,
                windows: 0,
                minimized: true,
                window_id: None,
            });
        entry.windows = entry.windows.saturating_add(1);
        if !window.minimized {
            entry.minimized = false;
        }
        let preferred = window.on_screen && !window.minimized;
        if entry.window_id.is_none() && preferred {
            entry.window_id = Some(window.id);
            entry.pid = window.pid;
        } else if entry.window_id.is_none() && window.id != 0 {
            entry.window_id = Some(window.id);
        }
    }
    running
}

/// Syncs `apps.running` from the active VM's bridge `/windows` feed.
fn sync_running(studio: &mut Studio) {
    let vm = studio.vm.name.clone();
    let running = crate::bridge::sessions::windows_feed(studio, &vm)
        .and_then(|feed| feed.latest())
        .map(|snapshot| derive_running(&snapshot))
        .unwrap_or_default();
    if studio.apps.running != running {
        studio.apps.running = running;
    }
}

/// Per-tick Apps phase: load the registry for the active VM, sync running
/// apps from the window feed, spawn deferred waits and auto-sync the list
/// once the Stream session is live on the Apps page.
pub(crate) fn tick_apps(studio: &mut Studio) -> Task<Message> {
    let vm = studio.vm.name.clone();
    studio.apps.reset_for_vm(&vm);
    if studio.stage == Stage::Apps {
        if !studio.apps.page_open {
            studio.apps.page_open = true;
            studio.apps.auto_synced_vm = None;
        }
    } else {
        studio.apps.page_open = false;
    }
    if matches!(studio.apps.list, Load::Idle) {
        let registry = AppsRegistry::load(&studio.portable_root, &vm);
        if !registry.apps.is_empty() {
            apply_registry_to_ui(studio, &vm, &registry);
        }
    }
    sync_running(studio);
    let mut tasks: Vec<Task<Message>> = Vec::new();
    for wait in std::mem::take(&mut studio.apps.deferred_waits) {
        tasks.push(spawn_wait(wait.service, wait.receipt, wait.token, wait.vm));
    }
    let root = studio.portable_root.clone();
    for install in std::mem::take(&mut studio.apps.deferred_installs) {
        tasks.push(super::install::staging_task(
            root.clone(),
            install.vm,
            install.token,
            install.selection.path,
        ));
    }
    let live = session_live(studio, &vm);
    if !live && studio.apps.auto_synced_vm.as_deref() == Some(vm.as_str()) {
        studio.apps.auto_synced_vm = None;
    }
    let should_auto_sync = studio.stage == Stage::Apps
        && studio.apps.auto_synced_vm.as_deref() != Some(vm.as_str())
        && matches!(studio.apps.list, Load::Idle | Load::Ready(_))
        && studio.apps.active_job.is_none()
        && live;
    if should_auto_sync {
        studio.apps.auto_synced_vm = Some(vm.clone());
        tasks.push(start_refresh(studio, &vm, false));
    }
    Task::batch(tasks)
}

/// Handles a completed app job (`Message::AppsJobDone`).
pub(super) fn on_job_done(
    studio: &mut Studio,
    token: u64,
    vm: String,
    outcome: Result<Value, AppsClientError>,
) -> Task<Message> {
    let Some(pending) = studio.apps.pending.remove(&token) else {
        return Task::none();
    };
    if pending.vm != vm {
        return Task::none();
    }
    let active_vm = studio.vm.name == vm;
    let root = studio.portable_root.clone();
    let now = now_ms();
    match pending.kind {
        PendingJobKind::Refresh { announce } => {
            if active_vm {
                clear_active_job(&mut studio.apps, token);
            }
            match outcome {
                Ok(value) => match apply_list_to_registry(&root, &vm, &value, now) {
                    Ok((registry, _summary)) => {
                        if active_vm {
                            apply_registry_to_ui(studio, &vm, &registry);
                            studio.apps.last_refresh_ms = Some(now);
                            studio.apps.clear_banner();
                            if announce {
                                let notice = NoticeText::key("apps-toast-refreshed");
                                studio.status = Notice::localized(Tone::Success, notice.clone());
                                studio.toasts.push_notice(notice, None, Kind::Success);
                            }
                            studio.push_log(format!(
                                "apps: {vm}: listed {} app(s)",
                                registry.apps.len()
                            ));
                        }
                    }
                    Err(error) => {
                        let problem =
                            AppProblem::local_failed("Failed", "apps-error-failed", error);
                        if active_vm {
                            report_refresh_error(studio, &vm, &problem);
                        }
                    }
                },
                Err(error) => {
                    let problem = AppProblem::from_client(&error);
                    if active_vm {
                        report_refresh_error(studio, &vm, &problem);
                    } else {
                        studio.push_log(format!(
                            "apps: {vm}: refresh failed: {}",
                            problem.localized(&studio.locale.translator)
                        ));
                    }
                }
            }
            Task::none()
        }
        PendingJobKind::Install {
            name,
            staged,
            external,
        } => {
            cleanup_staged_for(studio, &vm, staged.as_ref());
            if active_vm {
                clear_active_job(&mut studio.apps, token);
            }
            match outcome {
                Ok(value) => {
                    let mut registry = AppsRegistry::load(&root, &vm);
                    match registry.add_installed(&root, &vm, &value, now) {
                        Ok(installed) => {
                            if active_vm {
                                apply_registry_to_ui(studio, &vm, &registry);
                                studio.apps.last_error_key = None;
                                studio.apps.last_error_text = None;
                                let app_name = installed.name.clone();
                                announce_key(
                                    studio,
                                    &vm,
                                    "apps-toast-installed",
                                    "app",
                                    app_name,
                                    Tone::Success,
                                    Kind::Success,
                                );
                                if session_live(studio, &vm) && studio.apps.active_job.is_none() {
                                    return start_refresh(studio, &vm, false);
                                }
                            }
                        }
                        Err(error) => {
                            let problem =
                                AppProblem::local_failed("Failed", "apps-error-failed", error);
                            if active_vm || external {
                                report_problem(studio, &vm, &problem, None, true);
                            }
                            if external {
                                crate::launch_app::report_external_app_failure(
                                    studio,
                                    &vm,
                                    problem.notice.clone(),
                                );
                            }
                        }
                    }
                }
                Err(error) => {
                    let problem = AppProblem::from_client(&error);
                    if active_vm || external {
                        report_problem(studio, &vm, &problem, None, true);
                    } else {
                        studio.push_log(format!(
                            "apps: {vm}: install of {name} failed: {}",
                            problem.localized(&studio.locale.translator)
                        ));
                    }
                    if external {
                        crate::launch_app::report_external_app_failure(
                            studio,
                            &vm,
                            problem.notice.clone(),
                        );
                    }
                }
            }
            Task::none()
        }
        PendingJobKind::Launch {
            bundle,
            name,
            target,
            notify_launch,
        } => {
            match outcome {
                Ok(value) => {
                    let pid = value.get("pid").and_then(Value::as_i64);
                    if notify_launch {
                        studio.push_log(format!(
                            "launch-app: launched {target} for VM {vm} (pid {pid:?})"
                        ));
                    } else if active_vm {
                        announce_key(
                            studio,
                            &vm,
                            "apps-toast-launched",
                            "app",
                            name,
                            Tone::Success,
                            Kind::Success,
                        );
                    }
                }
                Err(error) => {
                    let problem = AppProblem::from_client(&error);
                    if notify_launch {
                        let localized = problem.localized(&studio.locale.translator);
                        crate::launch_app::report_app_open_failure(
                            studio,
                            &target,
                            &problem.code,
                            &localized,
                        );
                    } else if active_vm {
                        let tile = bundle.map(|bundle| (bundle, name));
                        report_problem(studio, &vm, &problem, tile, true);
                    }
                }
            }
            Task::none()
        }
        PendingJobKind::Uninstall {
            bundle,
            name,
            external,
        } => {
            if active_vm {
                clear_active_job(&mut studio.apps, token);
            }
            let mut registry = AppsRegistry::load(&root, &vm);
            match outcome {
                Ok(value) => {
                    let result_bundle = value
                        .get("bundle")
                        .and_then(Value::as_str)
                        .unwrap_or(&bundle);
                    let removed = registry.remove_bundle(&root, &vm, &bundle, now)
                        | registry.remove_bundle(&root, &vm, result_bundle, now);
                    if active_vm || external {
                        if active_vm && removed {
                            apply_registry_to_ui(studio, &vm, &registry);
                        }
                        studio.apps.clear_banner();
                        announce_key(
                            studio,
                            &vm,
                            "apps-toast-uninstalled",
                            "app",
                            name,
                            Tone::Success,
                            Kind::Success,
                        );
                    }
                    let retire = retire_shortcut_task(root.clone(), bundle.clone());
                    let mut tasks = vec![retire];
                    if active_vm && session_live(studio, &vm) && studio.apps.active_job.is_none() {
                        tasks.push(start_refresh(studio, &vm, false));
                    }
                    return Task::batch(tasks);
                }
                Err(error) => {
                    let problem = AppProblem::from_client(&error);
                    let not_found = matches!(
                        &error,
                        AppsClientError::Guest {
                            code: AppErrorCode::NotFound,
                            ..
                        }
                    );
                    if not_found {
                        let removed = registry.remove_bundle(&root, &vm, &bundle, now);
                        if active_vm && removed {
                            apply_registry_to_ui(studio, &vm, &registry);
                        }
                    }
                    if active_vm || external {
                        let tile = (!not_found).then(|| (bundle.clone(), name.clone()));
                        report_problem(studio, &vm, &problem, tile, true);
                    } else {
                        studio.push_log(format!(
                            "apps: {vm}: uninstall of {name} failed: {}",
                            problem.localized(&studio.locale.translator)
                        ));
                    }
                    if external {
                        crate::launch_app::report_external_app_failure(
                            studio,
                            &vm,
                            problem.notice.clone(),
                        );
                    }
                    if not_found {
                        return retire_shortcut_task(root.clone(), bundle.clone());
                    }
                }
            }
            Task::none()
        }
        PendingJobKind::Raise { bundle, name } => {
            match outcome {
                Ok(_) => {
                    studio.push_log(format!("apps: {vm}: raised {name}"));
                }
                Err(error) => {
                    let problem = AppProblem::from_client(&error);
                    if active_vm {
                        report_problem(studio, &vm, &problem, Some((bundle, name)), true);
                    } else {
                        studio.push_log(format!(
                            "apps: {vm}: raise of {name} failed: {}",
                            problem.localized(&studio.locale.translator)
                        ));
                    }
                }
            }
            Task::none()
        }
    }
}

fn cleanup_staged_for(studio: &mut Studio, vm: &str, staged: Option<&StagedInstall>) {
    let Some(staged) = staged else {
        return;
    };
    let share_root = crate::vm::share_dir(&studio.portable_root, vm);
    if let Err(error) = apps_registry::staging::cleanup_staged(&share_root, &staged.uuid) {
        let dir = share_root.join(&staged.path);
        let line = studio.locale.tr_args(
            "apps-installer-cleanup-failed-log",
            &make_args([
                ("dir", crate::i18n::str_arg(&dir.to_string_lossy())),
                ("error", crate::i18n::str_arg(&error)),
            ]),
        );
        studio.push_log(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reims_guest_bridge::AppsJobService;
    use reims_stream::types::{WindowInfo, WindowSnapshot};

    fn window(id: u32, pid: i32, bundle: &str, minimized: bool, on_screen: bool) -> WindowInfo {
        WindowInfo {
            id,
            pid,
            layer: 0,
            z: 0,
            bundle: bundle.to_owned(),
            app: String::from("App"),
            title: None,
            x: 0,
            y: 0,
            w: 100,
            h: 100,
            on_screen,
            minimized,
        }
    }

    fn snapshot(windows: Vec<WindowInfo>) -> WindowSnapshot {
        WindowSnapshot {
            seq: 1,
            inst: String::from("00000001"),
            disp: [1440, 900],
            scale: 2.0,
            front_pid: Some(1),
            menubar: None,
            windows,
            received_at_ms: 0,
        }
    }

    #[test]
    fn running_apps_derive_window_counts_and_window_ids() {
        let snap = snapshot(vec![
            window(11, 100, "com.apple.Safari", false, true),
            window(12, 100, "com.apple.Safari", true, false),
            window(13, 200, "com.example.Notes", true, false),
            window(14, 300, "", false, true),
        ]);
        let running = derive_running(&snap);
        let safari = running.get("com.apple.Safari").expect("safari running");
        assert_eq!(safari.pid, 100);
        assert_eq!(safari.windows, 2);
        assert!(!safari.minimized);
        assert_eq!(safari.window_id, Some(11));
        let notes = running.get("com.example.Notes").expect("notes running");
        assert_eq!(notes.windows, 1);
        assert!(notes.minimized);
        assert_eq!(notes.window_id, Some(13));
        assert!(!running.contains_key(""));
    }

    #[test]
    fn problem_mapping_covers_guest_codes_and_helper_off_banner() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let arch = AppProblem::from_client(&AppsClientError::Guest {
            code: AppErrorCode::UnsupportedArch,
            message: String::from("needs x86_64"),
            detail: Some(serde_json::json!({"arch": ["arm64"], "guest_arch": "x86_64"})),
        });
        assert_eq!(arch.code, "UnsupportedArch");
        assert!(arch.localized(&tr).contains("arm64"));
        assert_eq!(arch.banner_key, "apps-error-unsupported-arch");

        let helper = AppProblem::from_client(&AppsClientError::Guest {
            code: AppErrorCode::NeedsElevation,
            message: String::from("helper disabled"),
            detail: Some(serde_json::json!({"reason": "helper_disabled"})),
        });
        assert_eq!(helper.banner_key, "apps-install-pkg-helper-off");
        assert!(helper.banner_localized(&tr).contains("package helper"));

        let busy = AppProblem::from_client(&AppsClientError::Busy);
        assert_eq!(busy.banner_key, "apps-error-busy");

        let stage = AppProblem::from_stage(&crate::apps_registry::StageError::TooLarge(
            String::from("too big"),
        ));
        assert_eq!(stage.banner_key, "apps-error-too-large");
    }

    #[test]
    fn submit_job_enqueues_expected_schema_and_waits() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        let vm = studio.vm.name.clone();
        let service = AppsJobService::new();
        add_session(&mut studio, &vm, service.clone());
        let kind = PendingJobKind::Launch {
            bundle: Some(String::from("com.apple.Safari")),
            name: String::from("Safari"),
            target: String::from("com.apple.Safari"),
            notify_launch: false,
        };
        let (token, _task) = submit_job(
            &mut studio,
            &vm,
            AppsChannel::User,
            AppOp::Launch,
            crate::bridge::apps::launch_bundle_args("com.apple.Safari"),
            kind,
        )
        .expect("submitted");
        assert!(studio.apps.pending.contains_key(&token));
        let job = service.poll_ready(AppsChannel::User).expect("job queued");
        assert_eq!(job.op, AppOp::Launch);
        assert_eq!(job.args, serde_json::json!({"bundle": "com.apple.Safari"}));
    }

    #[test]
    fn enqueue_launch_target_parses_and_defers_the_wait() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        let vm = studio.vm.name.clone();
        let service = AppsJobService::new();
        add_session(&mut studio, &vm, service.clone());
        assert!(enqueue_launch_target(&mut studio, &vm, "not a target").is_err());
        enqueue_launch_target(&mut studio, &vm, "com.apple.Safari").expect("enqueued");
        assert_eq!(studio.apps.deferred_waits.len(), 1);
        let job = service.poll_ready(AppsChannel::User).expect("job queued");
        assert_eq!(job.op, AppOp::Launch);
        assert_eq!(job.args, serde_json::json!({"bundle": "com.apple.Safari"}));
        let done = serde_json::to_vec(&serde_json::json!({
            "v": 1,
            "id": job.id,
            "ok": true,
            "result": {"pid": 412}
        }))
        .expect("result json");
        service.submit_result_json(AppsChannel::User, &done);
        enqueue_launch_target(&mut studio, &vm, "/Applications/Foo.app").expect("path enqueue");
        let job = service
            .poll_ready(AppsChannel::User)
            .expect("path job queued");
        assert_eq!(
            job.args,
            serde_json::json!({"path": "/Applications/Foo.app"})
        );
    }

    #[test]
    fn refresh_result_merges_registry_and_updates_ui() {
        use crate::state::Load;
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        let vm = studio.vm.name.clone();
        let service = AppsJobService::new();
        add_session(&mut studio, &vm, service.clone());
        studio.apps.reset_for_vm(&vm);
        studio.apps.list = Load::loading();
        studio.apps.active_job = Some(AppJobView {
            id: 7,
            op: String::from("list_apps"),
            label: String::from("Refresh"),
            bundle: None,
            started: Instant::now(),
        });
        studio.apps.pending.insert(
            7,
            PendingJob {
                vm: vm.clone(),
                kind: PendingJobKind::Refresh { announce: true },
            },
        );
        let result = serde_json::json!({
            "apps": [
                {"bundle": "com.apple.Safari", "name": "Safari", "path": "/Applications/Safari.app", "version": "17.0", "arch": ["x86_64"]}
            ],
            "guest_arch": "x86_64",
            "icons": [],
            "icons_truncated": false
        });
        let _ = on_job_done(&mut studio, 7, vm.clone(), Ok(result));
        assert!(studio.apps.active_job.is_none());
        let tiles = studio.apps.list.ready().expect("ready list");
        assert_eq!(tiles.len(), 1);
        assert_eq!(tiles[0].name, "Safari");
        assert!(studio.apps.last_refresh_ms.is_some());
        let registry = AppsRegistry::load(directory.path(), &vm);
        assert_eq!(registry.apps.len(), 1);
    }

    #[test]
    fn refresh_error_sets_the_banner_and_failed_list_without_data() {
        use crate::state::Load;
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        let vm = studio.vm.name.clone();
        studio.apps.reset_for_vm(&vm);
        studio.apps.list = Load::loading();
        studio.apps.active_job = Some(AppJobView {
            id: 9,
            op: String::from("list_apps"),
            label: String::from("Refresh"),
            bundle: None,
            started: Instant::now(),
        });
        studio.apps.pending.insert(
            9,
            PendingJob {
                vm: vm.clone(),
                kind: PendingJobKind::Refresh { announce: false },
            },
        );
        let _ = on_job_done(
            &mut studio,
            9,
            vm,
            Err(AppsClientError::Guest {
                code: AppErrorCode::NoAquaSession,
                message: String::from("no aqua session"),
                detail: None,
            }),
        );
        assert!(studio.apps.active_job.is_none());
        assert_eq!(studio.apps.last_error_key, Some("apps-refresh-failed"));
        assert!(matches!(studio.apps.list, Load::Failed(_)));
        assert!(studio.status.tone == Tone::Error);
    }

    #[test]
    fn launch_job_failure_notifies_through_the_launch_app_keys() {
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        let vm = studio.vm.name.clone();
        studio.apps.pending.insert(
            31,
            PendingJob {
                vm: vm.clone(),
                kind: PendingJobKind::Launch {
                    bundle: Some(String::from("com.apple.Safari")),
                    name: String::from("Safari"),
                    target: String::from("com.apple.Safari"),
                    notify_launch: true,
                },
            },
        );
        let _ = on_job_done(
            &mut studio,
            31,
            vm,
            Err(AppsClientError::Guest {
                code: AppErrorCode::NotFound,
                message: String::from("app not found"),
                detail: None,
            }),
        );
        let status = studio.status.resolve(&studio.locale.translator);
        assert!(status.contains("com.apple.Safari"), "{status}");
        assert!(studio.launch_app.has_attention());
    }

    #[test]
    fn uninstall_failure_keeps_the_registry_entry_unless_not_found() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let mut studio = crate::test_support::boot_with_root(root);
        let vm = studio.vm.name.clone();
        let mut registry = AppsRegistry::default();
        registry
            .add_installed(
                root,
                &vm,
                &serde_json::json!({
                    "bundle": "com.example.Keep",
                    "name": "Keep",
                    "installed_path": "/Applications/Keep.app",
                    "version": "1.0",
                    "arch": ["x86_64"],
                    "replaced": false
                }),
                1_700_000_000_000,
            )
            .expect("seed");
        studio.apps.pending.insert(
            40,
            PendingJob {
                vm: vm.clone(),
                kind: PendingJobKind::Uninstall {
                    bundle: String::from("com.example.Keep"),
                    name: String::from("Keep"),
                    external: false,
                },
            },
        );
        let _ = on_job_done(&mut studio, 40, vm.clone(), Err(AppsClientError::Busy));
        assert_eq!(AppsRegistry::load(root, &vm).apps.len(), 1);
        studio.apps.pending.insert(
            41,
            PendingJob {
                vm: vm.clone(),
                kind: PendingJobKind::Uninstall {
                    bundle: String::from("com.example.Keep"),
                    name: String::from("Keep"),
                    external: false,
                },
            },
        );
        let _ = on_job_done(
            &mut studio,
            41,
            vm.clone(),
            Err(AppsClientError::Guest {
                code: AppErrorCode::NotFound,
                message: String::from("missing"),
                detail: None,
            }),
        );
        assert!(AppsRegistry::load(root, &vm).apps.is_empty());
    }

    pub(super) fn add_session(studio: &mut Studio, vm: &str, service: AppsJobService) {
        let (stop, _stopped) = tokio::sync::oneshot::channel();
        let session = studio.bridge.fresh_session(vm);
        studio.bridge.vms.insert(
            vm.to_owned(),
            crate::state::VmBridgeSession {
                session,
                stop: std::sync::Arc::new(std::sync::Mutex::new(Some(stop))),
                healthy: true,
                health_failures: 0,
                health_pending: false,
                served_port: Some(8080),
                served_token: Some(String::from("token")),
                install_secret: None,
                guest_tools_handle: None,
                clipboard_policy_handle: None,
                dns_policy_handle: None,
                windows_feed: None,
                menubar_feed: None,
                apps_jobs: Some(service),
                drag_in: None,
            },
        );
    }
}
