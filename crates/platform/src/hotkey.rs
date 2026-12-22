//! Fullscreen hotkey: chord parsing plus the registration service.
//!
//! The parser is pure and runs everywhere (ports of the Reims-Go host's
//! `ParseFullscreenHotkey` rules, minus the guest-side matcher): aliases
//! `ctrl`/`control`, `alt`/`option`, `shift`, `meta`/`super`/`win`/`cmd`;
//! a modifier is required except for `F1`–`F12`; duplicate modifiers, a
//! second non-modifier key, an empty chord and the Windows-reserved
//! `Alt+F4`, `Ctrl+Alt+Delete` and `Win+L` are rejected.
//!
//! Registration is Windows-only (`RegisterHotKey` on a message-only
//! window owned by a dedicated service thread). The service exists only
//! while the caller asks for it: [`FullscreenHotkeyService::set_active`]
//! registers the chord, [`FullscreenHotkeyService::set_inactive`]
//! unregisters, and dropping the service shuts the thread down. Events
//! ([`HotkeyEvent::Pressed`], [`HotkeyEvent::RegisterFailed`]) are drained
//! by the caller. While the caller reports an applied fullscreen guest
//! ([`FullscreenHotkeyService::set_fullscreen_active`]), the same thread
//! also owns a temporary low-level keyboard hook that turns an Esc
//! keydown aimed at the guest window into
//! [`HotkeyEvent::FullscreenEsc`] and suppresses it — the anti-trap exit
//! for a fullscreen guest covering the only monitor. Off Windows the
//! same API is an honest no-op stub: it never fires and never fails.

/// The default fullscreen chord.
pub const DEFAULT_FULLSCREEN_HOTKEY: &str = "Ctrl+Shift+F";

/// `MOD_ALT` (the `RegisterHotKey` modifier bit).
#[cfg(any(windows, test))]
const MOD_ALT: u32 = 0x0001;
/// `MOD_CONTROL`.
#[cfg(any(windows, test))]
const MOD_CONTROL: u32 = 0x0002;
/// `MOD_SHIFT`.
#[cfg(any(windows, test))]
const MOD_SHIFT: u32 = 0x0004;
/// `MOD_WIN`.
#[cfg(any(windows, test))]
const MOD_WIN: u32 = 0x0008;
/// `MOD_NOREPEAT`: a held chord fires once, not per auto-repeat.
#[cfg(any(windows, test))]
const MOD_NOREPEAT: u32 = 0x4000;

/// The `RegisterHotKey` modifier mask for a chord: `MOD_NOREPEAT`
/// always, plus one bit per held modifier. Pure (the mask bits are
/// the documented Win32 values, spelled locally) so the mapping is
/// table-tested on every host; only the Windows service consumes it.
#[cfg(any(windows, test))]
pub(crate) fn modifiers_of(chord: &HotkeyChord) -> u32 {
    let mut mask = MOD_NOREPEAT;
    if chord.ctrl {
        mask |= MOD_CONTROL;
    }
    if chord.shift {
        mask |= MOD_SHIFT;
    }
    if chord.alt {
        mask |= MOD_ALT;
    }
    if chord.win {
        mask |= MOD_WIN;
    }
    mask
}

/// One parsed hotkey chord: modifier set plus the virtual-key code of
/// the single non-modifier key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyChord {
    /// Ctrl held.
    pub ctrl: bool,
    /// Shift held.
    pub shift: bool,
    /// Alt held.
    pub alt: bool,
    /// Win/Super held.
    pub win: bool,
    /// Virtual-key code of the non-modifier key.
    pub vk: u32,
    /// Canonical display name of the non-modifier key (`F`, `F5`, `Delete`).
    pub key: String,
}

impl HotkeyChord {
    /// The canonical `Ctrl+Shift+Alt+Win+Key` spelling (modifiers in
    /// that fixed order, absent ones skipped).
    pub fn canonical(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.win {
            parts.push("Win");
        }
        parts.push(&self.key);
        parts.join("+")
    }
}

/// One event from the hotkey service, drained by the app's tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// The registered chord fired.
    Pressed,
    /// Registering the active chord failed (taken by another app, or
    /// the service window could not be created). Sent once per
    /// activation attempt, never per tick.
    RegisterFailed,
    /// Esc went down while fullscreen was reported active and the
    /// foreground window belonged to the guest pid: the keydown was
    /// suppressed (never sent to the guest) and the app should exit
    /// fullscreen. Auto-repeat of a held Esc does not re-fire this.
    FullscreenEsc,
}

