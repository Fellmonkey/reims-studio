//! Tick phases for the guest window: discovery, preference application,
//! IME hook sync and the pure preference helpers.

use std::sync::atomic::Ordering;

use iced::Task;

use crate::ui::theme::Tone;
use crate::{Message, Studio};
use reims_core::prelude::{VmConfig, resolution_setting};

/// Guest-window discovery and preference application for a launched VM.
pub(super) fn tick_guest_window(
    studio: &mut Studio,
    tasks: &mut Vec<Task<Message>>,
    periodic: u64,
) {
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
            || (reims_platform::IME_BRIDGE_SUPPORTED && studio.form.ime_bridge);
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
}

/// Idempotent guest-window tidy-up once the VM is no longer launched.
pub(super) fn tick_guest_window_cleanup(studio: &mut Studio) {
    if !studio.vm.launched {
        // Idempotent tidy-up only: the generation bump belongs to the
        // stop transition itself (`mark_stopped`, called where
        // `launched` flips to false), so a probe still in flight from
        // this boot is invalidated there — not once per tick here,
        // which would also invalidate probes for a later boot.
        studio.vm.clear_guest_window_state();
        studio.vm.window_discovery_pending = false;
    }
}

/// Syncs the IME hook's gates from the live session and drains
/// dispatcher drop notices into the log.
///
/// The hook is enabled while every lifetime condition holds —
/// setting on (also checked by the caller-facing start), VM
/// launched, bridge healthy — and targets the pid resolved by
/// [`cached_guest_pid`]: the VM's `qemu.pid` (one small file read) or,
/// before that exists, the pid guest-window discovery last adopted.
/// No fresh process-table scan runs here on the UI thread; only the
/// discovery probe does that, on a worker. The resolved pid belongs
/// to the current boot generation, so no stale-boot pid can be
/// applied. The guest-agent flag is synced separately and gates only
/// `VK_PACKET` text inside the callback (without the agent, text
/// keeps flowing into the QEMU window exactly as before).
pub(super) fn sync_ime_hook(studio: &mut Studio) {
    studio.bridge.ime_healthy_flag.store(
        studio.vm.launched && studio.bridge.healthy,
        Ordering::Relaxed,
    );
    if let Some(hook) = &studio.bridge.ime_hook {
        hook.set_agent_active(studio.bridge.agent_active);
        if studio.vm.launched && studio.bridge.healthy && studio.form.ime_bridge {
            hook.set_enabled(true);
            let pid = cached_guest_pid(studio);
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
pub(crate) fn on_guest_window_discovered(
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

/// The QEMU pid the per-tick services (IME hook, fullscreen Esc hook)
/// target, resolved cheaply on the UI thread: the VM's own `qemu.pid`
/// (one small file read) wins, then the pid guest-window discovery last
/// adopted for this boot. Re-scanning the process table here would stall
/// the UI thread on every tick while the pid or window is unknown; the
/// discovery probe owns that scan and runs on a worker.
pub(super) fn cached_guest_pid(studio: &Studio) -> u32 {
    let vm_dir = crate::actions::ctl::ctl_vm_dir(&studio.portable_root, &studio.vm.name);
    resolve_guest_pid(
        crate::vm_inventory::pidfile_pid(&vm_dir),
        studio.vm.window_pid,
    )
}

/// Pure resolution order of [`cached_guest_pid`]: the pidfile pid, then
/// the last adopted pid, then none (0).
#[must_use]
fn resolve_guest_pid(pidfile: Option<u32>, adopted: Option<u32>) -> u32 {
    pidfile.or(adopted).unwrap_or(0)
}

/// Whether a client size's aspect differs from the guest resolution's by
/// more than about two percent (cross-multiplied, no floats).
pub(super) fn aspect_mismatched(client_w: u32, client_h: u32, guest_w: u32, guest_h: u32) -> bool {
    if client_w == 0 || client_h == 0 || guest_w == 0 || guest_h == 0 {
        return false;
    }
    let lhs = u64::from(client_w) * u64::from(guest_h);
    let rhs = u64::from(client_h) * u64::from(guest_w);
    lhs.abs_diff(rhs).saturating_mul(50) > lhs.max(rhs)
}

/// Whether guest-window discovery can ever succeed on this display setup.
/// The Linux implementation only speaks X11: a native Wayland session
/// exposes no window to find, so probing would retry silently forever.
/// The native-Wayland decision is the one platform spelling; empty display
/// values already count as unset at the call site.
pub(super) fn guest_window_probe_reachable(wayland_display: bool, x11_display: bool) -> bool {
    !reims_platform::guest_window_session_is_wayland(wayland_display, x11_display)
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
pub(super) fn aspect_lock_fallback(config: &VmConfig) -> bool {
    config.lock_aspect_ratio
        && config.graphics.supports_aspect_lock()
        && !config.auto_resolution
        && !resolution_setting(config.resolution, true, true, true).contains(':')
}

/// Whether the borderless apply may run this tick: fullscreen (desired)
/// outranks it, so a desired fullscreen silences borderless entirely.
pub(super) fn borderless_allowed(fullscreen_on: bool) -> bool {
    !fullscreen_on
}

/// Whether the aspect snap may run this tick: it stays silent while
/// fullscreen is desired *or* verified applied — a fullscreen window
/// must never be aspect-resized out from under the user.
pub(super) fn aspect_snap_allowed(fullscreen_on: bool, fullscreen_applied: bool) -> bool {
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

#[cfg(test)]
mod tests {
    use super::{cached_guest_pid, resolve_guest_pid};

    /// The per-tick services resolve a target without a process-table
    /// scan: the VM's pidfile wins, discovery's last adopted pid is the
    /// fallback, and nothing is 0. The pidfile is a real file read here, so
    /// the hook has a target even before discovery ever lands.
    #[test]
    fn guest_pid_resolution_prefers_the_pidfile_then_the_adopted_pid() {
        assert_eq!(resolve_guest_pid(None, None), 0);
        assert_eq!(resolve_guest_pid(Some(7), None), 7);
        assert_eq!(resolve_guest_pid(None, Some(9)), 9);
        assert_eq!(resolve_guest_pid(Some(7), Some(9)), 7);

        let directory = tempfile::tempdir().expect("temp dir");
        let mut studio = crate::test_support::boot_with_root(directory.path());
        studio.vm.window_pid = None;
        assert_eq!(cached_guest_pid(&studio), 0, "nothing known yet");
        let vm_dir = crate::actions::ctl::ctl_vm_dir(directory.path(), &studio.vm.name);
        std::fs::create_dir_all(&vm_dir).expect("vm dir");
        std::fs::write(vm_dir.join("qemu.pid"), "4242").expect("pidfile");
        assert_eq!(
            cached_guest_pid(&studio),
            4242,
            "the pidfile needs no discovery"
        );
        studio.vm.window_pid = Some(77);
        assert_eq!(
            cached_guest_pid(&studio),
            4242,
            "the pidfile is preferred over an adopted pid"
        );
    }
}
