//! Host key translation, modifier mapping and the QEMU qcode table.
//!
//! [`KeymapState`] translates host key transitions (already normalized to
//! [`HostKey`] by the platform backend) into [`GuestInputEvent`]s for the
//! [`crate::input::InputBatcher`]. Modifier keys are mapped through a
//! [`ModifierMap`]; [`SmartModifierConfig`] selects the map from the current
//! focus context (`App windows` turns host Ctrl into guest Cmd except in
//! terminals).

use std::collections::BTreeMap;

use crate::input::{GuestInputEvent, HostKey};

/// Target guest modifier for one host modifier row in [`ModifierMap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModifierTarget {
    /// Guest Control (`ctrl` / `ctrl_r`).
    Ctrl,
    /// Guest Option / Alt (`alt` / `alt_r`).
    Alt,
    /// Guest Command (`meta_l` / `meta_r`).
    Meta,
    /// Guest Shift (`shift` / `shift_r`).
    Shift,
    /// The host modifier is not forwarded to the guest.
    None,
}

/// Host modifier mapping table matching the four `[keymap]` rows of `vm.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModifierMap {
    /// Target of host Ctrl.
    pub ctrl: ModifierTarget,
    /// Target of host Alt.
    pub alt: ModifierTarget,
    /// Target of the host Super / Windows / Command key.
    pub super_key: ModifierTarget,
    /// Target of host Shift.
    pub shift: ModifierTarget,
}

impl ModifierMap {
    /// Raw mapping: Ctrl -> Ctrl, Alt -> Alt, Super -> Meta, Shift -> Shift.
    #[must_use]
    pub const fn raw() -> Self {
        Self {
            ctrl: ModifierTarget::Ctrl,
            alt: ModifierTarget::Alt,
            super_key: ModifierTarget::Meta,
            shift: ModifierTarget::Shift,
        }
    }

    /// macOS preset: Ctrl -> Meta, Alt -> Alt, Super -> Meta, Shift -> Shift.
    #[must_use]
    pub const fn macos() -> Self {
        Self {
            ctrl: ModifierTarget::Meta,
            alt: ModifierTarget::Alt,
            super_key: ModifierTarget::Meta,
            shift: ModifierTarget::Shift,
        }
    }
}

impl Default for ModifierMap {
    fn default() -> Self {
        Self::raw()
    }
}

/// Modifier behaviour selected in `ui_settings` (`"raw" | "mac" | "smart"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SmartModifierMode {
    /// Use the base [`ModifierMap`] unchanged.
    Raw,
    /// Always use [`ModifierMap::macos`].
    Mac,
    /// Use [`ModifierMap::macos`] in apps and [`ModifierMap::raw`] in terminals.
    #[default]
    Smart,
}

/// Configuration of the smart modifier behaviour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmartModifierConfig {
    /// Selected mode; defaults to [`SmartModifierMode::Smart`].
    pub mode: SmartModifierMode,
    /// Bundle identifiers treated as terminal applications, where Ctrl stays
    /// Ctrl (SIGINT and readline shortcuts). Defaults to
    /// [`BUILTIN_TERMINAL_BUNDLES`].
    pub terminal_bundles: Vec<String>,
}

/// Bundle identifiers treated as terminals by default.
pub const BUILTIN_TERMINAL_BUNDLES: &[&str] = &[
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "dev.warp.Warp-Stable",
    "com.mitchellh.ghostty",
    "org.alacritty",
    "net.kovidgoyal.kitty",
    "co.zeit.hyper",
    "com.github.wez.wezterm",
    "com.raphaelamorim.rio",
];

impl Default for SmartModifierConfig {
    fn default() -> Self {
        Self {
            mode: SmartModifierMode::Smart,
            terminal_bundles: BUILTIN_TERMINAL_BUNDLES
                .iter()
                .map(|bundle| (*bundle).to_owned())
                .collect(),
        }
    }
}

/// Focus context deciding the active modifier profile.
///
/// `bundle` and `is_terminal` come from `FrontApp::resolve` (window tree plus
/// the last activate event), not from a single snapshot's `front_pid`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModifierContext {
    /// Bundle identifier of the frontmost application, when known.
    pub bundle: Option<String>,
    /// Set by the caller when the front application is a terminal.
    pub is_terminal: bool,
    /// Keep the host Super/Windows key for the host OS instead of forwarding
    /// it (and combinations held with it) to the guest.
    pub keep_host_super: bool,
}

