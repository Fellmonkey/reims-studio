//! Tick phases for jobs, meters, liveness, the tray menu and the log tail.

use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use iced::Task;

use super::super::autoupdate::update_check_task;
use super::super::bridge::bridge_health_task;
use crate::state::Job;
use crate::ui::theme::Tone;
use crate::update_check;
use crate::{
    ActionKind, InstallerState, Message, SetupStep, Stage, Studio, TICKS_TO_CLEAR_SENTINEL,
    progress_detail, stop_bridge, vm_qmp_socket,
};

/// Host-metrics refresh while a VM runs: the dashboard guest segments
/// follow the live QEMU process.
const HOST_METRICS_RUNNING: Duration = Duration::from_secs(2);

/// Host-metrics refresh while no VM runs: memory, CPU load and free disk
/// move slowly, and the sample enumerates every process and disk.
const HOST_METRICS_STOPPED: Duration = Duration::from_secs(5);

/// Cadence between pidfile adopt probes: adoption is a fallback for VMs
/// started outside this launcher (or by `--cli vm start`), so a few
/// seconds of latency are fine.
const ADOPT_PROBE_INTERVAL: Duration = Duration::from_secs(5);

/// UI-thread cadence memory for the time-based tick phases and the tray
/// render cache.
///
/// This is pure scheduling state that no view or handler reads, so it stays
/// out of [`Studio`] and thread-local to the UI thread (each test thread
/// starts fresh). Keeping the cadence here instead of in a tick divisor is
/// what lets the tick rate change without changing the sample rate.
#[derive(Default)]
struct TickMemo {
    /// When the host-metrics sample was last spawned.
    last_host_sample: Option<Instant>,
    /// When the adopt probe was last spawned.
    last_adopt_probe: Option<Instant>,
    /// Whether a spawned adopt probe has not answered yet.
    adopt_probe_in_flight: bool,
    /// Inputs of the tray render last accepted by the platform tray.
    tray_key: Option<crate::tray::TrayRenderKey>,
    /// Consecutive failed tray creations, for the retry backoff.
    tray_retry_level: u8,
}

thread_local! {
    static TICK_MEMO: RefCell<TickMemo> = RefCell::new(TickMemo::default());
}

/// Runs `f` against this thread's tick memory.
fn memo<T>(f: impl FnOnce(&mut TickMemo) -> T) -> T {
    TICK_MEMO.with(|memo| f(&mut memo.borrow_mut()))
}

