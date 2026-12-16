//! Periodic tick work: progress toasts, gated probes and tray polling.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use iced::{Task, clipboard};

use super::autoupdate::update_check_task;
use super::bridge::{
    FrontmostPasteAction, bridge_credentials, bridge_health_task, frontmost_paste_action,
    kick_host_drop, paste_chord_keys, type_guest_setup_task,
};
use crate::guest_network_task;
use crate::guest_paste_pending_task;
use crate::state::Job;
use crate::ui::theme::Tone;
use crate::update_check;
use crate::{
    ActionKind, InstallerState, Message, Stage, Studio, TICKS_TO_CLEAR_SENTINEL, progress_detail,
    stop_bridge, vm_is_running, vm_qmp_socket,
};
use reims_core::prelude::{VmConfig, resolution_setting};

/// Minimum interval between two preview screendumps, whatever the tick
/// cadence: a capture writes a full-size PPM through QMP and replaces
/// the preview image handle, so firing one per available tick would
/// burn a worker and force a fresh image raster for nothing.
const PREVIEW_MIN_INTERVAL: Duration = Duration::from_millis(900);

/// Whether a preview screendump may start now: only on the Dashboard
/// (the only page showing the preview), never while the window is
/// minimized (nobody can see the frame), and never sooner than
/// [`PREVIEW_MIN_INTERVAL`] after the previous capture was spawned.
/// The caller keeps its other gates (VM launched, no capture already
/// in flight, parseable QMP port, the 12-tick cadence).
#[must_use]
fn should_capture_preview(
    page_is_dashboard: bool,
    minimized: bool,
    last_capture: Option<Instant>,
    now: Instant,
) -> bool {
    page_is_dashboard
        && !minimized
        && last_capture.is_none_or(|last| now.duration_since(last) >= PREVIEW_MIN_INTERVAL)
}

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
    // Unattended-install worker: adopt its registry snapshot on the
    // active-window cadence (every 8 ticks — about 2 s while the fast
    // tick is on, which `needs_fast_tick` keeps on for a busy worker).
    // The snapshot travels as a message so the adoption is the
    // progress handler's one mapping (`AutoinstallUiState::apply_view`).
    if studio.ticks.is_multiple_of(8)
        && (studio.autoinstall.busy || studio.autoinstall.is_running())
        && let Some(view) = crate::autoinstall::status(&studio.vm_name)
    {
        tasks.push(Task::done(Message::AutoInstallProgress {
            vm_name: studio.vm_name.clone(),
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
        && super::autoinstall::autostart_pending(studio)
        && super::autoinstall::spawn_autoinstall_worker(studio).is_ok()
    {
        let name = studio.vm_name.clone();
        studio.push_log(studio.locale.tr_args(
            "act-autoinstall-started-log",
            &crate::i18n::make_args([("name", crate::i18n::str_arg(&name))]),
        ));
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
    // Host-to-guest capture contour: one round (iced text read → typed
    // capture → post) at a time, and only while the policy lets some
    // kind travel host-to-guest. On Windows the clipboard sequence is a
    // cheap OS call, so the tick probes it every tick and skips the
    // round entirely while it is unchanged; elsewhere (the probe spawns
    // the clip-tool helper) the round keeps a one-second cadence.
    let clipboard_policy = crate::current_clipboard_policy(studio);
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.clipboard_capture_pending
        && clipboard_policy.allows_any_host_to_guest()
    {
        #[cfg(windows)]
        let sequence_unchanged = {
            let sequence = reims_platform::clipboard_sequence();
            let unchanged = sequence != 0 && sequence == studio.bridge.clipboard_probe_sequence;
            if !unchanged {
                studio.bridge.clipboard_probe_sequence = sequence;
            }
            unchanged
        };
        // Windows rounds start on the tick a changed sequence is first
        // probed; elsewhere the round keeps a one-second wall cadence
        // at either tick rate (`periodic / 2` ticks: 4 at the fast
        // tick, every tick at the relaxed one).
        #[cfg(windows)]
        let due = !sequence_unchanged;
        #[cfg(not(windows))]
        let due = studio.ticks.is_multiple_of(periodic / 2);
        if due {
            studio.bridge.clipboard_capture_pending = true;
            tasks.push(
                clipboard::read_text().map(|result| {
                    Message::HostClipboardRead(result.ok().map(|text| (*text).clone()))
                }),
            );
        }
    }
    // Guest-to-host contour: one longpoll in flight while the policy
    // lets some kind travel guest-to-host. The tick (re)starts it only
    // when none is in flight; a `304` answer restarts it immediately
    // from the GuestTypedClipboard handler instead.
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.clipboard_guest_pending
        && clipboard_policy.allows_any_guest_to_host()
        && let Some((port, token)) = bridge_credentials(studio)
    {
        studio.bridge.clipboard_guest_pending = true;
        tasks.push(crate::guest_typed_clipboard_task(
            port,
            token,
            studio.portable_root.clone(),
            studio.bridge.clipboard_posted_fingerprint.clone(),
            studio.bridge.clipboard_guest_since,
            clipboard_policy,
        ));
    }
    // Guest-window preferences (borderless, aspect lock) are applied to the
    // engine's window here: the launcher finds it by the QEMU pid and never
    // fights a resize mid-drag — aspect snaps only once the size settles.
    if studio.vm.launched {
        // Window discovery (a process/window enumeration) runs on a
        // blocking worker, never on the UI thread: at most one probe in
        // flight, retried every `periodic + 2` ticks (~2.5 s at the
        // fast tick, ~4 s at the relaxed one) while the pid or window
        // is unknown and a window preference is actually active.
        // Probing (and the Wayland warning) is only worth it for a
        // preference the launcher itself must apply to the window: a
        // shaped VM's aspect is kept by the engine natively, on Wayland
        // included, so only the fallback snap counts as active here.
        // Fullscreen desire counts too: the window must be discovered
        // even when borderless/aspect preferences are off.
        let prefs_active = studio
            .vm_config
            .as_ref()
            .is_some_and(|config| config.borderless || aspect_lock_fallback(config))
            || studio.vm.fullscreen_on
            || studio.vm.fullscreen_applied
            // The IME hook needs the QEMU pid too, so discovery runs
            // for it as well (Windows only — the toggle is inert
            // elsewhere).
            || (cfg!(windows) && studio.form.ime_bridge);
        let probe_reachable = !cfg!(target_os = "linux")
            // Empty display variables count as unset — the platform
            // session spelling (guest_window_session_is_wayland).
            || guest_window_probe_reachable(
                std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty()),
                std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty()),
            );
        if prefs_active && !probe_reachable {
            // Native Wayland has no X11 window to find: say so once
            // instead of retrying silently forever.
            warn_guest_window_unreachable(studio);
        } else if prefs_active
            && (studio.vm.window_pid.is_none() || studio.vm.guest_window.is_none())
            && !studio.vm.window_discovery_pending
            && studio.ticks >= studio.vm.window_next_probe_tick
        {
            studio.vm.window_discovery_pending = true;
            studio.vm.window_next_probe_tick = studio.ticks + periodic + 2;
            let known_pid = studio.vm.window_pid;
            // Stamp the probe with the current boot generation: if the VM
            // stops (and the generation bumps) before it lands, the
            // handler ignores the stale result entirely.
            let generation = studio.vm.window_generation;
            tasks.push(Task::perform(
                async move {
                    let discovered = tokio::task::spawn_blocking(move || {
                        let pid = known_pid.or_else(reims_platform::find_qemu_pid);
                        let window = pid.and_then(reims_platform::find_guest_window);
                        (pid, window)
                    })
                    .await
                    .unwrap_or((None, None));
                    (generation, discovered.0, discovered.1)
                },
                |discovered| {
                    Message::GuestWindowDiscovered(discovered.0, discovered.1, discovered.2)
                },
            ));
        }
        apply_guest_window_preferences(studio);
    }
    // IME hook sync rides the same tick, right after guest-window
    // discovery (whose cached pid it reuses).
    sync_ime_hook(studio);
    if !studio.vm.launched {
        // Idempotent tidy-up only: the generation bump belongs to the
        // stop transition itself (`mark_stopped`, called where
        // `launched` flips to false), so a probe still in flight from
        // this boot is invalidated there — not once per tick here,
        // which would also invalidate probes for a later boot.
        studio.vm.clear_guest_window_state();
        studio.vm.window_discovery_pending = false;
    }
    // Fullscreen hotkey: register while the guest window holds the
    // foreground (piggybacking the discovery state above), drain its
    // events into the same ToggleFullscreen the buttons send.
    sync_fullscreen_hotkey(studio, &mut tasks);
    // The guest reports its addresses about once a minute; reading them back
    // less often than the clipboard loop keeps this to one loopback GET.
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.network_pending
        && studio.ticks.is_multiple_of(30)
        && let Some((port, token)) = bridge_credentials(studio)
    {
        studio.bridge.network_pending = true;
        tasks.push(guest_network_task(
            port,
            token.clone(),
            studio.locale.active,
        ));
        // The bridge clipboard counters ride the same cadence as the
        // network report (one extra loopback GET per cycle), feeding
        // the dashboard Guest Tools summary.
        if !studio.bridge.clipboard_stats_pending {
            studio.bridge.clipboard_stats_pending = true;
            tasks.push(crate::guest_clipboard_stats_task(port, token));
        }
    }
    // The guest agent reports its frontmost app continuously; frontmost
    // changes matter sooner than the minute-cadence network address
    // report above, so read it back every 8 ticks (about 2 s at the
    // fast tick cadence). One poll at a time.
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.active_window_pending
        && studio.ticks.is_multiple_of(8)
        && let Some((port, token)) = bridge_credentials(studio)
    {
        studio.bridge.active_window_pending = true;
        tasks.push(crate::bridge::guest_active_window_task(
            port,
            token,
            studio.locale.active,
        ));
    }
    // A paste the guest agent staged waits on this host to press the paste
    // chord; the agent holds its clipboard until we confirm, so poll it on
    // a short cycle (every 2 ticks). One poll at a time.
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.paste_fetch_pending
        && !studio.bridge.paste_sending
        && studio.ticks.is_multiple_of(2)
        && let Some((port, token)) = bridge_credentials(studio)
    {
        studio.bridge.paste_fetch_pending = true;
        tasks.push(guest_paste_pending_task(port, token, studio.locale.active));
    }
    // Engine host-drop reports: the bridge buffers each report until
    // this poll drains it (whole queue per GET). Same short cycle and
    // one-at-a-time rule as the staged-paste poll above; the handler
    // stages and sends them one at a time through the frontmost slot.
    if studio.vm.launched
        && studio.bridge.healthy
        && !studio.bridge.host_drop_pending
        && studio.ticks.is_multiple_of(2)
        && let Some((port, token)) = bridge_credentials(studio)
    {
        studio.bridge.host_drop_pending = true;
        tasks.push(crate::bridge::host_drop_events_task(
            port,
            token,
            studio.locale.active,
        ));
    }
    // Frontmost-app send: the files are on the host clipboard and the
    // capture contour owes their bridge publication. The tick presses
    // Cmd+V exactly once the posted fingerprint proves publication (and
    // the soft deadline gave the agent its apply moment), or fails
    // honestly at the hard deadline. A staged guest paste in flight owns
    // the chord meanwhile, so the press waits for it.
    if studio.vm.launched {
        // Stamp the first sighting of this send's publication: the
        // agent's apply grace runs from here, not from the bridge post.
        if let Some(pending) = studio.bridge.frontmost_paste.as_mut()
            && pending.published_at.is_none()
            && !pending.expected_fingerprint.is_empty()
            && studio.bridge.clipboard_posted_fingerprint == pending.expected_fingerprint
        {
            pending.published_at = Some(std::time::Instant::now());
        }
        let action = studio.bridge.frontmost_paste.as_ref().map(|pending| {
            frontmost_paste_action(
                pending.started_at.elapsed(),
                pending.published_at.map(|seen| seen.elapsed()),
                pending.sending,
                studio.bridge.paste_sending,
            )
        });
        match action {
            Some(FrontmostPasteAction::Press) => {
                let pre_click = studio
                    .bridge
                    .frontmost_paste
                    .as_ref()
                    .and_then(|pending| pending.pre_click);
                if let Some(pending) = studio.bridge.frontmost_paste.as_mut() {
                    pending.sending = true;
                }
                let keys = paste_chord_keys(studio);
                let socket = vm_qmp_socket(studio);
                tasks.push(crate::frontmost_paste_press_task(keys, socket, pre_click));
            }
            Some(FrontmostPasteAction::Timeout) => {
                studio.bridge.frontmost_paste = None;
                let text = studio.locale.tr("act-frontmost-paste-timeout");
                studio.status = crate::ui::theme::Notice::error(text.clone());
                studio.push_log(text);
                // The send slot is free again: stage the next queued drop.
                tasks.push(kick_host_drop(studio));
            }
            Some(FrontmostPasteAction::Wait) | None => {}
        }
    } else if studio.bridge.frontmost_paste.is_some() || studio.bridge.frontmost_write_pending {
        // The VM stopped under a pending send: drop it silently (the
        // stop transition's notice already covers the session ending).
        studio.bridge.frontmost_paste = None;
        studio.bridge.frontmost_write_pending = false;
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
        // A lifecycle operation in flight explains a missing QEMU pid: our
        // own restart briefly has no process between stop and start, and a
        // pipe (CLI) delete/restart/force-stop is mid-flight on its worker.
        // Counting those ticks as liveness misses would stop the badge
        // from work that is supposed to be happening.
        let lifecycle_pending = studio
            .pending_action
            .as_ref()
            .is_some_and(|job| matches!(job.kind, ActionKind::Launch | ActionKind::Restart))
            || studio.tray.pipe_op_inflight.load(Ordering::Relaxed);
        if studio.ticks.is_multiple_of(periodic) {
            if vm_is_running(studio) {
                studio.vm.liveness_misses = 0;
            } else if !lifecycle_pending {
                let past_grace = studio
                    .vm
                    .started_at
                    .is_none_or(|started| started.elapsed() >= crate::constants::VM_LIVENESS_GRACE);
                if past_grace {
                    studio.vm.liveness_misses = studio.vm.liveness_misses.saturating_add(1);
                }
                if studio.vm.liveness_misses >= crate::constants::VM_LIVENESS_MISSES_TO_STOP {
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
        }
        // The minimized probe is `false` for now: neither iced's window
        // events (no minimized variant) nor the platform crate (its
        // `IsIconic` queries only ever target guest-window handles)
        // expose the launcher window's own iconic state, so the gate
        // is page + cadence only until a probe exists.
        if studio.vm.launched
            && studio.ticks.is_multiple_of(12)
            && !studio.preview.busy
            && should_capture_preview(
                studio.stage == Stage::Dashboard,
                false,
                studio.preview.last_capture,
                Instant::now(),
            )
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
    // A tray that could not be created at boot (e.g. no
    // StatusNotifierWatcher on a stock GNOME session yet) is retried
    // here: boot already called `init_tray` once, so the first tick
    // retry is immediate, and later retries wait out `init_retry_ticks`
    // (counted down in the else branch) before probing again.
    if studio.tray.available || studio.tray.init_retry_ticks == 0 {
        let tray_model = crate::tray::tray_menu_model(studio);
        let tray_status = crate::tray::vm_tray_status(studio);
        let tray_tooltip = crate::tray::tray_tooltip(studio, tray_status);
        if !studio.tray.available {
            studio.tray.available = crate::tray::init_tray(&tray_model, tray_status, &tray_tooltip);
            studio.tray.init_retry_ticks = 20;
            // Retries stay silent (boot already explained an absent or
            // unverified host once); only the unavailable-to-available
            // transition is announced, exactly once.
            if studio.tray.available && studio.tray.tray_watcher_absent_logged {
                studio.tray.tray_watcher_absent_logged = false;
                studio.push_log(studio.locale.tr("act-boot-tray-ready-log"));
            }
        }
        if studio.tray.available {
            let signature = crate::tray::tray_render_signature(&tray_model, tray_status);
            if signature != studio.tray.menu_signature {
                // Advance the signature only when the rebuild landed; on
                // failure keep the old one so the next tick retries instead
                // of believing the new menu/icon is already in place.
                if crate::tray::rebuild_tray(&tray_model, tray_status, &tray_tooltip) {
                    studio.tray.menu_signature = signature;
                }
            }
            for event in crate::tray::poll_tray_events() {
                if let Some(message) = crate::tray::message_for_tray_event(studio, event) {
                    tasks.push(Task::done(message));
                }
            }
        }
    } else {
        studio.tray.init_retry_ticks -= 1;
    }
    // A `--cli focus` (or a second GUI launch) asked this instance forward.
    if studio.tray.pipe_focus.swap(false, Ordering::Relaxed) {
        tasks.push(crate::tray::tray_open_task(studio));
    }
    // A CLI-driven VM delete/restart over the pipe finished: reconcile the
    // cached run state with what the pipe thread just did to the VM.
    let pipe_event = studio.tray.pipe_vm_event.swap(0, Ordering::Relaxed);
    if pipe_event != 0 {
        tasks.push(Task::done(Message::PipeVmEvent(pipe_event)));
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
    // A bridge that exited at adoption (e.g. its bind raced the
    // previous launcher listener's TIME_WAIT sockets after a GUI
    // restart) retries on the periodic tick while its VM stays
    // launched; `stop` returning to `None` is the exited signal, and
    // VM stop clears `launched` so this never resurrects a stopped
    // VM's bridge.
    if studio.stage == Stage::Dashboard
        && studio.vm.launched
        && studio.bridge.stop.is_none()
        && studio.ticks.is_multiple_of(periodic)
    {
        tasks.push(crate::start_bridge(studio));
    }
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
    // its filtered cache refreshes here while the panel is open.
    if studio.show_logs && studio.logs_ui.tab == crate::log_view::LogTab::App {
        super::shell::recompute_log_filter(studio);
    }
    if studio.show_logs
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
        tasks.push(super::shell::spawn_tail_read(
            studio,
            studio.logs_ui.tab,
            false,
        ));
    }
    Task::batch(tasks)
}

/// Syncs the IME hook's gates from the live session and drains
/// dispatcher drop notices into the log.
///
/// The hook is enabled while every lifetime condition holds —
/// setting on (also checked by the caller-facing start), VM
/// launched, bridge healthy — and only against the current boot's
/// QEMU pid: the cached `window_pid` from guest-window discovery
/// wins, with a direct `find_qemu_pid` fallback so the very first
/// ticks before discovery lands still have a target. Both read on
/// this (UI) thread in the current generation, so no stale-boot
/// pid can be applied. The guest-agent flag is synced separately
/// and gates only `VK_PACKET` text inside the callback (without
/// the agent, text keeps flowing into the QEMU window exactly as
/// before).
fn sync_ime_hook(studio: &mut Studio) {
    studio.bridge.ime_healthy_flag.store(
        studio.vm.launched && studio.bridge.healthy,
        Ordering::Relaxed,
    );
    if let Some(hook) = &studio.bridge.ime_hook {
        hook.set_agent_active(studio.bridge.agent_active);
        if studio.vm.launched && studio.bridge.healthy && studio.form.ime_bridge {
            hook.set_enabled(true);
            let pid = studio
                .vm
                .window_pid
                .or_else(reims_platform::find_qemu_pid)
                .unwrap_or(0);
            hook.set_target(pid);
        } else {
            hook.set_enabled(false);
            hook.set_target(0);
        }
    }
    let mut notices = 0usize;
    if let Some(rx) = &studio.bridge.ime_log_rx {
        while rx.try_recv().is_ok() {
            notices += 1;
        }
    }
    for _ in 0..notices {
        let drops = studio
            .bridge
            .ime_probe
            .as_ref()
            .map_or(0, |probe| probe.dispatcher_drops.load(Ordering::Relaxed));
        studio.push_log(
            studio
                .locale
                .tr_count("act-ime-dispatch-dropped-log", drops),
        );
    }
}

/// Stores an off-thread guest-window discovery result. A stale result
/// (generation mismatch: the VM stopped and restarted while the probe
/// ran) is ignored entirely — pending flag included, since the stop
/// transition already cleared it. On a matching generation the pending
/// flag clears and the pid/window are stored only while the VM is still
/// launched, so a probe that lands after a stop cannot resurrect a stale
/// window for the next boot.
pub(super) fn on_guest_window_discovered(
    studio: &mut Studio,
    generation: u64,
    pid: Option<u32>,
    window: Option<reims_platform::GuestWindowHandle>,
) -> Task<Message> {
    if generation != studio.vm.window_generation {
        return Task::none();
    }
    studio.vm.window_discovery_pending = false;
    if studio.vm.launched {
        if pid.is_some() {
            studio.vm.window_pid = pid;
        }
        if window.is_some() {
            // Defense in depth: never silently drop a cached handle
            // that may still own a platform-saved borderless style.
            // A different incoming handle forgets the old style and
            // resets the per-window applied/aspect tracking (the pid
            // is the same by construction — the probe found this
            // window for it — so pid/discovery state are untouched).
            if let Some(old) = studio.vm.guest_window
                && Some(old) != window
            {
                // Same restore-before-forget rule as
                // `clear_guest_window_state`: an applied fullscreen on
                // the replaced handle is exited while its saved
                // placement still exists.
                if studio.vm.fullscreen_applied && reims_platform::is_fullscreen(&old) {
                    let _ = reims_platform::toggle_fullscreen(&old);
                }
                reims_platform::forget_saved_window_style(&old);
                studio.vm.borderless_applied = false;
                studio.vm.fullscreen_applied = false;
                studio.vm.aspect_size = None;
                studio.vm.aspect_stable = 0;
            }
            studio.vm.guest_window = window;
        }
    }
    Task::none()
}

/// Whether a client size's aspect differs from the guest resolution's by
/// more than about two percent (cross-multiplied, no floats).
fn aspect_mismatched(client_w: u32, client_h: u32, guest_w: u32, guest_h: u32) -> bool {
    if client_w == 0 || client_h == 0 || guest_w == 0 || guest_h == 0 {
        return false;
    }
    let lhs = u64::from(client_w) * u64::from(guest_h);
    let rhs = u64::from(client_h) * u64::from(guest_w);
    lhs.abs_diff(rhs).saturating_mul(50) > lhs.max(rhs)
}

/// Whether guest-window discovery can ever succeed on this display setup.
/// The Linux implementation only speaks X11: a native Wayland session
/// (WAYLAND_DISPLAY set, DISPLAY unset) exposes no window to find, so
/// probing would retry silently forever.
fn guest_window_probe_reachable(wayland_display: bool, x11_display: bool) -> bool {
    x11_display || !wayland_display
}

/// Logs the native-Wayland warning at most once per session, so the tick
/// loop cannot spam it.
fn warn_guest_window_unreachable(studio: &mut Studio) {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, Ordering::Relaxed) {
        studio.push_log(studio.locale.tr("guest-window-wayland-unavailable"));
    }
}

/// Surfaces an unsupported fullscreen toggle as an error notice —
/// once per session, so the per-tick apply cannot spam it. Other
/// toggle failures keep the silent fact-derived fallback in
/// [`apply_guest_window_preferences`].
fn warn_fullscreen_unsupported(studio: &mut Studio) {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, Ordering::Relaxed) {
        studio.notify(
            Tone::Error,
            studio.locale.tr("act-guest-window-fullscreen-unsupported"),
        );
    }
}

/// Surfaces a borderless apply the platform refused as an error
/// notice — once per session, like [`warn_fullscreen_unsupported`].
fn warn_borderless_unsupported(studio: &mut Studio) {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, Ordering::Relaxed) {
        studio.notify(
            Tone::Error,
            studio.locale.tr("act-guest-window-borderless-unsupported"),
        );
    }
}

/// Whether the aspect lock falls back to the launcher's own window snap
/// for `config`: lock on, on a mode that supports it, no auto-resolution
/// (whose stored size may not be the guest's actual one), and no shape
/// was emitted for the stored resolution — a shape past the step bound
/// registers as a plain size the window resizes freely. Judged with
/// shape support taken as given: on a pre-shape bundle the legacy env
/// locks a fitting shape natively, so the snap is owed exactly the same
/// cases (the ones whose step does not fit).
fn aspect_lock_fallback(config: &VmConfig) -> bool {
    config.lock_aspect_ratio
        && config.graphics.supports_aspect_lock()
        && !config.auto_resolution
        && !resolution_setting(config.resolution, true, true, true).contains(':')
}

/// Whether the borderless apply may run this tick: fullscreen (desired)
/// outranks it, so a desired fullscreen silences borderless entirely.
fn borderless_allowed(fullscreen_on: bool) -> bool {
    !fullscreen_on
}

/// Whether the aspect snap may run this tick: it stays silent while
/// fullscreen is desired *or* verified applied — a fullscreen window
/// must never be aspect-resized out from under the user.
fn aspect_snap_allowed(fullscreen_on: bool, fullscreen_applied: bool) -> bool {
    !fullscreen_on && !fullscreen_applied
}

/// Applies fullscreen, borderless and aspect-lock preferences to the
/// running guest window, in that priority order. Window discovery is
/// cached per boot; ordinary failures stay silent by design (an engine
/// build owns its window — the launcher only adjusts it when the user
/// asked for a preference it can honor), but an *unsupported*
/// fullscreen/borderless apply (Wayland-native sessions, platforms
/// without the implementation) surfaces as an error notice once per
/// session instead of failing silently forever.
///
/// Fullscreen applied is *derived from the platform fact check* each
/// tick while fullscreen is desired, so a fullscreen set by another
/// actor (the engine itself, a headless `vm fullscreen` CLI) is adopted
/// rather than toggled against; while fullscreen is undesired, an
/// applied fullscreen is exited (fact-guarded, so an external exit is
/// adopted too) and borderless re-applies cleanly afterwards.
fn apply_guest_window_preferences(studio: &mut Studio) {
    let config = studio.vm_config.clone();
    let borderless_on = config.as_ref().is_some_and(|config| config.borderless);
    let aspect_on = config.as_ref().is_some_and(aspect_lock_fallback);
    if !borderless_on
        && !aspect_on
        && !studio.vm.borderless_applied
        && !studio.vm.fullscreen_on
        && !studio.vm.fullscreen_applied
    {
        return;
    }
    // Discovery is asynchronous (see the tick probe above): with no pid
    // or no window yet there is nothing to apply this tick.
    let Some(pid) = studio.vm.window_pid else {
        return;
    };
    if !reims_platform::qemu_process_is_alive(pid) {
        // Reset the cached window state WITHOUT bumping the generation:
        // this is a runtime reset within the current boot, and a
        // legitimately in-flight discovery probe for this boot must
        // still land. Only the stop transition bumps
        // (`VmRuntimeState::mark_stopped`). Clearing restores an
        // applied fullscreen and forgets the platform-saved style for
        // the dead pid's window.
        studio.vm.clear_guest_window_state();
        return;
    }
    let Some(window) = studio.vm.guest_window else {
        return;
    };
    if studio.vm.fullscreen_on {
        if reims_platform::is_fullscreen(&window) {
            studio.vm.fullscreen_applied = true;
        } else {
            // Enter, then trust only the re-read fact: an engine window
            // may resist the move, and applied must not claim otherwise.
            studio.vm.fullscreen_applied = match reims_platform::toggle_fullscreen(&window) {
                Ok(now_fullscreen) => now_fullscreen,
                Err(reims_platform::FullscreenError::Unsupported) => {
                    warn_fullscreen_unsupported(studio);
                    false
                }
                Err(_) => reims_platform::is_fullscreen(&window),
            };
        }
        return;
    }
    if studio.vm.fullscreen_applied {
        if reims_platform::is_fullscreen(&window) {
            match reims_platform::toggle_fullscreen(&window) {
                Ok(now_fullscreen) => {
                    studio.vm.fullscreen_applied = now_fullscreen;
                    if !now_fullscreen {
                        // Our exit restored the original windowed
                        // state; a borderless applied from before
                        // fullscreen is stale because the restore
                        // consumed its saved entry. Resetting lets the
                        // borderless branch below re-apply cleanly.
                        studio.vm.borderless_applied = false;
                    }
                }
                Err(reims_platform::FullscreenError::Unsupported) => {
                    warn_fullscreen_unsupported(studio);
                    studio.vm.fullscreen_applied = reims_platform::is_fullscreen(&window);
                }
                Err(_) => {
                    studio.vm.fullscreen_applied = reims_platform::is_fullscreen(&window);
                }
            }
        } else {
            // Exited externally (engine/CLI): adopt the fact.
            studio.vm.fullscreen_applied = false;
        }
        if studio.vm.fullscreen_applied {
            // The engine resisted the exit; stay out of its way this tick.
            return;
        }
    }
    if borderless_allowed(studio.vm.fullscreen_on) {
        if borderless_on {
            if !studio.vm.borderless_applied {
                if reims_platform::set_borderless(&window, true) {
                    studio.vm.borderless_applied = true;
                } else {
                    // The platform refused the borderless apply
                    // (unsupported session/implementation): say so
                    // once instead of retrying silently every tick.
                    warn_borderless_unsupported(studio);
                }
            }
        } else if studio.vm.borderless_applied && reims_platform::set_borderless(&window, false) {
            studio.vm.borderless_applied = false;
        }
    }
    // The poll-based snap is only the fallback case ([`aspect_lock_fallback`]):
    // a registered shape is kept by the engine window natively, and with
    // auto-resolution the stored resolution may not be the guest's actual
    // one, so no snap of the launcher's applies there either. Fullscreen
    // (desired or applied) silences it outright.
    if aspect_snap_allowed(studio.vm.fullscreen_on, studio.vm.fullscreen_applied)
        && aspect_on
        && let Some(config) = &config
        && let Some((width, height)) = reims_platform::client_size(&window)
    {
        if studio.vm.aspect_size == Some((width, height)) {
            studio.vm.aspect_stable = studio.vm.aspect_stable.saturating_add(1);
        } else {
            studio.vm.aspect_size = Some((width, height));
            studio.vm.aspect_stable = 0;
        }
        if studio.vm.aspect_stable >= 2
            && aspect_mismatched(
                width,
                height,
                config.resolution.width,
                config.resolution.height,
            )
        {
            reims_platform::resize_preserving_aspect(
                &window,
                config.resolution.width,
                config.resolution.height,
            );
            studio.vm.aspect_size = None;
            studio.vm.aspect_stable = 0;
        }
    }
}

/// Reconciles the fullscreen hotkey service with the current tick state
/// and drains its events into `ToggleFullscreen` tasks.
///
/// The chord is registered only while the guest window holds the
/// foreground (the service thread itself applies registration
/// transitions, so calling `set_active` every tick is cheap). A
/// registration failure (chord taken by another app) is logged once per
/// activation via `failure_reported_for`, never per tick.
///
/// The Esc-to-exit hook rides the same service but is independent of
/// the chord preference: while fullscreen is verified applied the
/// service is kept alive and armed via `set_fullscreen_active` (the
/// pid comes from guest-window discovery, with the same direct
/// `find_qemu_pid` fallback `sync_ime_hook` uses), even when the
/// hotkey itself is off — that is the anti-trap exit when a fullscreen
/// guest covers the only monitor. Its `FullscreenEsc` events drain
/// into the same `ToggleFullscreen` path, guarded by `fullscreen_on`
/// so the toggle can only land on the exit (false), and by a
/// per-drain flag so duplicate queued Esc events cannot flip twice.
/// Events are drained every tick the service exists (stale ones are
/// discarded by the guards), so nothing queued before an external
/// exit can fire on a later activation.
fn sync_fullscreen_hotkey(studio: &mut Studio, tasks: &mut Vec<Task<Message>>) {
    let want_chord = studio.fullscreen_hotkey.enabled
        && studio.vm.launched
        && studio
            .vm
            .guest_window
            .is_some_and(|window| reims_platform::window_is_foreground(&window));
    let fullscreen_active = studio.vm.launched && studio.vm.fullscreen_applied;
    if !want_chord && !fullscreen_active && studio.fullscreen_hotkey.service.is_none() {
        studio.fullscreen_hotkey.failure_reported_for = None;
        return;
    }
    if studio.fullscreen_hotkey.service.is_none() {
        match reims_platform::FullscreenHotkeyService::new() {
            Ok(service) => studio.fullscreen_hotkey.service = Some(service),
            Err(error) => {
                if !studio.fullscreen_hotkey.service_failed_reported {
                    studio.fullscreen_hotkey.service_failed_reported = true;
                    studio.notify(
                        Tone::Error,
                        studio
                            .locale
                            .tr_error("act-fullscreen-hotkey-unavailable", error),
                    );
                }
                return;
            }
        }
    }
    let saved_chord = studio.fullscreen_hotkey.saved_chord.clone();
    let guest_pid = if fullscreen_active {
        studio
            .vm
            .window_pid
            .or_else(reims_platform::find_qemu_pid)
            .unwrap_or(0)
    } else {
        0
    };
    let events = studio
        .fullscreen_hotkey
        .service
        .as_ref()
        .map(|service| {
            service.set_fullscreen_active(fullscreen_active, guest_pid);
            if want_chord {
                match reims_platform::parse_hotkey_chord(&saved_chord) {
                    Ok(chord) => service.set_active(&chord),
                    // The saved chord is validated before persisting, so
                    // this is unreachable in practice; never register junk.
                    Err(_) => service.set_inactive(),
                }
            } else {
                service.set_inactive();
            }
            service.poll_events()
        })
        .unwrap_or_default();
    if !want_chord {
        studio.fullscreen_hotkey.failure_reported_for = None;
    }
    let mut esc_exit_queued = false;
    for event in events {
        match event {
            // Stale when the guest lost the foreground between the
            // press and this drain: registration is already gone, so
            // the toggle must not land now.
            reims_platform::HotkeyEvent::Pressed if want_chord => {
                tasks.push(Task::done(Message::ToggleFullscreen));
            }
            reims_platform::HotkeyEvent::Pressed => {}
            // Exit only: `fullscreen_on` must still hold (it flips to
            // false through the queued toggle), and one queued toggle
            // per drain — a second Esc event in the same batch is a
            // duplicate press, not a re-entry.
            reims_platform::HotkeyEvent::FullscreenEsc
                if fullscreen_active && studio.vm.fullscreen_on && !esc_exit_queued =>
            {
                esc_exit_queued = true;
                tasks.push(Task::done(Message::ToggleFullscreen));
            }
            reims_platform::HotkeyEvent::FullscreenEsc => {}
            reims_platform::HotkeyEvent::RegisterFailed if want_chord => {
                if studio.fullscreen_hotkey.failure_reported_for.as_deref()
                    != Some(saved_chord.as_str())
                {
                    studio.fullscreen_hotkey.failure_reported_for = Some(saved_chord.clone());
                    studio.notify(
                        Tone::Error,
                        studio.locale.tr("act-fullscreen-hotkey-unavailable"),
                    );
                }
            }
            reims_platform::HotkeyEvent::RegisterFailed => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PREVIEW_MIN_INTERVAL;
    use super::aspect_lock_fallback;
    use super::aspect_mismatched;
    use super::aspect_snap_allowed;
    use super::borderless_allowed;
    use super::guest_window_probe_reachable;
    use super::should_capture_preview;
    use crate::{SetupStep, Stage};
    use reims_core::prelude::{GraphicsMode, Resolution, VmConfig};
    use std::time::{Duration, Instant};

    fn locked(width: u32, height: u32, graphics: GraphicsMode) -> VmConfig {
        let mut config = VmConfig::new("macos-tahoe");
        config.lock_aspect_ratio = true;
        config.graphics = graphics;
        config.resolution = Resolution { width, height };
        config
    }

    /// The launcher snap is owed only where no shape was emitted: a
    /// fitting locked Reims size is kept natively, a shape past the
    /// step bound (43:18, 1366x768) is not, and neither are an unlocked
    /// or auto-resolution VM or a lock the mode does not support.
    #[test]
    fn aspect_snap_is_only_the_fallback_case() {
        assert!(!aspect_lock_fallback(&locked(
            1920,
            1080,
            GraphicsMode::Reims
        )));
        assert!(aspect_lock_fallback(&locked(
            3440,
            1440,
            GraphicsMode::Reims
        )));
        assert!(aspect_lock_fallback(&locked(
            1366,
            768,
            GraphicsMode::Reims
        )));
        assert!(!aspect_lock_fallback(&locked(
            3440,
            1440,
            GraphicsMode::SvgaSafe
        )));
        let mut unlocked = locked(3440, 1440, GraphicsMode::Reims);
        unlocked.lock_aspect_ratio = false;
        assert!(!aspect_lock_fallback(&unlocked));
        let mut auto = locked(3440, 1440, GraphicsMode::Reims);
        auto.auto_resolution = true;
        assert!(!aspect_lock_fallback(&auto));
    }

    /// Native Wayland exposes no X11 window; XWayland (DISPLAY set) does.
    #[test]
    fn guest_window_probe_is_skipped_only_on_native_wayland() {
        assert!(guest_window_probe_reachable(false, false));
        assert!(guest_window_probe_reachable(false, true));
        assert!(guest_window_probe_reachable(true, true));
        assert!(!guest_window_probe_reachable(true, false));
    }

    /// Priority chain Fullscreen > Borderless > AspectSnap: a desired
    /// fullscreen silences borderless; desired *or* applied fullscreen
    /// silences the aspect snap.
    #[test]
    fn fullscreen_outranks_borderless_and_aspect() {
        assert!(!borderless_allowed(true));
        assert!(borderless_allowed(false));
        assert!(!aspect_snap_allowed(true, false));
        assert!(!aspect_snap_allowed(false, true));
        assert!(!aspect_snap_allowed(true, true));
        assert!(aspect_snap_allowed(false, false));
    }

    /// The preview gate table: Dashboard only, never minimized, and
    /// never two screendumps closer than the minimum interval — while
    /// the first capture and any capture after the interval pass.
    #[test]
    fn preview_capture_gate_table() {
        let now = Instant::now();
        let at = |ago: Duration| Some(now - ago);

        // Dashboard, visible: first capture, inside 900 ms, and at/after it.
        assert!(should_capture_preview(true, false, None, now));
        assert!(!should_capture_preview(
            true,
            false,
            at(PREVIEW_MIN_INTERVAL - Duration::from_millis(1)),
            now
        ));
        assert!(should_capture_preview(
            true,
            false,
            at(PREVIEW_MIN_INTERVAL),
            now
        ));
        assert!(should_capture_preview(
            true,
            false,
            at(Duration::from_secs(30)),
            now
        ));

        // Minimized blocks every timing case.
        assert!(!should_capture_preview(true, true, None, now));
        assert!(!should_capture_preview(
            true,
            true,
            at(Duration::from_secs(30)),
            now
        ));

        // Every non-Dashboard page blocks, timed or not.
        for stage in [
            Stage::Settings,
            Stage::Engine,
            Stage::About,
            Stage::Setup(SetupStep::Welcome),
        ] {
            let dashboard = stage == Stage::Dashboard;
            assert!(!dashboard, "{stage:?} must not count as Dashboard");
            assert!(!should_capture_preview(dashboard, false, None, now));
            assert!(!should_capture_preview(
                dashboard,
                false,
                at(Duration::from_secs(30)),
                now
            ));
        }
        assert!(Stage::Dashboard == Stage::Dashboard);
    }

    #[test]
    fn aspect_mismatch_tolerates_small_differences() {
        assert!(!aspect_mismatched(1920, 1080, 1920, 1080));
        assert!(!aspect_mismatched(1930, 1080, 1920, 1080));
        assert!(!aspect_mismatched(1280, 720, 1920, 1080));
        assert!(aspect_mismatched(1000, 1000, 1920, 1080));
        assert!(aspect_mismatched(2560, 1080, 1920, 1080));
        assert!(!aspect_mismatched(0, 1080, 1920, 1080));
        assert!(!aspect_mismatched(1920, 1080, 0, 0));
    }
}