impl SmartModifierConfig {
    /// Resolves the effective [`ModifierMap`] for `ctx`.
    ///
    /// - `Raw` returns `base` unchanged.
    /// - `Mac` always returns [`ModifierMap::macos`].
    /// - `Smart` returns [`ModifierMap::raw`] for terminals and
    ///   [`ModifierMap::macos`] otherwise.
    ///
    /// In App windows mode ([`ModifierContext::keep_host_super`]) the active
    /// map is always the Windows-style smart layout regardless of `mode`:
    /// terminals keep raw Ctrl and other applications get Ctrl as guest Cmd,
    /// while the host Super target is cleared so the Windows key stays with
    /// the host.
    #[must_use]
    pub fn config_for(&self, base: &ModifierMap, ctx: &ModifierContext) -> ModifierMap {
        let mut map = if ctx.keep_host_super {
            if self.is_terminal(ctx) {
                ModifierMap::raw()
            } else {
                ModifierMap::macos()
            }
        } else {
            match self.mode {
                SmartModifierMode::Raw => *base,
                SmartModifierMode::Mac => ModifierMap::macos(),
                SmartModifierMode::Smart => {
                    if self.is_terminal(ctx) {
                        ModifierMap::raw()
                    } else {
                        ModifierMap::macos()
                    }
                }
            }
        };
        if ctx.keep_host_super {
            map.super_key = ModifierTarget::None;
        }
        map
    }

    /// Returns `true` when `ctx` is a terminal context: either flagged
    /// directly or its bundle identifier is listed in `terminal_bundles`.
    #[must_use]
    pub fn is_terminal(&self, ctx: &ModifierContext) -> bool {
        ctx.is_terminal
            || ctx
                .bundle
                .as_deref()
                .is_some_and(|bundle| self.terminal_bundles.iter().any(|known| known == bundle))
    }
}

