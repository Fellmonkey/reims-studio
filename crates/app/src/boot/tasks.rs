//! Tick cadence and the iced subscription.

use crate::Message;
use crate::Stage;
use crate::constants;
use crate::state::InstallerState;
use crate::state::Studio;
use crate::ui::toast::Store;
use iced::Subscription;

/// Period of the relaxed tick while the window is visible and idle.
///
/// Every tick rebuilds the whole view and requests a redraw, so two
/// seconds is the slowest cadence that still feels live for the meters
/// and status lines; sub-second work keeps the fast tick (see
/// [`needs_fast_tick`]).
const IDLE_TICK: std::time::Duration = std::time::Duration::from_secs(2);

/// Period of the tick while the window is hidden to the tray: nobody can
/// see the UI, and tray clicks, window events and close requests arrive
/// through their own event streams, not the tick. The tick still runs so
/// tick-polled facts (the adopt probe, the update check) keep working
/// while hidden.
const HIDDEN_TICK: std::time::Duration = std::time::Duration::from_secs(5);

/// Period of the tick while hidden but a bridge operation with a
/// sub-second deadline is in flight (the frontmost paste press, a staged
/// paste claim): those deadlines are enforced from the tick, so they keep
/// a one-second cadence even without a visible window.
const HIDDEN_BUSY_TICK: std::time::Duration = std::time::Duration::from_secs(1);

/// Whether the toast store currently wants ~60 fps redraws.
///
/// Kept separate from [`subscription`] so the rule is testable without an iced
/// runtime: animation frames are only useful while a spinner is on screen.
pub(crate) fn animation_frames_needed(store: &Store) -> bool {
    store.needs_animation()
}

/// Whether periodic work needs the fast (250 ms) tick right now.
///
/// Every tick rebuilds the whole view and, on the software renderer,
/// re-rasters the entire window — at 4 fps idle that measurably janks
/// scrolling and burns CPU for nothing. The fast tick is therefore
/// owed only where sub-second cadence is actually consumed:
///
/// * the Dashboard with a launched VM (live preview and meters, the
///   paste poll, host-clipboard probes);
/// * a modal or toast on screen (expiry and progress chrome);
/// * a bridge operation in flight whose deadlines are sub-second
///   (a frontmost send — soft/hard deadlines of 1.2 s/3 s — or a
///   staged paste claim the host must press for). The guest-to-host
///   longpoll is *not* listed: it is steady-state while the bridge is
///   healthy and its completion handler restarts it immediately, so
///   the tick only ever launches it, which one second does fine;
/// * any progress operation already in flight (installs, downloads,
///   suspend/compact), as before.
///
/// Everything else keeps its wall-clock cadence at the relaxed tick
/// (two seconds visible, five hidden): the tick handler runs its
/// tick-counted probes once per relaxed tick, host metrics and adoption
/// carry their own clocks, guest-window preferences apply within a tick,
/// and the network/active-window reports simply poll less often while
/// their page is not even visible.
pub(crate) fn needs_fast_tick(studio: &Studio) -> bool {
    (studio.vm.launched && studio.stage == Stage::Dashboard)
        || studio.stream.is_active()
        || studio.form.modal.is_some()
        || studio.snapshots.resize_open
        || studio.snapshots.confirm.is_some()
        || studio.snapshots.start_confirm_installer
        || studio.vm.vm_confirm.is_some()
        || !studio.toasts.is_empty()
        || studio.bridge.clipboard_capture_pending
        || studio.bridge.paste_sending
        || studio.bridge.paste_claim.is_some()
        || studio.bridge.frontmost_paste.is_some()
        || studio.bridge.frontmost_write_pending
        || studio.engine_install.installing
        || matches!(studio.installer.state, InstallerState::Downloading(_))
        || matches!(
            studio.disk_import.state,
            crate::state::DiskImportState::Running
        )
        || studio.suspend.busy
        || studio.data_migrate.running
        || studio
            .vms
            .storage_move
            .as_ref()
            .is_some_and(|state| state.running)
        || studio.autoinstall.busy
        || studio.autoinstall.is_running()
        || studio.snapshots.compacting
        || studio.update.state.is_downloading()
        || studio.pending_action.is_some()
        || studio.launch_app.is_active()
}

/// The tick period for the current state.
///
/// Visible: [`constants::TICK`] while [`needs_fast_tick`], [`IDLE_TICK`]
/// otherwise. Hidden: [`HIDDEN_TICK`], except while a bridge operation
/// with a sub-second deadline is in flight ([`HIDDEN_BUSY_TICK`]).
pub(crate) fn tick_interval(studio: &Studio) -> std::time::Duration {
    if studio.tray.hidden {
        return if bridge_deadline_pending(studio)
            || studio.stream.is_active()
            || studio.launch_app.is_active()
        {
            HIDDEN_BUSY_TICK
        } else {
            HIDDEN_TICK
        };
    }
    if needs_fast_tick(studio) {
        constants::TICK
    } else {
        IDLE_TICK
    }
}