/// Sentinel lifetime and live progress in the busy toast.
pub(super) fn tick_progress(studio: &mut Studio) {
    // A discard posted its answer back through this tick: apply it before
    // the toast bookkeeping so the cleared busy toast is not described.
    super::super::snapshots::tick_discard_suspend(studio);
    if studio.ticks == TICKS_TO_CLEAR_SENTINEL {
        match std::fs::remove_file(&studio.sentinel) {
            Ok(()) => studio.push_log(studio.locale.tr("act-flag-cleared-log")),
            Err(error) => studio.push_log(
                studio
                    .locale
                    .tr_error("act-flag-not-cleared-log", error.to_string()),
            ),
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
}

/// GitHub release check: shortly after boot, then every 15 minutes while
/// the kill-switch is on.
pub(super) fn tick_update_check(studio: &mut Studio, tasks: &mut Vec<Task<Message>>) {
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
        tasks.push(update_check_task(studio.update.channel));
    }
}

/// Unattended-install status adoption and first-launch autoinstall start.
pub(super) fn tick_autoinstall(studio: &mut Studio, tasks: &mut Vec<Task<Message>>) {
    // Unattended-install worker: adopt its registry snapshot on the
    // active-window cadence (every 8 ticks — about 2 s while the fast
    // tick is on, which `needs_fast_tick` keeps on for a busy worker).
    // The snapshot travels as a message so the adoption is the
    // progress handler's one mapping (`AutoinstallUiState::apply_view`).
    if studio.ticks.is_multiple_of(8)
        && (studio.autoinstall.busy || studio.autoinstall.is_running())
        && let Some(view) = crate::autoinstall::status(&studio.vm.name)
    {
        tasks.push(Task::done(Message::AutoInstallProgress {
            vm_name: studio.vm.name.clone(),
            view,
        }));
    }
    // First-launch automation: a launched VM whose saved config carries
    // an accepted autoinstall intent and which was never started (no
    // checkpoint file) spawns its worker once — ticking the checkbox at
    // creation must not also demand a manual Start press. Existing
    // checkpoints (gate-paused, paused-for-user, cancelled, finished)
    // stay explicit panel actions only.
    if studio.ticks.is_multiple_of(8)
        && super::super::autoinstall::autostart_pending(studio)
        && super::super::autoinstall::spawn_autoinstall_worker(studio).is_ok()
    {
        let name = studio.vm.name.clone();
        studio.push_log(studio.locale.tr_args(
            "act-autoinstall-started-log",
            &crate::i18n::make_args([("name", crate::i18n::str_arg(&name))]),
        ));
    }
}

/// Stages whose screen shows host metrics: the dashboard meters and the
/// configure step's sizing/disk hints.
fn shows_host_metrics(stage: Stage) -> bool {
    stage == Stage::Dashboard || stage == Stage::Setup(SetupStep::Configure)
}

/// Whether the host-metrics phase may sample now: only where the values are
/// on screen, only while the window is visible, and no sooner than
/// [`HOST_METRICS_RUNNING`] (VM running) or [`HOST_METRICS_STOPPED`] after
/// the previous spawn. Time-based, so a slower tick never slows the meters
/// further.
#[must_use]
fn host_metrics_due(
    stage: Stage,
    hidden: bool,
    vm_running: bool,
    busy: bool,
    last_sample: Option<Instant>,
    now: Instant,
) -> bool {
    if busy || hidden || !shows_host_metrics(stage) {
        return false;
    }
    let min = if vm_running {
        HOST_METRICS_RUNNING
    } else {
        HOST_METRICS_STOPPED
    };
    last_sample.is_none_or(|last| now.saturating_duration_since(last) >= min)
}

/// Host metrics sample on its own wall-clock cadence.
pub(super) fn tick_host_metrics(studio: &mut Studio, tasks: &mut Vec<Task<Message>>) {
    // The sample enumerates disks and CPUs (`sysinfo`), so it only runs
    // where its values are visible and never more often than the meter
    // needs: 2 s while a VM runs, 5 s stopped. Off-screen or hidden, the
    // clock is not advanced, so the first tick after the dashboard opens
    // samples immediately (brings the meters back fresh) and the cadence
    // restarts from there.
    let now = Instant::now();
    let due = memo(|memo| {
        host_metrics_due(
            studio.stage,
            studio.tray.hidden,
            studio.vm.launched,
            studio.metrics.busy,
            memo.last_host_sample,
            now,
        )
    });
    if !due {
        return;
    }
    memo(|memo| memo.last_host_sample = Some(now));
    studio.metrics.busy = true;
    let root = studio.portable_root.clone();
    let disk = crate::load_vm_config(&root, &studio.vm.name)
        .or_else(|| studio.vm_config.clone())
        .map_or_else(
            || root.join("vms").join(&studio.vm.name).join("disk.qcow2"),
            |config| crate::vm_paths::disk_path(&root, &studio.vm.name, &config),
        );
    tasks.push(Task::perform(
        async move {
            match tokio::task::spawn_blocking(move || reims_platform::sample(&root, Some(&disk)))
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

/// Bridge health probe on the periodic cadence.
pub(super) fn tick_bridge_health(
    studio: &mut Studio,
    tasks: &mut Vec<Task<Message>>,
    periodic: u64,
) {
    // The bridge is in-process, but its badge reports a real probe and the
    // clipboard loop only runs while it answers on loopback.
    if studio.bridge.stop.is_some()
        && !studio.bridge.health_pending
        && studio.ticks.is_multiple_of(periodic)
    {
        studio.bridge.health_pending = true;
        if let Some(port) = studio
            .bridge
            .served_port
            .or_else(|| studio.form.bridge_port.trim().parse::<u16>().ok())
        {
            tasks.push(bridge_health_task(port));
        } else {
            studio.bridge.health_pending = false;
        }
    }
    tasks.extend(crate::bridge::sessions::health_tasks(studio, periodic));
}

/// Fast ticks between two preview screendumps (3 s at the 250 ms tick; the
/// 900 ms minimum interval in [`super::should_capture_preview`] still
/// applies).
const PREVIEW_TICKS: u64 = 12;

/// Whether a preview screendump may start now: VM launched, on the
/// [`PREVIEW_TICKS`] cadence, no capture in flight, no suspend/resume/discard
/// owning the QMP socket, and the shared page/visibility/minimum gate. A
/// window hidden to the tray counts as minimized: nobody can see the frame,
/// so the QMP dump, PPM read and downsample are skipped and the last frame
/// stays cached. While the socket is owned, the frame is skipped instead of
/// dialing a second client onto the slot the migration is using (the busy
/// window between two of its reconnects is covered by `suspend.busy`).
#[must_use]
fn preview_capture_due(studio: &Studio, now: Instant) -> bool {
    studio.vm.launched
        && studio.ticks.is_multiple_of(PREVIEW_TICKS)
        && !studio.preview.busy
        && !studio.suspend.busy
        && !crate::qmp::socket_owned_for(&crate::actions::ctl::qmp_socket_path(
            &studio.portable_root,
            &studio.vm.name,
        ))
        && super::should_capture_preview(
            studio.stage == Stage::Dashboard,
            studio.tray.hidden,
            studio.preview.last_capture,
            now,
        )
}

/// VM liveness watchdog and dashboard preview capture.
pub(super) fn tick_liveness_and_preview(
    studio: &mut Studio,
    tasks: &mut Vec<Task<Message>>,
    periodic: u64,
) {
    if studio.stage == Stage::Dashboard && studio.vm.launched {
        // `reims-ctl` owns QEMU and does not publish a TCP QMP port: its
        // `qemu.pid` and Unix socket are the authoritative liveness signals.
        // Count consecutive misses so one short-lived probe failure cannot
        // turn a running VM into a "stopped" badge while QEMU is still alive.
        // A lifecycle operation in flight explains a missing QEMU pid: our
        // own restart briefly has no process between stop and start, and a
        // pipe (CLI) delete/restart/force-stop is mid-flight on its worker.
        // Counting those ticks as liveness misses would stop the badge
        // from work that is supposed to be happening.
        let lifecycle_pending = studio
            .pending_action
            .as_ref()
            .is_some_and(|job| matches!(job.kind, ActionKind::Launch | ActionKind::Restart))
            || studio.pipe.op_inflight > 0;
        if studio.ticks.is_multiple_of(periodic) {
            // Never blocks the tick: the pidfile answer is cheap, and the
            // legacy TCP greeting probe runs on a worker, reporting back
            // through a `Tick`. The answer is tri-state: only a running VM
            // resets the miss counter, a not-running answer counts a miss,
            // and an unknown one (probe in flight or its cached answer
            // expired) leaves the counter alone so a dead VM cannot flap
            // back to "alive" every cache TTL.
            let (liveness, probe) = crate::vm::vm_liveness_nonblocking(studio);
            tasks.push(probe);
            match liveness {
                crate::vm::LivenessAnswer::Running => studio.vm.liveness_misses = 0,
                crate::vm::LivenessAnswer::Unknown => {}
                crate::vm::LivenessAnswer::NotRunning if !lifecycle_pending => {
                    let past_grace = studio.vm.started_at.is_none_or(|started| {
                        started.elapsed() >= crate::constants::VM_LIVENESS_GRACE
                    });
                    if past_grace {
                        studio.vm.liveness_misses = studio.vm.liveness_misses.saturating_add(1);
                    }
                    if studio.vm.liveness_misses >= crate::constants::VM_LIVENESS_MISSES_TO_STOP {
                        crate::stream_session::shutdown_active(studio);
                        stop_bridge(studio);
                        studio.vm.mark_stopped();
                        studio.reset_vm_run_state();
                        studio.notify(
                            Tone::Error,
                            studio.locale.tr("act-qemu-stopped-unexpectedly"),
                        );
                        studio.push_log(studio.locale.tr("act-qemu-gone-log"));
                    }
                }
                crate::vm::LivenessAnswer::NotRunning => {}
            }
        }
        // The minimized probe: a tray-hidden window is the only hide this
        // launcher records (`tray.hidden`; iced's window events have no
        // minimized variant), and it suppresses the capture through
        // `preview_capture_due`. The taskbar-minimize case is not tracked.
        if preview_capture_due(studio, Instant::now())
            && let Ok(port) = studio.form.qmp_port.trim().parse::<u16>()
        {
            studio.preview.busy = true;
            studio.preview.last_capture = Some(Instant::now());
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
}

/// Live QEMU process sample for the dashboard guest segments.
pub(super) fn tick_vm_metrics(studio: &mut Studio, tasks: &mut Vec<Task<Message>>, periodic: u64) {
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
}

/// Tray menu rebuild/retry and CLI focus forwarding.
pub(super) fn tick_tray(studio: &mut Studio, tasks: &mut Vec<Task<Message>>) {
    // System tray: tray interactions themselves arrive event-driven through
    // the tray subscription, never on this tick; the tick only keeps the
    // rendered menu/tooltip/icon in sync with the studio state. The render
    // inputs are hashed into a cheap key first, so an unchanged state costs
    // one comparison instead of a full menu model (Fluent lookups and
    // allocations) per tick.
    let key = crate::tray::tray_render_key(studio);
    let key_changed = memo(|memo| memo.tray_key != Some(key));
    if studio.tray.available {
        if key_changed {
            render_tray(studio, key);
        }
    } else if studio.tray.init_retry_ticks > 0 {
        studio.tray.init_retry_ticks -= 1;
    } else {
        retry_tray_init(studio, tasks, key);
    }
}

/// Rebuilds the tray menu, tooltip and status icon for `key` and records the
/// key once the platform accepted the render: a failed rebuild keeps the old
/// key so the next tick retries instead of believing the new render is in
/// place.
fn render_tray(studio: &mut Studio, key: crate::tray::TrayRenderKey) {
    let tray_model = crate::tray::tray_menu_model(studio);
    let tray_status = crate::tray::vm_tray_status(studio);
    let tray_attention = studio.launch_app.has_attention();
    let tray_tooltip = crate::tray::tray_tooltip(studio, tray_status);
    let signature = crate::tray::tray_render_signature(&tray_model, tray_status, tray_attention);
    if signature != studio.tray.menu_signature {
        if !crate::tray::rebuild_tray(&tray_model, tray_status, &tray_tooltip, tray_attention) {
            return;
        }
        studio.tray.menu_signature = signature;
    }
    memo(|memo| memo.tray_key = Some(key));
}

/// One tray-creation retry (boot already tried once): on Linux the session
/// bus is probed for a `StatusNotifierWatcher` on a worker first (the tick
/// only ever spawns the probe, never runs `gdbus` itself), and a failed
/// creation backs off exponentially instead of retrying at the tick rate.
fn retry_tray_init(
    studio: &mut Studio,
    tasks: &mut Vec<Task<Message>>,
    key: crate::tray::TrayRenderKey,
) {
    // The probe answer comes back as an ordinary tick (`Message::Tick`),
    // so this branch runs again with `take_watcher_probe` filled.
    if let Some(task) = crate::tray::watcher_probe_task() {
        tasks.push(task);
        return;
    }
    let Some(watcher) = crate::tray::take_watcher_probe() else {
        return;
    };
    let tray_model = crate::tray::tray_menu_model(studio);
    let tray_status = crate::tray::vm_tray_status(studio);
    let tray_attention = studio.launch_app.has_attention();
    let tray_tooltip = crate::tray::tray_tooltip(studio, tray_status);
    studio.tray.available = crate::tray::init_tray_with_watcher(
        &tray_model,
        tray_status,
        &tray_tooltip,
        watcher,
        tray_attention,
    );
    if studio.tray.available {
        studio.tray.menu_signature =
            crate::tray::tray_render_signature(&tray_model, tray_status, tray_attention);
        studio.tray.init_retry_ticks = 0;
        memo(|memo| {
            memo.tray_key = Some(key);
            memo.tray_retry_level = 0;
        });
        // Only the unavailable-to-available transition is announced, once
        // (boot already explained the absent or unverified host).
        if studio.tray.tray_watcher_absent_logged {
            studio.tray.tray_watcher_absent_logged = false;
            studio.push_log(studio.locale.tr("act-boot-tray-ready-log"));
        }
        return;
    }
    let level = memo(|memo| {
        let level = memo.tray_retry_level;
        memo.tray_retry_level = level.saturating_add(1);
        level
    });
    studio.tray.init_retry_ticks = crate::tray::tray_retry_delay(level);
}

/// Whether the next adopt probe is due after `last_probe`.
#[must_use]
fn adopt_probe_due(last_probe: Option<Instant>, now: Instant) -> bool {
    last_probe.is_none_or(|last| now.saturating_duration_since(last) >= ADOPT_PROBE_INTERVAL)
}

/// Applies one finished adopt probe: clears the in-flight mark, logs a
/// refusal note (an unreadable runtime record), and, while the probe gate
/// still holds, adopts the externally started VM. A stale answer (the VM
/// was launched or the page changed since the probe was spawned) is
/// dropped, so it can never adopt a VM the user has stopped.
pub(crate) fn on_adopt_probed(
    studio: &mut Studio,
    outcome: crate::vm::AdoptionOutcome,
) -> Task<Message> {
    memo(|memo| memo.adopt_probe_in_flight = false);
    if let Some(notice) = outcome.notice {
        studio.push_log(notice);
    }
    let Some(started) = outcome.started_at else {
        return Task::none();
    };
    if studio.stage != Stage::Dashboard || studio.vm.launched {
        return Task::none();
    }
    super::super::vm::adopt_running_vm(studio, started)
}

/// Adopt an externally started VM and retry a bridge that exited.
pub(super) fn tick_adopt_vm_and_retry_bridge(
    studio: &mut Studio,
    tasks: &mut Vec<Task<Message>>,
    periodic: u64,
) {
    // Adopt a VM that started while this launcher was closed or through a
    // `--cli vm start`: the pidfile is authoritative over the cached state.
    // The probe (a blocking file read plus a process probe) runs on a
    // worker, at most every ADOPT_PROBE_INTERVAL; its answer returns as
    // `Message::AdoptProbed`, handled by the reducer like any other message.
    let probe_active = studio.stage == Stage::Dashboard && !studio.vm.launched;
    if probe_active {
        let now = Instant::now();
        let due =
            memo(|memo| adopt_probe_due(memo.last_adopt_probe, now) && !memo.adopt_probe_in_flight);
        if due {
            memo(|memo| {
                memo.last_adopt_probe = Some(now);
                memo.adopt_probe_in_flight = true;
            });
            let root = studio.portable_root.clone();
            let name = studio.vm.name.clone();
            // One engine source for boot, tick and pipe: the VM's recorded
            // engine while its bundle exists, else the installed one. A
            // record that names a different engine is refused, not adopted.
            let engine =
                crate::vm::adoption_engine_id(&root, &name, studio.installed_engine_id.as_deref());
            tasks.push(Task::perform(
                async move {
                    // A panicking worker loses only this probe; the next one retries.
                    tokio::task::spawn_blocking(move || {
                        crate::vm::adopted_vm_started_at(&root, &name, engine.as_deref())
                    })
                    .await
                    .unwrap_or_default()
                },
                Message::AdoptProbed,
            ));
        }
    }
    // Keep one bridge per running VM: bridges that exited at adoption
    // (e.g. a bind raced TIME_WAIT sockets after a GUI restart) retry on the
    // periodic tick, non-active VMs started over the pipe get their own
    // listener, and bridges of stopped VMs are torn down.
    if studio.stage == Stage::Dashboard && studio.ticks.is_multiple_of(periodic) {
        tasks.extend(crate::bridge::sessions::sync_with_running_vms(studio));
        // The active VM's `launched` flag can be set before its pidfile
        // lands (or in adopted state), so retry its bridge even when the
        // pidfile inventory does not list it yet.
        if studio.vm.launched && !studio.bridge.vms.contains_key(&studio.vm.name) {
            tasks.push(crate::bridge::start_bridge(studio));
        }
    }
}

/// Log tail generation invalidation, filter refresh and follow poll.
pub(super) fn tick_logs(studio: &mut Studio, tasks: &mut Vec<Task<Message>>) {
    // Log tail-follow: a VM boot change invalidates any in-flight tail
    // read (its generation no longer matches), and a followed file tab
    // of a running VM polls its log at most once a second, one read in
    // flight. A stopped VM never polls — switching to its tab already
    // did the single initial read.
    if studio.vm.window_generation != studio.logs_ui.tail_boot_seen {
        studio.logs_ui.tail_boot_seen = studio.vm.window_generation;
        studio.logs_ui.tail_generation = studio.logs_ui.tail_generation.wrapping_add(1);
        studio.logs_ui.tail_in_flight = false;
    }
    // The App buffer grows outside message handling (direct pushes), so
    // its filtered cache refreshes here while the panel is open; the
    // refresh itself is gated on a cheap input key, so an unchanged buffer
    // costs one comparison instead of re-lowercasing every retained line.
    if studio.logs_ui.show_logs && studio.logs_ui.tab == crate::log_view::LogTab::App {
        crate::log_view::recompute_log_filter(studio);
    }
    if studio.logs_ui.show_logs
        && studio.vm.launched
        && studio.logs_ui.follow
        && !studio.logs_ui.tail_in_flight
        && let Some(index) = studio.logs_ui.tab.file_index()
        && studio.logs_ui.tails_loaded[index]
        && studio
            .logs_ui
            .last_tail_poll
            .is_none_or(|polled| polled.elapsed() >= std::time::Duration::from_secs(1))
    {
        studio.logs_ui.last_tail_poll = Some(std::time::Instant::now());
        tasks.push(super::super::shell::spawn_tail_read(
            studio,
            studio.logs_ui.tab,
            false,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ADOPT_PROBE_INTERVAL, adopt_probe_due, host_metrics_due, on_adopt_probed,
        preview_capture_due,
    };
    use crate::{SetupStep, Stage};
    use std::time::{Duration, Instant};

    /// Host metrics sample only where they are shown, only while visible,
    /// and on the 2 s (running) / 5 s (stopped) cadence.
    #[test]
    fn host_metrics_gate_table() {
        let now = Instant::now();
        let at = |ago: Duration| Some(now - ago);

        // Dashboard, visible, stopped: 5 s cadence.
        assert!(host_metrics_due(
            Stage::Dashboard,
            false,
            false,
            false,
            None,
            now
        ));
        assert!(!host_metrics_due(
            Stage::Dashboard,
            false,
            false,
            false,
            at(Duration::from_secs(4)),
            now
        ));
        assert!(host_metrics_due(
            Stage::Dashboard,
            false,
            false,
            false,
            at(Duration::from_secs(5)),
            now
        ));

        // A running VM samples at 2 s (live guest segments).
        assert!(!host_metrics_due(
            Stage::Dashboard,
            false,
            true,
            false,
            at(Duration::from_secs(1)),
            now
        ));
        assert!(host_metrics_due(
            Stage::Dashboard,
            false,
            true,
            false,
            at(Duration::from_secs(2)),
            now
        ));

        // The configure step shows the disk slider and sizing hints.
        assert!(host_metrics_due(
            Stage::Setup(SetupStep::Configure),
            false,
            false,
            false,
            None,
            now
        ));
        // Every other screen never samples.
        for stage in [
            Stage::Settings,
            Stage::Engine,
            Stage::About,
            Stage::Vms,
            Stage::Setup(SetupStep::Welcome),
        ] {
            assert!(
                !host_metrics_due(stage, false, false, false, None, now),
                "{stage:?} does not show host metrics"
            );
        }
        // Hidden or busy never samples, whatever the stage.
        assert!(!host_metrics_due(
            Stage::Dashboard,
            true,
            false,
            false,
            None,
            now
        ));
        assert!(!host_metrics_due(
            Stage::Dashboard,
            false,
            true,
            true,
            None,
            now
        ));
    }

    /// The adopt probe runs every [`ADOPT_PROBE_INTERVAL`], not per tick.
    #[test]
    fn adopt_probe_cadence_table() {
        let now = Instant::now();
        assert!(adopt_probe_due(None, now), "first probe is immediate");
        assert!(!adopt_probe_due(Some(now - Duration::from_secs(4)), now));
        assert!(adopt_probe_due(Some(now - ADOPT_PROBE_INTERVAL), now));
    }

    /// The probe answer is an ordinary message now: it adopts only while the
    /// probe gate still holds, so a stale answer can never resurrect a VM the
    /// user has since stopped (or adopt one from another page).
    #[test]
    fn an_adopt_probe_answer_adopts_only_while_the_gate_holds() {
        let (_root, mut studio) = crate::test_support::test_studio();
        studio.stage = Stage::Dashboard;
        studio.vm.launched = false;
        let started = Instant::now() - Duration::from_secs(30);
        let _task = on_adopt_probed(
            &mut studio,
            crate::vm::AdoptionOutcome {
                started_at: Some(started),
                notice: None,
            },
        );
        assert!(studio.vm.launched, "the answer adopts the running VM");
        assert_eq!(studio.vm.started_at, Some(started));

        // The gate no longer holds: a late answer is dropped.
        studio.vm.launched = false;
        studio.stage = Stage::Settings;
        let _task = on_adopt_probed(
            &mut studio,
            crate::vm::AdoptionOutcome {
                started_at: Some(Instant::now()),
                notice: None,
            },
        );
        assert!(!studio.vm.launched, "a stale answer must not adopt");

        // No running VM: nothing to adopt either.
        studio.stage = Stage::Dashboard;
        let _task = on_adopt_probed(&mut studio, crate::vm::AdoptionOutcome::default());
        assert!(!studio.vm.launched);
    }

    /// The preview capture passes the real hidden state: a tray-hidden
    /// window never dumps the screen, a visible one does on its cadence.
    #[test]
    fn preview_capture_is_skipped_while_hidden() {
        let (_root, mut studio) = crate::test_support::test_studio();
        studio.stage = Stage::Dashboard;
        studio.vm.launched = true;
        studio.ticks = super::PREVIEW_TICKS;
        studio.preview.busy = false;
        studio.preview.last_capture = None;
        studio.tray.hidden = false;
        assert!(preview_capture_due(&studio, Instant::now()));

        studio.tray.hidden = true;
        assert!(!preview_capture_due(&studio, Instant::now()));

        // Off the 12-tick cadence, even visible.
        studio.tray.hidden = false;
        studio.ticks += 1;
        assert!(!preview_capture_due(&studio, Instant::now()));

        // No VM, no capture.
        studio.ticks = super::PREVIEW_TICKS;
        studio.vm.launched = false;
        assert!(!preview_capture_due(&studio, Instant::now()));
    }

    /// A suspend/resume/discard owns the QMP socket (or is between two of
    /// its connections): the preview skips the frame instead of dialing a
    /// second client onto the migration's slot.
    #[test]
    fn preview_capture_is_skipped_while_suspend_owns_the_qmp_socket() {
        let _session_lock = crate::qmp::lock_for_test();
        let (_root, mut studio) = crate::test_support::test_studio();
        studio.stage = Stage::Dashboard;
        studio.vm.launched = true;
        studio.ticks = super::PREVIEW_TICKS;
        studio.preview.busy = false;
        studio.preview.last_capture = None;
        studio.tray.hidden = false;
        studio.suspend.busy = false;
        assert!(preview_capture_due(&studio, Instant::now()));

        // Between two connections of the flow: the UI flag covers the gap.
        studio.suspend.busy = true;
        assert!(!preview_capture_due(&studio, Instant::now()));
        studio.suspend.busy = false;

        // While a private connection lives, the guard covers it even
        // without the UI flag (a synchronous discard never sets it).
        let socket = crate::actions::ctl::qmp_socket_path(&studio.portable_root, &studio.vm.name);
        let owner = crate::qmp::QmpSocketOwner::try_acquire(&socket).expect("socket is free here");
        assert!(!preview_capture_due(&studio, Instant::now()));
        drop(owner);
        assert!(preview_capture_due(&studio, Instant::now()));
    }

    /// A legacy-TCP VM that is listening but never speaks QMP still reaches
    /// the down verdict. An uncached (or expired) answer is Unknown and must
    /// not reset the misses; only each real "no greeting" answer counts one.
    /// Before the tri-state, the 2 s cache expiry flapped the VM back to
    /// alive and the threshold was never crossed.
    #[test]
    fn a_dead_legacy_tcp_vm_reaches_the_down_verdict() {
        use crate::vm::{probe_legacy_tcp_for_test, reset_legacy_tcp_probe_for_test};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        // The legacy TCP cache is process-wide; the vm liveness test drives
        // the same globals.
        let _serial = crate::qmp::lock_unpoisoned(&crate::vm::LEGACY_TCP_TEST_LOCK);
        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        studio.stage = Stage::Dashboard;
        studio.vm.launched = true;
        studio.vm.started_at = Some(Instant::now() - crate::constants::VM_LIVENESS_GRACE);
        studio.vm.liveness_misses = 0;
        // Keep the preview phase out of this test.
        studio.preview.busy = true;

        // A listener that accepts and closes every connection: forever
        // absent as a VM, but always connectable.
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let port = listener.local_addr().expect("address").port();
        studio.form.qmp_port = port.to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).expect("nonblocking");
            while !server_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => drop(stream),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        reset_legacy_tcp_probe_for_test();
        let tick = |studio: &mut crate::Studio| {
            let mut tasks = Vec::new();
            super::tick_liveness_and_preview(studio, &mut tasks, 1);
        };

        // Probe in flight: Unknown, no miss.
        tick(&mut studio);
        assert_eq!(studio.vm.liveness_misses, 0, "unknown is not a miss");
        // The worker answers: the listener never speaks QMP.
        assert!(!probe_legacy_tcp_for_test(port));
        tick(&mut studio);
        assert_eq!(studio.vm.liveness_misses, 1, "not-running counts");
        assert!(studio.vm.launched);

        // The answer expires: Unknown again, never a reset to alive.
        reset_legacy_tcp_probe_for_test();
        tick(&mut studio);
        assert_eq!(
            studio.vm.liveness_misses, 1,
            "the expiry must not reset the misses"
        );
        assert!(!probe_legacy_tcp_for_test(port));
        tick(&mut studio);
        assert!(!studio.vm.launched, "the miss threshold stops the VM");
        assert_eq!(
            studio.vm.liveness_misses, 0,
            "the stop transition resets the counter"
        );

        stop.store(true, Ordering::Relaxed);
        server.join().expect("server thread");
        reset_legacy_tcp_probe_for_test();
    }
}