/// Maps a host key to its QEMU qcode in the US layout.
///
/// Letters, digits and punctuation follow the physical US positions; the
/// table covers the base block, function keys, modifiers, navigation keys,
/// keypad and lock keys of [`HostKey`]. Returns `None` for a host key with
/// no direct qcode (non-US / printable text without a physical key), in
/// which case a `text` payload is forwarded as [`GuestInputEvent::Text`].
#[must_use]
pub fn qcode_for_host_key(key: HostKey) -> Option<&'static str> {
    use HostKey::{
        A, AltLeft, AltRight, ArrowDown, ArrowLeft, ArrowRight, ArrowUp, B, Backquote, Backslash,
        Backspace, BracketLeft, BracketRight, C, CapsLock, Comma, ControlLeft, ControlRight, D,
        Delete, Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9, E,
        End, Enter, Equal, Escape, F, F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, F13, F14,
        F15, F16, F17, F18, F19, F20, G, H, Home, I, Insert, IntlBackslash, J, K, L, M, MetaLeft,
        MetaRight, Minus, N, NumLock, Numpad0, Numpad1, Numpad2, Numpad3, Numpad4, Numpad5,
        Numpad6, Numpad7, Numpad8, Numpad9, NumpadAdd, NumpadDecimal, NumpadDivide, NumpadEnter,
        NumpadMultiply, NumpadSubtract, O, P, PageDown, PageUp, Pause, Period, PrintScreen, Q,
        Quote, R, S, ScrollLock, Semicolon, ShiftLeft, ShiftRight, Slash, Space, T, Tab, U, V, W,
        X, Y, Z,
    };
    match key {
        A => Some("a"),
        B => Some("b"),
        C => Some("c"),
        D => Some("d"),
        E => Some("e"),
        F => Some("f"),
        G => Some("g"),
        H => Some("h"),
        I => Some("i"),
        J => Some("j"),
        K => Some("k"),
        L => Some("l"),
        M => Some("m"),
        N => Some("n"),
        O => Some("o"),
        P => Some("p"),
        Q => Some("q"),
        R => Some("r"),
        S => Some("s"),
        T => Some("t"),
        U => Some("u"),
        V => Some("v"),
        W => Some("w"),
        X => Some("x"),
        Y => Some("y"),
        Z => Some("z"),
        Digit0 => Some("0"),
        Digit1 => Some("1"),
        Digit2 => Some("2"),
        Digit3 => Some("3"),
        Digit4 => Some("4"),
        Digit5 => Some("5"),
        Digit6 => Some("6"),
        Digit7 => Some("7"),
        Digit8 => Some("8"),
        Digit9 => Some("9"),
        Minus => Some("minus"),
        Equal => Some("equal"),
        BracketLeft => Some("bracket_left"),
        BracketRight => Some("bracket_right"),
        Backslash => Some("backslash"),
        Semicolon => Some("semicolon"),
        Quote => Some("apostrophe"),
        Backquote => Some("grave_accent"),
        Comma => Some("comma"),
        Period => Some("dot"),
        Slash => Some("slash"),
        IntlBackslash => Some("102nd"),
        F1 => Some("f1"),
        F2 => Some("f2"),
        F3 => Some("f3"),
        F4 => Some("f4"),
        F5 => Some("f5"),
        F6 => Some("f6"),
        F7 => Some("f7"),
        F8 => Some("f8"),
        F9 => Some("f9"),
        F10 => Some("f10"),
        F11 => Some("f11"),
        F12 => Some("f12"),
        F13 => Some("f13"),
        F14 => Some("f14"),
        F15 => Some("f15"),
        F16 => Some("f16"),
        F17 => Some("f17"),
        F18 => Some("f18"),
        F19 => Some("f19"),
        F20 => Some("f20"),
        Escape => Some("esc"),
        Tab => Some("tab"),
        CapsLock => Some("caps_lock"),
        Backspace => Some("backspace"),
        Enter => Some("ret"),
        Space => Some("spc"),
        Insert => Some("insert"),
        Delete => Some("delete"),
        Home => Some("home"),
        End => Some("end"),
        PageUp => Some("pgup"),
        PageDown => Some("pgdn"),
        ArrowUp => Some("up"),
        ArrowDown => Some("down"),
        ArrowLeft => Some("left"),
        ArrowRight => Some("right"),
        ShiftLeft => Some("shift"),
        ShiftRight => Some("shift_r"),
        ControlLeft => Some("ctrl"),
        ControlRight => Some("ctrl_r"),
        AltLeft => Some("alt"),
        AltRight => Some("alt_r"),
        MetaLeft => Some("meta_l"),
        MetaRight => Some("meta_r"),
        PrintScreen => Some("print"),
        ScrollLock => Some("scroll_lock"),
        Pause => Some("pause"),
        NumLock => Some("num_lock"),
        Numpad0 => Some("kp_0"),
        Numpad1 => Some("kp_1"),
        Numpad2 => Some("kp_2"),
        Numpad3 => Some("kp_3"),
        Numpad4 => Some("kp_4"),
        Numpad5 => Some("kp_5"),
        Numpad6 => Some("kp_6"),
        Numpad7 => Some("kp_7"),
        Numpad8 => Some("kp_8"),
        Numpad9 => Some("kp_9"),
        NumpadAdd => Some("kp_add"),
        NumpadSubtract => Some("kp_subtract"),
        NumpadMultiply => Some("kp_multiply"),
        NumpadDivide => Some("kp_divide"),
        NumpadDecimal => Some("kp_decimal"),
        NumpadEnter => Some("kp_enter"),
    }
}

/// Stateful translation of host keys into guest input events.
///
/// Tracks which host keys are held, which guest qcodes were emitted for
/// them, and reference counts per guest qcode. Modifier mappings are fixed
/// at the moment a host modifier is pressed: changing the [`ModifierMap`]
/// while a key is held keeps its original target until release.
///
/// Invariants: every emitted guest `Key { down: true }` gets exactly one
/// matching `Key { down: false }` on release (or by `clear` +
/// `InputBatcher::release_all`), and a guest key-up is emitted only when the
/// last host key mapped to that qcode is released.
#[derive(Debug, Clone, Default)]
pub struct KeymapState {
    held_host: BTreeMap<HostKey, PressedHost>,
    guest_holds: BTreeMap<&'static str, u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PressedHost {
    guest_qcode: Option<&'static str>,
}

impl KeymapState {
    /// Creates an empty translation state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Translates one host key transition into events for the input batcher.
    ///
    /// - Auto-repeat (`down = true, repeat = true`) returns an empty vector;
    ///   the guest repeats held keys itself.
    /// - A duplicate `down` for an already held host key is ignored.
    /// - Modifier keys map through `map` and are reference counted per guest
    ///   qcode: the guest key-up is emitted only when the counter reaches
    ///   zero. Hosts Ctrl and Super may both map to `meta_l` in `Smart` mode.
    /// - Regular keys emit their [`qcode_for_host_key`] on press and the
    ///   matching release on up. When no qcode exists, a `text` payload is
    ///   forwarded as [`GuestInputEvent::Text`] (`qcode` wins when present).
    /// - A key-up for a host key that is not held returns an empty vector.
    pub fn translate(
        &mut self,
        key: HostKey,
        down: bool,
        repeat: bool,
        text: Option<char>,
        map: &ModifierMap,
    ) -> Vec<GuestInputEvent> {
        if down {
            self.press(key, repeat, text, map)
        } else {
            self.release(key)
        }
    }

