//! Window close/hide, tray-hide and launch-at-login handlers.

use iced::Task;

use super::super::current_ui_prefs;
use crate::ui::theme::{Notice, Tone};
use crate::{Message, Studio};

/// A close request intercepted from the window (see `window_settings`):
/// with hide-to-tray on, the window true-hides to the tray icon when a
/// tray is available and the platform supports hiding, and minimizes
/// to the taskbar otherwise — either way the launcher keeps running
/// and the tray icon (or the taskbar button) brings it back. With the
/// preference off, or from the tray Quit item and the Exit button, the
/// launcher exits for real through the normal Exit message. The
/// decision itself is the pure [`crate::tray::close_action`] table.
pub(super) fn on_window_close_requested(
    studio: &mut Studio,
    id: iced::window::Id,
) -> Task<Message> {
    match crate::tray::close_action(
        studio.tray.hide,
        studio.tray.available,
        reims_platform::main_window_hide_supported(),
        studio.tray.hidden,
    ) {
        crate::tray::CloseAction::Hide => crate::tray::hide_main_window_task(id),
        crate::tray::CloseAction::Minimize => {
            release_transient_buffers(studio);
            studio.push_log(studio.locale.tr("act-window-minimized-log"));
            iced::window::minimize(id, true)
        }
        crate::tray::CloseAction::Exit => Task::done(Message::Exit),
    }
}

/// The platform hide attempt finished: on success the in-memory
/// `hidden` flag sets (it is the only record of true-hide — iced
/// exposes no visibility query), on failure the close falls back to
/// minimizing so the window never ends up in limbo.
pub(super) fn on_window_hidden_applied(
    studio: &mut Studio,
    id: iced::window::Id,
    applied: bool,
) -> Task<Message> {
    if applied {
        studio.tray.hidden = true;
        release_transient_buffers(studio);
        studio.push_log(studio.locale.tr("act-tray-hidden-log"));
        Task::none()
    } else {
        studio.tray.hidden = false;
        release_transient_buffers(studio);
        studio.push_log(studio.locale.tr("act-tray-hide-failed-log"));
        iced::window::minimize(id, true)
    }
}

/// Frees the app-owned buffers that are cheap to rebuild and worthless
/// while the window is hidden to the tray or minimized.
///
/// The preview frame, the two file tails, the filtered-index cache and a
/// pending large copy/diagnostics payload are all transient view state:
/// the tails re-read when their tab is opened again, the preview
/// re-captures on the next tick after showing (or the next VM start), and
/// the App log (the actual record) is untouched. The clipboard mirrors go
/// only when no VM runs: while one does they are live sync state, not
/// leftovers.
///
/// What this does not (and cannot) return is the iced/vello-cpu render
/// surfaces (window-sized softbuffer and scratch buffers), the cosmic-text
/// font database and the process heap high-water mark: they are owned by
/// the framework, not the app, and Windows keeps freed pages in the heap.
fn release_transient_buffers(studio: &mut Studio) {
    studio.preview.frame = None;
    studio.preview.error = None;
    for tail in &mut studio.logs_ui.tails {
        tail.reset();
    }
    studio.logs_ui.tails_loaded = [false; 2];
    studio.logs_ui.set_vm_launch_text(String::new());
    studio.logs_ui.filtered_cache.clear();
    studio.logs_ui.invalidate_log_caches();
    studio.logs_ui.large_copy_pending = None;
    studio.logs_ui.diagnostics_dialog = None;
    if !studio.vm.launched {
        studio.bridge.clipboard_local = String::new();
        studio.bridge.clipboard_remote = String::new();
        studio.bridge.clipboard_pending_text = None;
    }
}

/// Persists the locale choice through the same single prefs builder every
/// other toggle uses, then confirms in the *new* language — the status
/// line is the first proof the switch took effect.
pub(super) fn save_locale_prefs(studio: &mut Studio) {
    let prefs = current_ui_prefs(studio);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) => studio.status = Notice::key(Tone::Success, "language-saved"),
        Err(error) => {
            studio.status = Notice::key_error("language-not-saved", error);
        }
    }
}

/// Flips the hide-to-tray preference and persists it.
pub(super) fn on_set_hide_to_tray(studio: &mut Studio, enabled: bool) -> Task<Message> {
    studio.tray.hide = enabled;
    let prefs = current_ui_prefs(studio);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) => {
            studio.status = Notice::key(
                Tone::Success,
                if enabled {
                    "act-tray-hide-on"
                } else {
                    "act-tray-hide-off"
                },
            );
        }
        Err(error) => {
            studio.status = Notice::key_error("act-tray-not-saved", error);
        }
    }
    Task::none()
}

/// Flips the autostart-VM preference and persists it. The start itself
/// happens once at the next app launch (see `boot`); this toggle only
/// records the preference.
pub(super) fn on_set_autostart_vm(studio: &mut Studio, enabled: bool) -> Task<Message> {
    studio.tray.autostart_vm = enabled;
    let prefs = current_ui_prefs(studio);
    match crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        Ok(()) => {
            studio.status = Notice::key(
                Tone::Success,
                if enabled {
                    "act-tray-autostart-vm-on"
                } else {
                    "act-tray-autostart-vm-off"
                },
            );
        }
        Err(error) => {
            studio.status = Notice::key_error("act-tray-not-saved", error);
        }
    }
    Task::none()
}

