//! Host session and capability facts shared by the app layer.
//!
//! The capability constants pin where two optional host integrations
//! actually exist, so the app can disable their settings honestly
//! instead of probing `cfg!(windows)` itself (or, worse, silently
//! keeping state that the stub backends swallow): the IME bridge is a
//! Windows `WH_KEYBOARD_LL` hook (`crate::ime_hook`) and the
//! fullscreen hotkey service is Windows `RegisterHotKey`
//! (`crate::hotkey`); off Windows both are `Ok` no-op stubs that
//! never install and never fire.
//!
//! The Wayland predicate is the one spelling every session check
//! shares: a native Wayland session is `WAYLAND_DISPLAY` set to a
//! non-empty value with `DISPLAY` unset or empty. Empty-string
//! variables count as unset — the platform probe's reading, so an
//! exported-but-blank variable can never pose as a session.

/// Whether the IME bridge hook can run on this host: only on Windows,
/// where the `WH_KEYBOARD_LL` hook lives. Off Windows
/// [`crate::ImeHookHandle::start`] is an honest no-op stub that never
/// reports active, so the app disables the bridge toggle there.
pub const IME_BRIDGE_SUPPORTED: bool = cfg!(windows);

/// Whether the fullscreen hotkey service can run on this host: only
/// on Windows, where `RegisterHotKey` lives. Off Windows
/// [`crate::FullscreenHotkeyService`] never fires, so the app
/// disables the hotkey toggle (and ignores a persisted
/// `fullscreen_hotkey_enabled` carried over from a Windows folder)
/// there instead of looking enabled while dead.
pub const FULLSCREEN_HOTKEY_SUPPORTED: bool = cfg!(windows);

/// Whether the guest-window session is native Wayland, from the two
/// display variables' non-emptiness: `WAYLAND_DISPLAY` is set
/// (non-empty) and `DISPLAY` is not (unset or empty). Under XWayland
/// both are set and the session is not native Wayland — X11 clients
/// are visible there, Wayland-native ones are not. Pure so every
/// caller shares one table-tested spelling.
#[must_use]
pub fn guest_window_session_is_wayland(wayland_nonempty: bool, display_nonempty: bool) -> bool {
    wayland_nonempty && !display_nonempty
}

/// [`guest_window_session_is_wayland`] over the live environment:
/// each variable counts only when set to a non-empty value, so an
/// empty-string `WAYLAND_DISPLAY`/`DISPLAY` reads as unset.
#[must_use]
pub fn guest_window_session_is_wayland_live() -> bool {
    guest_window_session_is_wayland(env_nonempty("WAYLAND_DISPLAY"), env_nonempty("DISPLAY"))
}

/// Whether an environment value counts: present and non-empty.
fn nonempty(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| !value.is_empty())
}

/// Whether `name` is set to a non-empty value in the environment.
fn env_nonempty(name: &str) -> bool {
    nonempty(std::env::var_os(name).as_deref())
}

#[cfg(test)]
mod tests {
    use super::{
        FULLSCREEN_HOTKEY_SUPPORTED, IME_BRIDGE_SUPPORTED, guest_window_session_is_wayland,
    };

    #[test]
    fn native_wayland_needs_wayland_without_display() {
        // (wayland_nonempty, display_nonempty, expected): X11-only,
        // XWayland (both set), native Wayland, and display-less.
        let table = [
            (false, true, false),
            (true, true, false),
            (true, false, true),
            (false, false, false),
        ];
        for (wayland, display, expected) in table {
            assert_eq!(
                guest_window_session_is_wayland(wayland, display),
                expected,
                "wayland_nonempty={wayland} display_nonempty={display}"
            );
        }
    }

    /// Empty-string variables count as unset before the predicate runs.
    #[test]
    fn empty_environment_values_count_as_unset() {
        use std::ffi::OsStr;

        let table = [
            (None, false),
            (Some(""), false),
            (Some("wayland-0"), true),
            (Some(":0"), true),
            // Whitespace is a (bogus but) non-empty value: the
            // predicate treats it as set, exactly like var_os does.
            (Some(" "), true),
        ];
        for (value, expected) in table {
            assert_eq!(
                super::nonempty(value.map(OsStr::new)),
                expected,
                "value={value:?}"
            );
        }
    }

    #[test]
    fn capability_consts_match_the_windows_only_backends() {
        // Both backends are Windows-only stubs elsewhere (see the
        // module docs); the consts must never drift from that fact.
        assert_eq!(IME_BRIDGE_SUPPORTED, cfg!(windows));
        assert_eq!(FULLSCREEN_HOTKEY_SUPPORTED, cfg!(windows));
    }
}
