use crate::{Message, Studio};

/// The opaque sRGB window background of the active theme: the page
/// surface the root container paints, which is what a fully drawn frame
/// shows behind the UI. The Win32 show path primes its class background
/// brush with this, so the area erased before iced's first frame is the
/// theme color (dark or light) instead of the default white flash.
fn window_background(theme: &iced::Theme) -> [u8; 3] {
    let color = crate::ui::theme::page_style(theme)
        .background
        .and_then(|background| match background {
            iced::Background::Color(color) => Some(color),
            _ => None,
        })
        .unwrap_or_else(|| theme.palette().background.base.color);
    let [red, green, blue, _alpha] = color.into_rgba8();
    [red, green, blue]
}

/// The raw handle of an iced main window as a platform `u64` (Win32
/// `HWND` or X11 XID), extracted through the `window::run` callback:
/// the pinned iced re-exports `raw_window_handle` from
/// `iced::window`, and its `Window` trait gives `window_handle()`
/// directly, so no new dependency edge is needed for this. Other
/// handle kinds (Wayland, …) yield `None` — there is no honest raw id
/// to hand the platform hide to.
fn raw_handle_u64(window: &dyn iced::window::Window) -> Option<u64> {
    use iced::window::raw_window_handle::RawWindowHandle;

    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => u64::try_from(handle.hwnd.get()).ok(),
        RawWindowHandle::Xlib(handle) => {
            // `c_ulong` is u64 on Linux (LP64) and u32 on Windows, where
            // this arm is compiled but never taken.
            #[cfg(target_os = "linux")]
            {
                Some(handle.window)
            }
            #[cfg(not(target_os = "linux"))]
            {
                Some(u64::from(handle.window))
            }
        }
        _ => None,
    }
}

/// True-hides the main window `id` through the platform layer.
///
/// The platform call itself runs inside the `window::run` callback, on
/// iced's event-loop thread, where `ShowWindow` belongs; the boolean
/// result comes back as [`Message::WindowHiddenApplied`] so the
/// handler can fall back to minimizing when the hide did not land and
/// can record `hidden` only on success. On Linux/X11 the platform
/// half is only the skip-taskbar message (variant C′), so a successful
/// hide chains the app-side minimize before reporting applied —
/// otherwise the window would stay mapped with no taskbar entry.
pub(crate) fn hide_main_window_task(id: iced::window::Id) -> iced::Task<Message> {
    iced::window::run(id, |window| {
        raw_handle_u64(window).is_some_and(reims_platform::hide_main_window)
    })
    .then(move |applied| {
        #[cfg(target_os = "linux")]
        if applied {
            return iced::window::minimize::<()>(id, true)
                .then(move |()| iced::Task::done(Message::WindowHiddenApplied(id, true)));
        }
        iced::Task::done(Message::WindowHiddenApplied(id, applied))
    })
}

/// [`hide_main_window_task`] for the latest window, for the
/// `--background` startup path where no close request supplied an id.
pub(crate) fn hide_main_window_task_latest() -> iced::Task<Message> {
    iced::window::latest().then(|id| match id {
        Some(id) => hide_main_window_task(id),
        None => iced::Task::none(),
    })
}

/// Applies (or removes) the launch-at-login entry on a blocking
/// worker — the Windows path spawns a bounded PowerShell, which must
/// never run on the UI thread — and reports through
/// [`Message::AutostartFinished`].
pub(crate) fn autostart_apply_task(
    enabled: bool,
    exe: std::path::PathBuf,
    workdir: std::path::PathBuf,
    root: std::path::PathBuf,
) -> iced::Task<Message> {
    iced::Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                reims_platform::apply_autostart(enabled, &exe, &workdir, &root)
            })
            .await
            .unwrap_or_else(|error| Err(format!("autostart task failed: {error}")))
        },
        move |result| Message::AutostartFinished { enabled, result },
    )
}