/// Flips launch-at-login: persists the preference, then applies the
/// entry (Startup shortcut / autostart desktop file) on a worker. A
/// persistence failure reverts the in-memory toggle; an apply failure
/// is reported (and rolled back) by [`on_autostart_finished`].
pub(super) fn on_set_autostart_app(studio: &mut Studio, enabled: bool) -> Task<Message> {
    studio.tray.autostart_app = enabled;
    let prefs = current_ui_prefs(studio);
    if let Err(error) = crate::ui::save_ui_prefs(&studio.portable_root, &prefs) {
        studio.tray.autostart_app = !enabled;
        studio.status = Notice::key_error("act-tray-not-saved", error);
        return Task::none();
    }
    match crate::fsutil::launch_target() {
        Ok(exe) => crate::tray::autostart_apply_task(
            enabled,
            exe,
            studio.portable_root.clone(),
            studio.portable_root.clone(),
        ),
        Err(error) => {
            studio.tray.autostart_app = !enabled;
            studio.status = Notice::key_error("act-tray-autostart-failed", error);
            Task::none()
        }
    }
}

/// The launch-at-login entry write finished. Success confirms the
/// toggle in the status line; failure rolls the preference back (in
/// memory and on disk, best effort) and reports the entry error —
/// never a panic, never a silent lie about the toggle's state.
pub(super) fn on_autostart_finished(
    studio: &mut Studio,
    enabled: bool,
    result: Result<(), String>,
) -> Task<Message> {
    match result {
        Ok(()) => {
            studio.tray.autostart_app = enabled;
            studio.status = Notice::key(
                Tone::Success,
                if enabled {
                    "act-tray-autostart-on"
                } else {
                    "act-tray-autostart-off"
                },
            );
            return Task::done(Message::RefreshHostIntegration);
        }
        Err(error) => {
            studio.tray.autostart_app = !enabled;
            let prefs = current_ui_prefs(studio);
            let _ = crate::ui::save_ui_prefs(&studio.portable_root, &prefs);
            studio.status = Notice::key_error("act-tray-autostart-failed", &error);
            studio.push_log(studio.locale.tr_error("act-tray-autostart-failed", error));
        }
    }
    Task::none()
}

#[cfg(test)]
mod tests {
    use crate::screen::Frame;
    use crate::test_support::test_studio;

    /// A frame with a one-pixel RGBA handle, standing in for a capture.
    fn frame() -> Frame {
        Frame {
            handle: iced::widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]),
            width: 1,
            height: 1,
            blank: false,
        }
    }

    /// Hide-to-tray releases the transient buffers (preview, log tails,
    /// filtered cache, pending copy) and keeps the App log, while the
    /// clipboard mirrors survive iff a VM is still running.
    #[test]
    fn hiding_releases_transient_buffers_but_keeps_the_app_log() {
        let (_root, mut studio) = test_studio();
        studio.push_log("kept line");
        studio.preview.frame = Some(frame());
        studio.preview.error = Some(String::from("stale"));
        studio.logs_ui.tails[0].seed(vec![String::from("tail line")], String::new(), 9);
        studio.logs_ui.tails_loaded = [true, true];
        studio.logs_ui.vm_launch_text = String::from("launch tail");
        studio.logs_ui.filtered_cache = vec![0, 1, 2];
        studio.logs_ui.large_copy_pending = Some(String::from("pending"));
        studio.bridge.clipboard_local = String::from("host text");
        studio.bridge.clipboard_remote = String::from("guest text");
        studio.bridge.clipboard_pending_text = Some(String::from("in between"));

        // No VM: the mirrors are leftovers too.
        studio.vm.launched = false;
        super::release_transient_buffers(&mut studio);
        assert!(studio.preview.frame.is_none());
        assert!(studio.preview.error.is_none());
        assert!(
            studio
                .logs_ui
                .tails
                .iter()
                .all(|tail| tail.lines.is_empty())
        );
        assert_eq!(studio.logs_ui.tails_loaded, [false, false]);
        assert!(studio.logs_ui.vm_launch_text.is_empty());
        assert!(studio.logs_ui.filtered_cache.is_empty());
        assert!(studio.logs_ui.large_copy_pending.is_none());
        assert!(studio.bridge.clipboard_local.is_empty());
        assert!(studio.bridge.clipboard_remote.is_empty());
        assert!(studio.bridge.clipboard_pending_text.is_none());
        assert!(
            !studio.logs.is_empty(),
            "the App log is the record and must survive"
        );

        // With a VM running the mirrors are live sync state and stay.
        studio.bridge.clipboard_local = String::from("host text");
        studio.bridge.clipboard_remote = String::from("guest text");
        studio.vm.launched = true;
        super::release_transient_buffers(&mut studio);
        assert_eq!(studio.bridge.clipboard_local, "host text");
        assert_eq!(studio.bridge.clipboard_remote, "guest text");
    }
}
