//! Tick phase for the fullscreen hotkey service: registration sync and
//! event draining.

use iced::Task;

use crate::ui::theme::Tone;
use crate::{Message, Studio};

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
pub(super) fn sync_fullscreen_hotkey(studio: &mut Studio, tasks: &mut Vec<Task<Message>>) {
    // The service backend is Windows-only; elsewhere `new()` is a no-op
    // stub that never fires, so never create it. A setting carried over
    // from a Windows folder then stays visibly off instead of looking
    // alive.
    if !reims_platform::FULLSCREEN_HOTKEY_SUPPORTED {
        studio.fullscreen_hotkey.failure_reported_for = None;
        return;
    }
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