/// Named non-modifier keys: upper-case token -> `(vk, canonical name)`.
const NAMED_KEYS: &[(&str, u32, &str)] = &[
    ("ENTER", 0x0D, "Enter"),
    ("RETURN", 0x0D, "Enter"),
    ("SPACE", 0x20, "Space"),
    ("TAB", 0x09, "Tab"),
    ("ESCAPE", 0x1B, "Escape"),
    ("ESC", 0x1B, "Escape"),
    ("BACKSPACE", 0x08, "Backspace"),
    ("INSERT", 0x2D, "Insert"),
    ("DELETE", 0x2E, "Delete"),
    ("HOME", 0x24, "Home"),
    ("END", 0x23, "End"),
    ("PAGEUP", 0x21, "PageUp"),
    ("PAGEDOWN", 0x22, "PageDown"),
    ("UP", 0x26, "Up"),
    ("DOWN", 0x28, "Down"),
    ("LEFT", 0x25, "Left"),
    ("RIGHT", 0x27, "Right"),
];

/// Parses a hotkey chord such as `Ctrl+Shift+F`.
///
/// Rules (see the module docs): `+`-separated tokens, case-insensitive,
/// whitespace around tokens ignored. Rejects an empty chord, empty
/// tokens, duplicate modifiers, more than one non-modifier key, a
/// modifierless chord whose key is not `F1`–`F12`, unsupported keys, and
/// the reserved combinations. The error text is a short English reason
/// for logs; the UI maps invalidity to its own localized note.
pub fn parse_hotkey_chord(raw: &str) -> Result<HotkeyChord, String> {
    if raw.trim().is_empty() {
        return Err(String::from("hotkey is empty"));
    }
    let mut chord = HotkeyChord {
        ctrl: false,
        shift: false,
        alt: false,
        win: false,
        vk: 0,
        key: String::new(),
    };
    for part in raw.split('+') {
        let token = part.trim().to_ascii_uppercase();
        if token.is_empty() {
            return Err(format!("hotkey {raw:?} has an empty part"));
        }
        let modifier: Option<&mut bool> = match token.as_str() {
            "CTRL" | "CONTROL" => Some(&mut chord.ctrl),
            "SHIFT" => Some(&mut chord.shift),
            "ALT" | "OPTION" => Some(&mut chord.alt),
            "WIN" | "META" | "SUPER" | "CMD" => Some(&mut chord.win),
            _ => None,
        };
        if let Some(flag) = modifier {
            if *flag {
                return Err(format!("duplicate hotkey modifier {part:?}"));
            }
            *flag = true;
            continue;
        }
        if chord.vk != 0 {
            return Err(format!(
                "expected one hotkey key, found additional key {part:?}"
            ));
        }
        let (vk, key) =
            parse_key_token(&token).ok_or_else(|| format!("unsupported hotkey key {part:?}"))?;
        chord.vk = vk;
        chord.key = key;
    }
    if chord.vk == 0 {
        return Err(String::from("hotkey requires a key"));
    }
    let any_modifier = chord.ctrl || chord.shift || chord.alt || chord.win;
    let is_function_key = (0x70..=0x7B).contains(&chord.vk);
    if !any_modifier && !is_function_key {
        return Err(format!(
            "hotkey {:?} requires a modifier",
            chord.canonical()
        ));
    }
    // Windows-reserved combinations RegisterHotKey must never claim.
    if (chord.alt && chord.key == "F4")
        || (chord.ctrl && chord.alt && chord.key == "Delete")
        || (chord.win && chord.key == "L")
    {
        return Err(format!(
            "hotkey {:?} is reserved by Windows",
            chord.canonical()
        ));
    }
    Ok(chord)
}

/// What the fullscreen Esc hook should do with one Esc keydown.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EscDecision {
    /// Let the keydown through untouched (no event).
    Pass,
    /// Suppress the keydown (the hook returns 1) and emit
    /// [`HotkeyEvent::FullscreenEsc`].
    SuppressAndExit,
}