    /// Resets all held-key and reference-count state without emitting events.
    ///
    /// Called after the engine has queued synthetic releases through
    /// [`crate::input::InputBatcher::release_all`].
    pub fn clear(&mut self) {
        self.held_host.clear();
        self.guest_holds.clear();
    }

    /// Guest qcodes currently held down, in deterministic sorted order.
    #[must_use]
    pub fn held_guest_qcodes(&self) -> Vec<&'static str> {
        self.guest_holds.keys().copied().collect()
    }

    fn press(
        &mut self,
        key: HostKey,
        repeat: bool,
        text: Option<char>,
        map: &ModifierMap,
    ) -> Vec<GuestInputEvent> {
        if repeat || self.held_host.contains_key(&key) {
            return Vec::new();
        }
        let modifier = is_modifier_key(key);
        let host_super_held = self
            .held_host
            .keys()
            .any(|held| matches!(held, HostKey::MetaLeft | HostKey::MetaRight));
        if map.super_key == ModifierTarget::None && host_super_held {
            self.held_host
                .insert(key, PressedHost { guest_qcode: None });
            return Vec::new();
        }
        let qcode = if modifier {
            modifier_qcode(map, key)
        } else {
            qcode_for_host_key(key)
        };
        let mut events = Vec::new();
        if let Some(qcode) = qcode {
            let count = self.guest_holds.entry(qcode).or_insert(0);
            *count = count.saturating_add(1);
            events.push(GuestInputEvent::Key {
                qcode: qcode.to_owned(),
                down: true,
            });
        } else if !modifier && let Some(event) = text_fallback(text) {
            events.push(event);
        }
        self.held_host
            .insert(key, PressedHost { guest_qcode: qcode });
        events
    }

    fn release(&mut self, key: HostKey) -> Vec<GuestInputEvent> {
        let Some(pressed) = self.held_host.remove(&key) else {
            return Vec::new();
        };
        let Some(qcode) = pressed.guest_qcode else {
            return Vec::new();
        };
        let Some(count) = self.guest_holds.get_mut(qcode) else {
            return Vec::new();
        };
        if *count > 1 {
            *count -= 1;
            return Vec::new();
        }
        self.guest_holds.remove(qcode);
        vec![GuestInputEvent::Key {
            qcode: qcode.to_owned(),
            down: false,
        }]
    }
}

fn text_fallback(text: Option<char>) -> Option<GuestInputEvent> {
    text.map(|ch| GuestInputEvent::Text {
        text: ch.to_string(),
    })
}

fn is_modifier_key(key: HostKey) -> bool {
    matches!(
        key,
        HostKey::ShiftLeft
            | HostKey::ShiftRight
            | HostKey::ControlLeft
            | HostKey::ControlRight
            | HostKey::AltLeft
            | HostKey::AltRight
            | HostKey::MetaLeft
            | HostKey::MetaRight
    )
}

fn modifier_qcode(map: &ModifierMap, key: HostKey) -> Option<&'static str> {
    let (target, left) = match key {
        HostKey::ShiftLeft => (map.shift, true),
        HostKey::ShiftRight => (map.shift, false),
        HostKey::ControlLeft => (map.ctrl, true),
        HostKey::ControlRight => (map.ctrl, false),
        HostKey::AltLeft => (map.alt, true),
        HostKey::AltRight => (map.alt, false),
        HostKey::MetaLeft => (map.super_key, true),
        HostKey::MetaRight => (map.super_key, false),
        _ => return None,
    };
    match (target, left) {
        (ModifierTarget::Ctrl, true) => Some("ctrl"),
        (ModifierTarget::Ctrl, false) => Some("ctrl_r"),
        (ModifierTarget::Alt, true) => Some("alt"),
        (ModifierTarget::Alt, false) => Some("alt_r"),
        (ModifierTarget::Meta, true) => Some("meta_l"),
        (ModifierTarget::Meta, false) => Some("meta_r"),
        (ModifierTarget::Shift, true) => Some("shift"),
        (ModifierTarget::Shift, false) => Some("shift_r"),
        (ModifierTarget::None, _) => None,
    }
}

#[cfg(test)]
mod tests;