/// Bridge work whose deadlines are shorter than the hidden tick: the
/// frontmost paste is pressed or failed on soft/hard deadlines of
/// 1.2 s/3 s, and a staged paste claim must be confirmed promptly. The
/// phases enforcing them run from the tick, so a hidden window keeps the
/// fast cadence while one of these is in flight.
fn bridge_deadline_pending(studio: &Studio) -> bool {
    studio.bridge.clipboard_capture_pending
        || studio.bridge.paste_sending
        || studio.bridge.paste_claim.is_some()
        || studio.bridge.frontmost_paste.is_some()
        || studio.bridge.frontmost_write_pending
}

/// Whether the ~60 fps animation stream is owed right now.
///
/// Animations are pure eye candy: while the window is hidden there is
/// nothing to animate, so the stream stops even if a toast or the update
/// card still wants frames (they resume on the next tick after showing).
pub(crate) fn animation_subscription_needed(studio: &Studio) -> bool {
    !studio.tray.hidden
        && (animation_frames_needed(&studio.toasts)
            || studio.update.state.is_downloading()
            || studio.github_star.needs_animation())
}

pub(crate) fn subscription(studio: &Studio) -> Subscription<Message> {
    // The tick drives toast expiry and live progress. Its cadence adapts:
    // fast while anything is live, relaxed while idle (see needs_fast_tick).
    let interval = tick_interval(studio);
    let tick = iced::time::every(interval).map(|_| Message::Tick);
    // Window resizes feed the responsive wide/narrow layout choice.
    let window_events = iced::window::events().filter_map(|(_id, event)| match event {
        iced::window::Event::Resized(size) => Some(Message::WindowResized(size)),
        _ => None,
    });
    // The window closes only through this message (see `window_settings`):
    // the handler hides/minimizes to the tray or exits for real.
    let closes = iced::window::close_requests().map(Message::WindowCloseRequested);
    // Tray interactions arrive event-driven instead of waiting for the
    // relaxed idle tick, so clicking Open brings the window back at once.
    let tray_events =
        iced::Subscription::run(crate::tray::tray_event_stream).map(Message::TrayEvent);
    let mut subscriptions = vec![tick, window_events, closes, tray_events];
    // ~60 fps: the toast's canvas spinner follows these full redraws, so the
    // stream only exists while a toast actually animates — or while the
    // update card's progress ring is downloading, or while the GitHub-star
    // popup is entering/exiting. Hidden windows get no animation stream:
    // nothing is on screen, and the next visible tick restarts it.
    if animation_subscription_needed(studio) {
        subscriptions
            .push(iced::time::every(constants::ANIMATION_TICK).map(|_| Message::AnimationTick));
    }
    Subscription::batch(subscriptions)
}

#[cfg(test)]
mod tests {
    use super::{animation_subscription_needed, bridge_deadline_pending, tick_interval};
    use crate::constants;
    use crate::test_support::test_studio;

    /// Visible idle is the relaxed two-second tick, hidden is the slow
    /// five-second tick, and the fast tick is owed exactly while
    /// [`crate::needs_fast_tick`] says so on a visible window.
    #[test]
    fn tick_interval_by_state_table() {
        let (_root, mut studio) = test_studio();
        studio.stage = crate::Stage::Settings;
        studio.tray.hidden = false;
        assert_eq!(tick_interval(&studio), super::IDLE_TICK);

        studio.tray.hidden = true;
        assert_eq!(tick_interval(&studio), super::HIDDEN_TICK);

        // A modal owes sub-second chrome while visible...
        studio.form.modal = Some(crate::Modal::LargeLogCopy);
        studio.tray.hidden = false;
        assert_eq!(tick_interval(&studio), constants::TICK);

        // ...but a hidden window keeps the slow tick: the modal cannot be
        // interacted with, and reopening returns to the fast tick.
        studio.tray.hidden = true;
        assert_eq!(tick_interval(&studio), super::HIDDEN_TICK);
    }

    /// A hidden window keeps a one-second tick while a bridge operation
    /// with a sub-second deadline is in flight, and only then.
    #[test]
    fn hidden_tick_stays_fast_for_bridge_deadlines() {
        let (_root, mut studio) = test_studio();
        studio.tray.hidden = true;
        assert!(!bridge_deadline_pending(&studio));
        assert_eq!(tick_interval(&studio), super::HIDDEN_TICK);

        studio.bridge.frontmost_paste = Some(crate::state::PendingFrontmostPaste {
            files: Vec::new(),
            expected_fingerprint: String::new(),
            started_at: std::time::Instant::now(),
            published_at: None,
            sending: false,
            method: reims_guest_bridge::ClipboardMethod::Copy,
        });
        assert!(bridge_deadline_pending(&studio));
        assert_eq!(tick_interval(&studio), super::HIDDEN_BUSY_TICK);
    }

    /// The 16 ms animation stream is suppressed while the window is
    /// hidden, even when the GitHub-star popup is mid-animation.
    #[test]
    fn animation_stream_stops_while_hidden() {
        let (_root, mut studio) = test_studio();
        studio.github_star.phase = crate::state::GithubStarPhase::Entering;
        studio.tray.hidden = false;
        assert!(animation_subscription_needed(&studio));
        studio.tray.hidden = true;
        assert!(!animation_subscription_needed(&studio));
    }
}