/// Pure gate for the Esc-to-exit hook: suppress Esc (and emit
/// [`HotkeyEvent::FullscreenEsc`]) only while fullscreen is reported
/// active *and* the foreground window's pid is the guest's. Every other
/// combination — inactive, no target set (`target_pid == 0`), or focus
/// elsewhere — lets Esc pass exactly as if no hook existed. Pure so the
/// gate is testable without a desktop.
#[cfg(any(windows, test))]
pub(crate) fn esc_decision(active: bool, foreground_pid: u32, target_pid: u32) -> EscDecision {
    if active && crate::ime_hook::foreground_match(target_pid, foreground_pid) {
        EscDecision::SuppressAndExit
    } else {
        EscDecision::Pass
    }
}

/// One non-modifier token -> `(vk, canonical name)`: a letter or digit,
/// `F1`–`F12`, or a named key from [`NAMED_KEYS`].
fn parse_key_token(token: &str) -> Option<(u32, String)> {
    let bytes = token.as_bytes();
    if bytes.len() == 1 {
        let byte = bytes[0];
        if byte.is_ascii_uppercase() || byte.is_ascii_digit() {
            return Some((u32::from(byte), token.to_owned()));
        }
        return None;
    }
    if bytes.len() == 2 && bytes[0] == b'F' && (b'1'..=b'9').contains(&bytes[1]) {
        let vk = 0x70 + u32::from(bytes[1] - b'1');
        return Some((vk, token.to_owned()));
    }
    if matches!(token, "F10" | "F11" | "F12") {
        let vk = 0x79 + u32::from(bytes[2] - b'0');
        return Some((vk, token.to_owned()));
    }
    NAMED_KEYS
        .iter()
        .find(|(name, _, _)| *name == token)
        .map(|(_, vk, canonical)| (*vk, String::from(*canonical)))
}

/// The Windows registration thread; see `hotkey_windows.rs`.
#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 hotkey/window FFI edge; every block carries a SAFETY comment"
)]
#[path = "hotkey_windows.rs"]
mod windows_impl;

/// The off-Windows stub: same API, never fires, never fails.
#[cfg(not(windows))]
mod stub_impl {
    use super::{HotkeyChord, HotkeyEvent};

    /// No-op service (X11 `XGrabKey` registration is a later phase).
    pub(super) struct Service;

    impl Service {
        pub(super) fn new() -> Result<Self, String> {
            Ok(Self)
        }

        pub(super) fn set_active(&self, _chord: &HotkeyChord) {}

        pub(super) fn set_inactive(&self) {}

        pub(super) fn set_fullscreen_active(&self, _active: bool, _target_pid: u32) {}

        pub(super) fn poll_events(&self) -> Vec<HotkeyEvent> {
            Vec::new()
        }
    }
}

#[cfg(not(windows))]
use stub_impl::Service as PlatformService;
#[cfg(windows)]
use windows_impl::Service as PlatformService;

/// Owns the hotkey service thread. Created lazily by the app when a
/// chord should be live; dropping it unregisters and joins the thread.
pub struct FullscreenHotkeyService {
    inner: PlatformService,
}

