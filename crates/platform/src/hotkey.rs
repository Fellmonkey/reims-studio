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
//! window owned by a dedicated service thread — the Go host's low-level
//! keyboard hook deliberately is *not* ported). The service exists only
//! while the caller asks for it: [`FullscreenHotkeyService::set_active`]
//! registers the chord, [`FullscreenHotkeyService::set_inactive`]
//! unregisters, and dropping the service shuts the thread down. Events
//! ([`HotkeyEvent::Pressed`], [`HotkeyEvent::RegisterFailed`]) are drained
//! by the caller. Off Windows the same API is an honest no-op stub: it
//! never fires and never fails.

/// The default fullscreen chord.
pub const DEFAULT_FULLSCREEN_HOTKEY: &str = "Ctrl+Shift+F";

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
        service.set_inactive();
        assert!(service.poll_events().is_empty());
    }
}
