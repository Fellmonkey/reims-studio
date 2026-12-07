//! Periodic tick work: progress toasts, gated probes and tray polling.

use std::sync::atomic::Ordering;

use iced::{Task, clipboard};

use super::autoupdate::update_check_task;
use super::bridge::{bridge_credentials, bridge_health_task, type_guest_setup_task};
use crate::guest_network_task;
use crate::state::Job;
use crate::ui::theme::Tone;
use crate::update_check;
use crate::{
    ActionKind, InstallerState, Message, Stage, Studio, TICKS_TO_CLEAR_SENTINEL, progress_detail,
    stop_bridge, vm_is_running, vm_qmp_socket,
};

/// Periodic tick: sentinel lifetime and live progress in the busy toast.
pub(super) fn on_tick(studio: &mut Studio) -> Task<Message> {
    studio.ticks += 1;
    // Periodic gates below are expressed in ticks; the tick cadence itself
    // relaxes to 1 s while idle (see `needs_fast_tick`), so the divisor
    // shrinks to keep their wall-clock cadence unchanged.
    let periodic = if crate::needs_fast_tick(studio) { 8 } else { 2 };
    if studio.ticks == TICKS_TO_CLEAR_SENTINEL {
        match std::fs::remove_file(&studio.sentinel) {
            Ok(()) => studio.push_log(studio.locale.tr("act-flag-cleared-log")),
            Err(error) => studio.push_log(studio.locale.tr_args(
                "act-flag-not-cleared-log",
                &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.to_string()))]),
            )),
        }
    }
    if studio.engine_install.installing {
        studio.engine_install.downloaded = studio.engine_install.counter.load(Ordering::Relaxed);
        if let Some(job) = studio.pending_action.as_mut()
            && job.kind == ActionKind::Install
        {
            job.set_progress(
                studio.engine_install.downloaded,
                studio.engine_install.total,
            );
        }
        let (done, total) = studio
            .pending_action
            .as_ref()
            .and_then(Job::progress)
            .unwrap_or((
                studio.engine_install.downloaded,
                studio.engine_install.total,
            ));
        if let Some(id) = studio.toasts.busy_id() {
            studio
                .toasts
                .describe(id, progress_detail(done, total, &studio.locale.translator));
        }
    }
    if matches!(studio.installer.state, InstallerState::Downloading(_)) {
        studio.installer.progress = studio.installer.done.load(Ordering::Relaxed);
        studio.installer.progress_total = studio.installer.total.load(Ordering::Relaxed);
        if let Some(id) = studio.toasts.busy_id() {
            studio.toasts.describe(
                id,
                progress_detail(
                    studio.installer.progress,
                    studio.installer.progress_total,
                    &studio.locale.translator,
                ),
            );
        }
    }
    if studio.suspend.busy
        && let Some(id) = studio.toasts.busy_id()
    {
        let percent = studio.suspend.progress.load(Ordering::Relaxed) / 10;
        studio.toasts.describe(id, format!("{percent}%"));
    }
    if studio.snapshots.compacting
        && let Some(id) = studio.toasts.busy_id()
    {
        let percent = studio.snapshots.compact_progress.load(Ordering::Relaxed) / 10;
        studio.toasts.describe(id, format!("{percent}%"));
    }
    let mut tasks: Vec<Task<Message>> = Vec::new();
    // GitHub release check: shortly after boot, then every 15 minutes while
    // the kill-switch is on. The attempt time is stamped up front so a
    // failed check does not retry on the next tick.
    if update_check::should_check(
        studio.update.autoupdate,
        studio.update.last_check.map(|checked| checked.elapsed()),
        studio.booted_at.elapsed(),
        studio.update.check_pending,
        &studio.update.state,
    ) {
        studio.update.last_check = Some(std::time::Instant::now());
        studio.update.check_pending = true;
        tasks.push(update_check_task());
    }
    // Two seconds between host samples: sysinfo enumerates disks and CPUs, so
    // running it on every 250 ms tick would make the launcher do real work on
    // the UI cadence.
    if studio.ticks.is_multiple_of(periodic) && !studio.metrics.busy {
        studio.metrics.busy = true;
        let root = studio.portable_root.clone();
        let disk = root.join("vms").join(&studio.vm_name).join("disk.qcow2");
        tasks.push(Task::perform(
            async move {
                match tokio::task::spawn_blocking(move || {
                    reims_platform::sample(&root, Some(&disk))
                })
                .await
                {
                    Ok(metrics) => metrics,
                    Err(error) => {
                        // A worker panic is reported, not silently turned into
                        // a zero-valued host meter.
                        let mut metrics = reims_platform::HostMetrics {
                            total_memory_mib: 0,
                            available_memory_mib: 0,
                            logical_cpus: 0,
                            physical_cpus: None,
                            cpu_usage_percent: 0,
                            volume_total_bytes: 0,
                            volume_free_bytes: 0,
                            volume_mount: String::new(),
                            tracked_file_bytes: 0,
                        };
                        metrics.volume_mount = format!("sample failed: {error}");
                        metrics
                    }
                }
            },
            Message::MetricsFetched,
        ));
    }
    // The bridge is in-process, but its badge reports a real probe and the
    // clipboard loop only runs while it answers on loopback.
    if studio.bridge.stop.is_some()
        && !studio.bridge.health_pending
        && studio.ticks.is_multiple_of(periodic)
    {
        studio.bridge.health_pending = true;
        if let Ok(port) = studio.form.bridge_port.trim().parse::<u16>() {
            tasks.push(bridge_health_task(port));
        } else {
            studio.bridge.health_pending = false;
        }
    }
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.clipboard_pending
        && studio.ticks.is_multiple_of(4)
    {
        studio.bridge.clipboard_pending = true;
        tasks.push(clipboard::read().map(Message::HostClipboardRead));
    }
    // The guest reports its addresses about once a minute; reading them back
    // less often than the clipboard loop keeps this to one loopback GET.
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.network_pending
        && studio.ticks.is_multiple_of(30)
        && let Some((port, token)) = bridge_credentials(studio)
    {
        studio.bridge.network_pending = true;
        tasks.push(guest_network_task(port, token, studio.locale.active));
    }
    // Opt-in automatic guest setup: once per boot, a short grace after the
    // start so the desktop is up, and only while the agent has not answered
    // on its own. Typing drives the guest's keyboard, so this never runs
    // unasked (`auto_guest_setup` in the VM config) and never twice a boot.
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.agent_active
        && !studio.bridge.auto_setup_tried
        && studio
            .vm_config
            .as_ref()
            .is_some_and(|config| config.auto_guest_setup)
        && studio
            .vm
            .started_at
            .is_some_and(|started| started.elapsed() >= std::time::Duration::from_secs(20))
    {
        studio.bridge.auto_setup_tried = true;
        tasks.push(type_guest_setup_task(studio));
    }
    if studio.stage == Stage::Dashboard && studio.vm.launched {
        // `reims-ctl` owns QEMU and does not publish a TCP QMP port: its
        // `qemu.pid` and Unix socket are the authoritative liveness signals.
        // Count consecutive misses so one short-lived probe failure cannot
        // turn a running VM into a "stopped" badge while QEMU is still alive.
        if studio.ticks.is_multiple_of(periodic) {
            if vm_is_running(studio) {
                studio.vm.liveness_misses = 0;
            } else {
                let past_grace = studio
                    .vm
                    .started_at
                    .is_none_or(|started| started.elapsed() >= crate::constants::VM_LIVENESS_GRACE);
                if past_grace {
                    studio.vm.liveness_misses = studio.vm.liveness_misses.saturating_add(1);
                }
                if studio.vm.liveness_misses >= crate::constants::VM_LIVENESS_MISSES_TO_STOP {
                    stop_bridge(studio);
                    studio.vm.launched = false;
                    studio.vm.started_at = None;
                    studio.vm.liveness_misses = 0;
                    studio.vm.status = None;
                    studio.metrics.vm = None;
                    studio.preview.error = None;
                    studio.notify(
                        Tone::Error,
                        studio.locale.tr("act-qemu-stopped-unexpectedly"),
                    );
                    studio.push_log(studio.locale.tr("act-qemu-gone-log"));
                }
            }
        }
        if studio.vm.launched
            && studio.ticks.is_multiple_of(12)
            && !studio.preview.busy
            && let Ok(port) = studio.form.qmp_port.trim().parse::<u16>()
        {
            studio.preview.busy = true;
            let socket = vm_qmp_socket(studio);
            let target = studio.portable_root.join("preview.ppm");
            tasks.push(Task::perform(
                async move {
                    match tokio::task::spawn_blocking(move || {
                        crate::screen::capture(Some(&socket), port, &target)
                    })
                    .await
                    {
                        Ok(result) => result,
                        Err(error) => Err(format!("screen task failed: {error}")),
                    }
                },
                Message::ScreenCaptured,
            ));
        }
    }
    // Live QEMU-process sample: the dashboard's guest segments switch from
    // reserved values to what the guest actually uses once it runs.
    if studio.stage == Stage::Dashboard
        && studio.vm.launched
        && studio.ticks.is_multiple_of(periodic)
        && !studio.metrics.vm_busy
    {
        studio.metrics.vm_busy = true;
        tasks.push(Task::perform(
            async move {
                tokio::task::spawn_blocking(reims_platform::sample_vm)
                    .await
                    .unwrap_or(None)
            },
            Message::VmMetricsFetched,
        ));
    }
    // System tray: rebuild the platform menu only when the model changed
    // (VM state flips are rare), then route any queued tray interaction
    // through the existing messages. Both are no-ops without a tray
    // (other platforms, tray creation failed, or tests), and the model
    // is computed after the liveness updates above so it is fresh.
    if studio.tray.available {
        let tray_model = crate::tray::tray_menu_model(studio);
        let signature = crate::tray::tray_menu_signature(&tray_model);
        if signature != studio.tray.menu_signature {
            crate::tray::rebuild_tray(&tray_model);
            studio.tray.menu_signature = signature;
        }
        for event in crate::tray::poll_tray_events() {
            if let Some(message) = crate::tray::message_for_tray_event(studio, event) {
                tasks.push(Task::done(message));
            }
        }
    }
    // A `--cli focus` (or a second GUI launch) asked this instance forward.
    if studio.tray.pipe_focus.swap(false, Ordering::Relaxed) {
        tasks.push(crate::tray::tray_open_task());
    }
    // Adopt a VM that started while this launcher was closed or through a
    // `--cli vm start`: the pidfile is authoritative over the cached state.
    if studio.stage == Stage::Dashboard
        && !studio.vm.launched
        && studio.ticks.is_multiple_of(periodic)
    {
        let ctl_dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &studio.vm_name);
        if let Some(started) = crate::adopted_vm_started_at(&ctl_dir) {
            studio.vm.launched = true;
            studio.vm.started_at = Some(started);
            studio.vm.launch_error = None;
            studio.suspend.info = None;
            studio.push_log(studio.locale.tr("act-vm-adopted-log"));
            tasks.push(crate::start_bridge(studio));
        }
    }
    Task::batch(tasks)
}