impl FullscreenHotkeyService {
    /// Starts the service thread.
    ///
    /// # Errors
    ///
    /// Returns the spawn failure text when the thread cannot start
    /// (off Windows this never fails).
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            inner: PlatformService::new()?,
        })
    }

    /// Registers `chord` (replacing any previous registration). Called
    /// by the app only while the guest window holds the foreground.
    pub fn set_active(&self, chord: &HotkeyChord) {
        self.inner.set_active(chord);
    }

    /// Unregisters the chord, if any.
    pub fn set_inactive(&self) {
        self.inner.set_inactive();
    }

    /// Reports whether the guest window is currently in verified
    /// fullscreen, together with the guest (QEMU) pid (`0` = unknown).
    ///
    /// The caller invokes this every tick; it is idempotent — the
    /// low-level Esc hook is installed on the false→true edge and
    /// removed on the true→false edge (on the service thread, the same
    /// one owning `RegisterHotKey`), never per tick. While active, an
    /// Esc keydown whose foreground window belongs to `target_pid` is
    /// suppressed and reported as [`HotkeyEvent::FullscreenEsc`]; every
    /// other Esc passes through untouched. `target_pid` is re-synced on
    /// every call, so a pid change mid-fullscreen needs no reinstall.
    /// Off Windows this is a no-op.
    pub fn set_fullscreen_active(&self, active: bool, target_pid: u32) {
        self.inner.set_fullscreen_active(active, target_pid);
    }

    /// Drains the events queued since the last poll, oldest first.
    pub fn poll_events(&self) -> Vec<HotkeyEvent> {
        self.inner.poll_events()
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_FULLSCREEN_HOTKEY, HotkeyChord, parse_hotkey_chord};

    fn vk_of(chord: &HotkeyChord) -> u32 {
        chord.vk
    }

    /// The `RegisterHotKey` mask table: `MOD_NOREPEAT` (0x4000) is
    /// always set, each modifier adds its one documented bit.
    #[test]
    fn modifiers_of_spells_the_register_hotkey_mask_table() {
        use super::{MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, modifiers_of};

        let chord = |ctrl: bool, shift: bool, alt: bool, win: bool| HotkeyChord {
            ctrl,
            shift,
            alt,
            win,
            vk: u32::from(b'F'),
            key: String::from("F"),
        };
        // The bit values themselves (Win32 `MOD_*`).
        assert_eq!(
            (MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, MOD_NOREPEAT),
            (0x0001, 0x0002, 0x0004, 0x0008, 0x4000)
        );
        let table = [
            ((false, false, false, false), MOD_NOREPEAT),
            ((true, false, false, false), MOD_NOREPEAT | MOD_CONTROL),
            ((false, true, false, false), MOD_NOREPEAT | MOD_SHIFT),
            ((false, false, true, false), MOD_NOREPEAT | MOD_ALT),
            ((false, false, false, true), MOD_NOREPEAT | MOD_WIN),
            ((true, true, false, false), MOD_NOREPEAT | 0x0006),
            ((true, true, true, true), MOD_NOREPEAT | 0x000F),
            ((false, false, true, true), MOD_NOREPEAT | 0x0009),
        ];
        for ((ctrl, shift, alt, win), expected) in table {
            assert_eq!(
                modifiers_of(&chord(ctrl, shift, alt, win)),
                expected,
                "ctrl={ctrl} shift={shift} alt={alt} win={win}"
            );
        }
        // The default chord masks exactly Ctrl+Shift (+norepeat).
        assert_eq!(
            modifiers_of(&parse_hotkey_chord(DEFAULT_FULLSCREEN_HOTKEY).expect("default")),
            0x4006
        );
    }

    #[test]
    fn parses_the_default_and_canonicalizes_aliases() {
        let chord = parse_hotkey_chord(DEFAULT_FULLSCREEN_HOTKEY).expect("default parses");
        assert!(chord.ctrl && chord.shift && !chord.alt && !chord.win);
        assert_eq!(vk_of(&chord), u32::from(b'F'));
        assert_eq!(chord.canonical(), "Ctrl+Shift+F");

        // Aliases, case and spacing canonicalize to one spelling.
        for spelling in [
            "ctrl+shift+f",
            "CONTROL+SHIFT+F",
            " control + shift + f ",
            "Shift+Control+f",
        ] {
            let parsed = parse_hotkey_chord(spelling).expect("alias spelling parses");
            assert_eq!(parsed.canonical(), "Ctrl+Shift+F", "{spelling}");
        }
        for (spelling, canonical) in [
            ("option+f5", "Alt+F5"),
            ("meta+k", "Win+K"),
            ("super+k", "Win+K"),
            ("win+k", "Win+K"),
            ("cmd+k", "Win+K"),
            ("alt+delete", "Alt+Delete"),
        ] {
            let parsed = parse_hotkey_chord(spelling).expect("alias spelling parses");
            assert_eq!(parsed.canonical(), canonical, "{spelling}");
        }
    }

    #[test]
    fn parses_letters_digits_function_and_named_keys() {
        assert_eq!(vk_of(&parse_hotkey_chord("Ctrl+A").expect("letter")), 0x41);
        assert_eq!(vk_of(&parse_hotkey_chord("Ctrl+7").expect("digit")), 0x37);
        // F-keys: F1..=F9 at 0x70.., F10..=F12 at 0x79...
        assert_eq!(vk_of(&parse_hotkey_chord("F1").expect("F1")), 0x70);
        assert_eq!(vk_of(&parse_hotkey_chord("F9").expect("F9")), 0x78);
        assert_eq!(vk_of(&parse_hotkey_chord("F10").expect("F10")), 0x7B - 2);
        assert_eq!(vk_of(&parse_hotkey_chord("F12").expect("F12")), 0x7B);
        assert_eq!(
            vk_of(&parse_hotkey_chord("Ctrl+Enter").expect("Enter")),
            0x0D
        );
        assert_eq!(
            vk_of(&parse_hotkey_chord("Ctrl+Space").expect("Space")),
            0x20
        );
        assert_eq!(
            vk_of(&parse_hotkey_chord("Ctrl+PageDown").expect("PageDown")),
            0x22
        );
        assert_eq!(vk_of(&parse_hotkey_chord("Ctrl+Up").expect("Up")), 0x26);
    }

    #[test]
    fn function_keys_need_no_modifier_but_letters_do() {
        assert!(parse_hotkey_chord("F5").is_ok());
        assert!(parse_hotkey_chord("F12").is_ok());
        for chord in ["F", "7", "Enter", "Delete"] {
            assert!(
                parse_hotkey_chord(chord).is_err(),
                "{chord} must need a modifier"
            );
        }
    }

    #[test]
    fn rejects_duplicates_two_keys_and_empty_parts() {
        for chord in [
            "",
            "   ",
            "Ctrl+Ctrl+F",
            "Ctrl+Control+F",
            "Alt+Option+F",
            "Ctrl+F5+G",
            "Ctrl+Shift",
            "Shift",
            "Ctrl+",
            "+F",
            "Ctrl++F",
            "Ctrl+Boguskey",
            "Ctrl+;",
        ] {
            assert!(
                parse_hotkey_chord(chord).is_err(),
                "{chord:?} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_windows_reserved_chords() {
        for chord in [
            "Alt+F4",
            "Ctrl+Alt+Delete",
            "ctrl+alt+del",
            "Win+L",
            "meta+l",
        ] {
            // `del` is not a supported alias token, so that spelling is
            // rejected as unsupported rather than reserved — either way
            // it must not parse.
            assert!(
                parse_hotkey_chord(chord).is_err(),
                "{chord:?} must be rejected"
            );
        }
        // The reserved spellings with the canonical key names name the
        // reservation in the error.
        let reserved = parse_hotkey_chord("Alt+F4").expect_err("Alt+F4 reserved");
        assert!(reserved.contains("reserved"), "{reserved}");
        let reserved = parse_hotkey_chord("Ctrl+Alt+Delete").expect_err("Ctrl+Alt+Del reserved");
        assert!(reserved.contains("reserved"), "{reserved}");
        let reserved = parse_hotkey_chord("Win+L").expect_err("Win+L reserved");
        assert!(reserved.contains("reserved"), "{reserved}");
    }

    #[test]
    fn stub_service_is_a_honest_noop() {
        // Off Windows this is the stub; on Windows the real service
        // starts here too but no chord is active, so polling is empty
        // and inactive drops cleanly either way.
        let service = super::FullscreenHotkeyService::new().expect("service starts");
        // The process-wide Esc-hook state admits one owner: a second live
        // service would overwrite the first's state and its Drop would
        // disarm the first.
        #[cfg(windows)]
        assert!(
            super::FullscreenHotkeyService::new().is_err(),
            "a second service must be refused while the first is alive"
        );
        service.set_inactive();
        service.set_fullscreen_active(true, 0);
        service.set_fullscreen_active(true, 0);
        service.set_fullscreen_active(false, 0);
        assert!(service.poll_events().is_empty());
    }

    #[test]
    fn esc_decision_requires_active_fullscreen_and_the_guest_foreground() {
        use super::{EscDecision, esc_decision};
        // Active, guest (pid 42) in the foreground: suppress + exit.
        assert_eq!(esc_decision(true, 42, 42), EscDecision::SuppressAndExit);
        // Active, but another window (or no window) is foreground: pass.
        assert_eq!(esc_decision(true, 43, 42), EscDecision::Pass);
        assert_eq!(esc_decision(true, 0, 42), EscDecision::Pass);
        // Inactive: pass even when the guest is foreground.
        assert_eq!(esc_decision(false, 42, 42), EscDecision::Pass);
        // No target set (pid 0): never suppresses, not even pid 0 itself.
        assert_eq!(esc_decision(true, 0, 0), EscDecision::Pass);
        assert_eq!(esc_decision(true, 42, 0), EscDecision::Pass);
        assert_eq!(esc_decision(false, 0, 0), EscDecision::Pass);
    }
}
