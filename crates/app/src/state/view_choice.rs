//! Pure decisions for the display-profile and Stream view selection.
//!
//! Picking a preferred view (`Window`, `App windows` or `Mac mode`) means
//! different things depending on what the active VM is doing: a stopped VM
//! only records the preference, an attached Stream session switches views
//! live, and a running VM in the other profile needs a restart. Keeping the
//! table here lets the Apps page, the Settings cards and the handlers share
//! one answer and tests cover every cell.

use reims_core::prelude::{DefaultViewMode, StreamView};

/// The display profile the active VM is effectively running in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunningProfile {
    /// No VM process is running.
    Stopped,
    /// The classic engine window profile is running.
    Window,
    /// The Stream profile is running; `session` says whether the in-process
    /// Stream engine is attached.
    Stream {
        /// Whether a Stream session is active for the VM.
        session: bool,
    },
}

/// Derives the running profile from the VM-running and session-active facts.
pub(crate) fn running_profile(vm_running: bool, session_active: bool) -> RunningProfile {
    if !vm_running {
        RunningProfile::Stopped
    } else if session_active {
        RunningProfile::Stream { session: true }
    } else {
        RunningProfile::Window
    }
}

/// What picking a preferred view mode must do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewChoiceOutcome {
    /// Save the preference only; nothing running to switch.
    Persist,
    /// Save the preference and switch the active Stream session's view now.
    SwitchLive,
    /// Save the preference; the running VM needs a restart to apply it.
    RestartNeeded,
}

/// Outcome of picking `desired` while the VM runs in `running`.
pub(crate) fn view_choice_outcome(
    running: RunningProfile,
    desired: DefaultViewMode,
) -> ViewChoiceOutcome {
    match (running, desired) {
        (RunningProfile::Stopped, _) => ViewChoiceOutcome::Persist,
        (RunningProfile::Window, DefaultViewMode::Window) => ViewChoiceOutcome::Persist,
        (RunningProfile::Window, _) => ViewChoiceOutcome::RestartNeeded,
        (RunningProfile::Stream { session: true }, DefaultViewMode::Window) => {
            ViewChoiceOutcome::RestartNeeded
        }
        (RunningProfile::Stream { session: true }, _) => ViewChoiceOutcome::SwitchLive,
        (RunningProfile::Stream { session: false }, _) => ViewChoiceOutcome::RestartNeeded,
    }
}

/// Whether the UI should show the restart-required hint for the saved
/// `preferred` mode while the VM runs in `running`.
pub(crate) fn restart_hint_needed(running: RunningProfile, preferred: DefaultViewMode) -> bool {
    match running {
        RunningProfile::Stopped => false,
        RunningProfile::Window => preferred != DefaultViewMode::Window,
        RunningProfile::Stream { session: true } => preferred == DefaultViewMode::Window,
        RunningProfile::Stream { session: false } => true,
    }
}

/// The preference mode a Stream view switch records.
pub(crate) fn mode_for_view(view: StreamView) -> DefaultViewMode {
    match view {
        StreamView::AppWindows => DefaultViewMode::AppWindows,
        StreamView::MacMode => DefaultViewMode::MacMode,
    }
}

/// The mode highlighted by the view control for the current state: the live
/// Stream view while a session is attached, the running Window profile while
/// it runs, and the saved preference otherwise.
pub(crate) fn selected_view(
    running: RunningProfile,
    preferred: DefaultViewMode,
    active_view: StreamView,
) -> DefaultViewMode {
    match running {
        RunningProfile::Stopped => preferred,
        RunningProfile::Window => DefaultViewMode::Window,
        RunningProfile::Stream { session: true } => mode_for_view(active_view),
        RunningProfile::Stream { session: false } => preferred,
    }
}

/// Localized label key of a preferred view mode.
pub(crate) fn preferred_mode_key(mode: DefaultViewMode) -> &'static str {
    match mode {
        DefaultViewMode::Window => "view-preferred-window",
        DefaultViewMode::AppWindows => "view-preferred-app-windows",
        DefaultViewMode::MacMode => "view-preferred-mac-mode",
    }
}

/// Localized label key of the display profile of `mode`.
pub(crate) fn profile_key(mode: DefaultViewMode) -> &'static str {
    match mode.display_profile() {
        reims_core::prelude::DisplayProfile::Window => "view-profile-window",
        reims_core::prelude::DisplayProfile::Stream => "view-profile-stream",
    }
}

/// Status notice key announced after switching the active Stream view.
pub(crate) fn view_switched_key(view: StreamView) -> &'static str {
    match view {
        StreamView::AppWindows => "view-mode-switched-app-windows",
        StreamView::MacMode => "view-mode-switched-mac-mode",
    }
}