/// Restores and focuses the main window from the tray: when the window
/// was true-hidden, platform-show it first, then un-minimize (focus
/// does not take while minimized), then gain focus. Tasks are chained,
/// not batched, so the order is guaranteed. The in-memory `hidden`
/// flag clears as the open is issued — the chained minimize(false)
/// restores visibility even if the platform show raced the window
/// manager, and keeping a stale `hidden = true` would misroute the
/// next close decision.
pub(crate) fn tray_open_task(studio: &mut Studio) -> iced::Task<Message> {
    let was_hidden = studio.tray.hidden;
    studio.tray.hidden = false;
    // Opening the window counts as reading the pending launch-app
    // notification, so the tray attention badge clears.
    studio.launch_app.clear_attention();
    // The theme background is read while the studio is borrowed: it
    // primes the Win32 class brush so the prepaint erase is the theme
    // color, not white, on both restore paths.
    let background = window_background(&studio.theme.theme);
    iced::window::latest().then(move |id| match id {
        Some(id) => {
            // Prime before either path: from true-hide the explicit show
            // below paints the brush, from minimized winit's own
            // SW_RESTORE does. The brush is cached per color, so this is
            // one comparison when the theme did not change.
            let prime = prime_background(id, background);
            let show: iced::Task<()> = if was_hidden {
                iced::window::run(id, move |window| {
                    raw_handle_u64(window)
                        .is_some_and(|handle| reims_platform::show_main_window(handle, background))
                })
                .map(|_| ())
            } else {
                iced::Task::none()
            };
            // `then` takes an `FnMut`, so the one-shot show task is
            // taken out of its slot rather than moved out of the closure.
            let mut show = Some(show);
            prime
                .then(move |()| show.take().unwrap_or_else(iced::Task::none))
                .then(move |()| {
                    iced::window::minimize::<()>(id, false)
                        .then(move |()| iced::window::gain_focus(id))
                })
        }
        None => iced::Task::none(),
    })
}

/// Primes the Win32 window class background brush with `background`
/// without changing visibility, so the next erase - the restore from
/// minimized included - paints the theme color instead of white. A no-op
/// off Windows.
fn prime_background(id: iced::window::Id, background: [u8; 3]) -> iced::Task<()> {
    iced::window::run(id, move |window| {
        raw_handle_u64(window)
            .is_some_and(|handle| reims_platform::prime_main_window_background(handle, background))
    })
    .map(|_| ())
}

/// Boot-time [`prime_background`] for the latest window, so the first
/// frame's erase is already the theme color. Scheduled from the boot task
/// batch right after the window opens; a missing window is not an error
/// (the next tray show or resize primes later).
pub(crate) fn prime_main_window_background_task(theme: &iced::Theme) -> iced::Task<Message> {
    let background = window_background(theme);
    iced::window::latest().then(move |id| match id {
        Some(id) => prime_background(id, background).discard::<Message>(),
        None => iced::Task::none(),
    })
}

#[cfg(test)]
mod tests {
    use shadcn_iced::prelude::Mode;

    use crate::ui::{UiPrefs, theme_for};

    /// The primed brush color is exactly the page surface the UI paints
    /// (so the pre-frame erase is invisible), it follows the active mode
    /// instead of being a constant, and the alpha channel is dropped (a
    /// GDI brush has none).
    #[test]
    fn window_background_matches_the_page_surface_in_both_modes() {
        let mut seen = Vec::new();
        for mode in [Mode::Dark, Mode::Light] {
            let theme = theme_for(&UiPrefs {
                mode,
                ..UiPrefs::default()
            });
            let [red, green, blue] = super::window_background(&theme);
            let iced::Background::Color(page) = crate::ui::theme::page_style(&theme)
                .background
                .expect("the page style always paints a background")
            else {
                panic!("the page style is a solid color");
            };
            let [page_red, page_green, page_blue, _alpha] = page.into_rgba8();
            assert_eq!([red, green, blue], [page_red, page_green, page_blue]);
            let luminance =
                0.2126 * f32::from(red) + 0.7152 * f32::from(green) + 0.0722 * f32::from(blue);
            match mode {
                Mode::Dark => assert!(luminance < 128.0, "dark mode stays dark: {luminance}"),
                Mode::Light => assert!(luminance > 128.0, "light mode stays light: {luminance}"),
            }
            seen.push([red, green, blue]);
        }
        assert_ne!(
            seen[0], seen[1],
            "the brush follows the theme, not a constant"
        );
    }
}
