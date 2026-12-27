//! Periodic tick work: progress toasts, gated probes and tray polling.

use std::time::{Duration, Instant};

use iced::Task;

use crate::{Message, Studio};

mod clipboard;
mod hotkey;
mod jobs;
mod window;

pub(super) use jobs::on_adopt_probed;
pub(super) use window::on_guest_window_discovered;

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

/// Periodic tick: runs the independent tick phases in their fixed order.
///
/// Each phase is guarded by its own predicate and only pushes tasks. The
/// order is behavior: phases read state written by earlier ones (liveness
/// before the tray model, window discovery before the IME hook and the
/// fullscreen hotkey), so keep the calls in the order below.
pub(super) fn on_tick(studio: &mut Studio) -> Task<Message> {
    studio.ticks += 1;
    // Tick-counted probes keep their wall-clock cadence: the fast tick gets
    // the 8-tick divisor (2 s), every relaxed tick (2 s visible, 5 s hidden,
    // 1 s hidden-with-bridge-deadlines) runs them once per tick. The
    // time-based phases (host metrics, adoption) carry their own clocks.
    // See `tick_interval` in `boot/tasks.rs` for the cadence itself.
    let fast = !studio.tray.hidden && crate::needs_fast_tick(studio);
    let periodic = if fast { 8 } else { 1 };
    let mut tasks: Vec<Task<Message>> = Vec::new();
    jobs::tick_progress(studio);
    jobs::tick_update_check(studio, &mut tasks);
    jobs::tick_autoinstall(studio, &mut tasks);
    jobs::tick_host_metrics(studio, &mut tasks);
    jobs::tick_bridge_health(studio, &mut tasks, periodic);
    clipboard::tick_clipboard_contours(studio, &mut tasks, periodic);
    window::tick_guest_window(studio, &mut tasks, periodic);
    window::sync_ime_hook(studio);
    window::tick_guest_window_cleanup(studio);
    hotkey::sync_fullscreen_hotkey(studio, &mut tasks);
    clipboard::tick_bridge_polls(studio, &mut tasks);
    clipboard::tick_frontmost_paste(studio, &mut tasks);
    jobs::tick_liveness_and_preview(studio, &mut tasks, periodic);
    jobs::tick_vm_metrics(studio, &mut tasks, periodic);
    jobs::tick_tray(studio, &mut tasks);
    jobs::tick_adopt_vm_and_retry_bridge(studio, &mut tasks, periodic);
    jobs::tick_logs(studio, &mut tasks);
    tasks.push(crate::stream_session::tick(studio));
    tasks.push(super::apps::tick_apps(studio));
    Task::batch(tasks)
}

#[cfg(test)]
mod tests {
    use super::window::{
        aspect_lock_fallback, aspect_mismatched, aspect_snap_allowed, borderless_allowed,
        guest_window_probe_reachable,
    };
    use super::{PREVIEW_MIN_INTERVAL, on_tick, should_capture_preview};
    use crate::TICKS_TO_CLEAR_SENTINEL;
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

    /// `on_tick` runs its phases on an idle studio: the tick counter
    /// advances, the boot sentinel is cleared on its tick, and the tray
    /// retry countdown (a phase with no platform side effects while it is
    /// non-zero) is decremented. Guards the orchestrator wiring after the
    /// phase split.
    #[test]
    fn on_tick_runs_its_phases_on_an_idle_studio() {
        let (_root, mut studio) = crate::test_support::test_studio();
        studio.ticks = TICKS_TO_CLEAR_SENTINEL - 1;
        studio.tray.available = false;
        studio.tray.init_retry_ticks = 5;
        let _task = on_tick(&mut studio);
        assert_eq!(studio.ticks, TICKS_TO_CLEAR_SENTINEL);
        assert!(
            !studio.sentinel.exists(),
            "the sentinel is cleared on its tick"
        );
        assert_eq!(studio.tray.init_retry_ticks, 4, "the tray phase ran");
    }
}