#[cfg(test)]
mod tests {
    use super::{
        RunningProfile, ViewChoiceOutcome, mode_for_view, preferred_mode_key, profile_key,
        restart_hint_needed, running_profile, selected_view, view_choice_outcome,
        view_switched_key,
    };
    use reims_core::prelude::{DefaultViewMode, StreamView};

    const MODES: [DefaultViewMode; 3] = [
        DefaultViewMode::Window,
        DefaultViewMode::AppWindows,
        DefaultViewMode::MacMode,
    ];

    #[test]
    fn stopped_vm_only_persists_the_preference() {
        for mode in MODES {
            assert_eq!(
                view_choice_outcome(RunningProfile::Stopped, mode),
                ViewChoiceOutcome::Persist,
                "{mode:?}"
            );
            assert!(!restart_hint_needed(RunningProfile::Stopped, mode));
        }
    }

    #[test]
    fn window_profile_switches_only_after_a_restart() {
        assert_eq!(
            view_choice_outcome(RunningProfile::Window, DefaultViewMode::Window),
            ViewChoiceOutcome::Persist
        );
        for mode in [DefaultViewMode::AppWindows, DefaultViewMode::MacMode] {
            assert_eq!(
                view_choice_outcome(RunningProfile::Window, mode),
                ViewChoiceOutcome::RestartNeeded,
                "{mode:?}"
            );
            assert!(restart_hint_needed(RunningProfile::Window, mode));
        }
        assert!(!restart_hint_needed(
            RunningProfile::Window,
            DefaultViewMode::Window
        ));
    }

    #[test]
    fn active_stream_session_switches_stream_views_live() {
        for mode in [DefaultViewMode::AppWindows, DefaultViewMode::MacMode] {
            assert_eq!(
                view_choice_outcome(RunningProfile::Stream { session: true }, mode),
                ViewChoiceOutcome::SwitchLive,
                "{mode:?}"
            );
            assert!(!restart_hint_needed(
                RunningProfile::Stream { session: true },
                mode
            ));
        }
        assert_eq!(
            view_choice_outcome(
                RunningProfile::Stream { session: true },
                DefaultViewMode::Window
            ),
            ViewChoiceOutcome::RestartNeeded
        );
        assert!(restart_hint_needed(
            RunningProfile::Stream { session: true },
            DefaultViewMode::Window
        ));
    }

    #[test]
    fn running_stream_vm_without_session_needs_a_restart() {
        for mode in MODES {
            assert_eq!(
                view_choice_outcome(RunningProfile::Stream { session: false }, mode),
                ViewChoiceOutcome::RestartNeeded,
                "{mode:?}"
            );
            assert!(restart_hint_needed(
                RunningProfile::Stream { session: false },
                mode
            ));
        }
    }

    #[test]
    fn running_profile_follows_running_and_session_facts() {
        assert_eq!(running_profile(false, false), RunningProfile::Stopped);
        assert_eq!(running_profile(false, true), RunningProfile::Stopped);
        assert_eq!(running_profile(true, false), RunningProfile::Window);
        assert_eq!(
            running_profile(true, true),
            RunningProfile::Stream { session: true }
        );
    }

    #[test]
    fn selected_view_follows_the_live_session_and_otherwise_the_preference() {
        assert_eq!(
            selected_view(
                RunningProfile::Stopped,
                DefaultViewMode::MacMode,
                StreamView::AppWindows
            ),
            DefaultViewMode::MacMode
        );
        assert_eq!(
            selected_view(
                RunningProfile::Window,
                DefaultViewMode::MacMode,
                StreamView::AppWindows
            ),
            DefaultViewMode::Window
        );
        assert_eq!(
            selected_view(
                RunningProfile::Stream { session: true },
                DefaultViewMode::Window,
                StreamView::MacMode
            ),
            DefaultViewMode::MacMode
        );
        assert_eq!(
            selected_view(
                RunningProfile::Stream { session: false },
                DefaultViewMode::AppWindows,
                StreamView::MacMode
            ),
            DefaultViewMode::AppWindows
        );
    }

    #[test]
    fn view_and_mode_keys_cover_every_value() {
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        for mode in MODES {
            assert_ne!(
                tr.format(preferred_mode_key(mode)),
                preferred_mode_key(mode)
            );
            assert_ne!(tr.format(profile_key(mode)), profile_key(mode));
        }
        for view in [StreamView::AppWindows, StreamView::MacMode] {
            assert_eq!(mode_for_view(view).stream_view(), Some(view));
            assert_ne!(tr.format(view_switched_key(view)), view_switched_key(view));
        }
        assert_eq!(mode_for_view(StreamView::MacMode), DefaultViewMode::MacMode);
    }
}
