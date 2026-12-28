use std::collections::{BTreeMap, HashSet};

use proptest::prelude::*;

use super::*;

const ALL_KEYS: [HostKey; 112] = [
    HostKey::A,
    HostKey::B,
    HostKey::C,
    HostKey::D,
    HostKey::E,
    HostKey::F,
    HostKey::G,
    HostKey::H,
    HostKey::I,
    HostKey::J,
    HostKey::K,
    HostKey::L,
    HostKey::M,
    HostKey::N,
    HostKey::O,
    HostKey::P,
    HostKey::Q,
    HostKey::R,
    HostKey::S,
    HostKey::T,
    HostKey::U,
    HostKey::V,
    HostKey::W,
    HostKey::X,
    HostKey::Y,
    HostKey::Z,
    HostKey::Digit0,
    HostKey::Digit1,
    HostKey::Digit2,
    HostKey::Digit3,
    HostKey::Digit4,
    HostKey::Digit5,
    HostKey::Digit6,
    HostKey::Digit7,
    HostKey::Digit8,
    HostKey::Digit9,
    HostKey::Minus,
    HostKey::Equal,
    HostKey::BracketLeft,
    HostKey::BracketRight,
    HostKey::Backslash,
    HostKey::Semicolon,
    HostKey::Quote,
    HostKey::Backquote,
    HostKey::Comma,
    HostKey::Period,
    HostKey::Slash,
    HostKey::IntlBackslash,
    HostKey::F1,
    HostKey::F2,
    HostKey::F3,
    HostKey::F4,
    HostKey::F5,
    HostKey::F6,
    HostKey::F7,
    HostKey::F8,
    HostKey::F9,
    HostKey::F10,
    HostKey::F11,
    HostKey::F12,
    HostKey::F13,
    HostKey::F14,
    HostKey::F15,
    HostKey::F16,
    HostKey::F17,
    HostKey::F18,
    HostKey::F19,
    HostKey::F20,
    HostKey::Escape,
    HostKey::Tab,
    HostKey::CapsLock,
    HostKey::Backspace,
    HostKey::Enter,
    HostKey::Space,
    HostKey::Insert,
    HostKey::Delete,
    HostKey::Home,
    HostKey::End,
    HostKey::PageUp,
    HostKey::PageDown,
    HostKey::ArrowUp,
    HostKey::ArrowDown,
    HostKey::ArrowLeft,
    HostKey::ArrowRight,
    HostKey::ShiftLeft,
    HostKey::ShiftRight,
    HostKey::ControlLeft,
    HostKey::ControlRight,
    HostKey::AltLeft,
    HostKey::AltRight,
    HostKey::MetaLeft,
    HostKey::MetaRight,
    HostKey::PrintScreen,
    HostKey::ScrollLock,
    HostKey::Pause,
    HostKey::NumLock,
    HostKey::Numpad0,
    HostKey::Numpad1,
    HostKey::Numpad2,
    HostKey::Numpad3,
    HostKey::Numpad4,
    HostKey::Numpad5,
    HostKey::Numpad6,
    HostKey::Numpad7,
    HostKey::Numpad8,
    HostKey::Numpad9,
    HostKey::NumpadAdd,
    HostKey::NumpadSubtract,
    HostKey::NumpadMultiply,
    HostKey::NumpadDivide,
    HostKey::NumpadDecimal,
    HostKey::NumpadEnter,
];

fn key(code: &str, down: bool) -> GuestInputEvent {
    GuestInputEvent::Key {
        qcode: code.to_owned(),
        down,
    }
}

fn press(state: &mut KeymapState, k: HostKey, map: &ModifierMap) -> Vec<GuestInputEvent> {
    state.translate(k, true, false, None, map)
}

fn release(state: &mut KeymapState, k: HostKey, map: &ModifierMap) -> Vec<GuestInputEvent> {
    state.translate(k, false, false, None, map)
}

#[test]
fn qcode_table_covers_every_host_key_uniquely() {
    let mut qcodes = HashSet::new();
    for key in ALL_KEYS {
        let code = qcode_for_host_key(key).expect("every host key maps to a qcode");
        assert!(!code.is_empty());
        assert!(qcodes.insert(code), "duplicate qcode {code}");
    }
    assert_eq!(qcodes.len(), ALL_KEYS.len());
    for (index, ch) in ('a'..='z').enumerate() {
        assert_eq!(
            qcode_for_host_key(ALL_KEYS[index]),
            Some(ch.to_string().as_str())
        );
    }
    for index in 0..10 {
        let expected = index.to_string();
        assert_eq!(
            qcode_for_host_key(ALL_KEYS[26 + index]),
            Some(expected.as_str())
        );
    }
    for index in 0..20 {
        let expected = format!("f{}", index + 1);
        assert_eq!(
            qcode_for_host_key(ALL_KEYS[48 + index]),
            Some(expected.as_str())
        );
    }
}

#[test]
fn qcode_spot_checks() {
    let cases = [
        (HostKey::IntlBackslash, "102nd"),
        (HostKey::Quote, "apostrophe"),
        (HostKey::Backquote, "grave_accent"),
        (HostKey::Period, "dot"),
        (HostKey::Minus, "minus"),
        (HostKey::Equal, "equal"),
        (HostKey::BracketLeft, "bracket_left"),
        (HostKey::BracketRight, "bracket_right"),
        (HostKey::Backslash, "backslash"),
        (HostKey::Semicolon, "semicolon"),
        (HostKey::Comma, "comma"),
        (HostKey::Slash, "slash"),
        (HostKey::Escape, "esc"),
        (HostKey::Enter, "ret"),
        (HostKey::Space, "spc"),
        (HostKey::PageUp, "pgup"),
        (HostKey::PageDown, "pgdn"),
        (HostKey::ArrowLeft, "left"),
        (HostKey::ShiftRight, "shift_r"),
        (HostKey::ControlRight, "ctrl_r"),
        (HostKey::AltRight, "alt_r"),
        (HostKey::MetaLeft, "meta_l"),
        (HostKey::MetaRight, "meta_r"),
        (HostKey::PrintScreen, "print"),
        (HostKey::ScrollLock, "scroll_lock"),
        (HostKey::Pause, "pause"),
        (HostKey::NumLock, "num_lock"),
        (HostKey::Numpad0, "kp_0"),
        (HostKey::Numpad9, "kp_9"),
        (HostKey::NumpadAdd, "kp_add"),
        (HostKey::NumpadSubtract, "kp_subtract"),
        (HostKey::NumpadMultiply, "kp_multiply"),
        (HostKey::NumpadDivide, "kp_divide"),
        (HostKey::NumpadDecimal, "kp_decimal"),
        (HostKey::NumpadEnter, "kp_enter"),
    ];
    for (host, expected) in cases {
        assert_eq!(qcode_for_host_key(host), Some(expected));
    }
}

#[test]
fn modifier_maps_and_defaults() {
    let raw = ModifierMap::raw();
    assert_eq!(raw.ctrl, ModifierTarget::Ctrl);
    assert_eq!(raw.alt, ModifierTarget::Alt);
    assert_eq!(raw.super_key, ModifierTarget::Meta);
    assert_eq!(raw.shift, ModifierTarget::Shift);
    assert_eq!(ModifierMap::default(), raw);

    let mac = ModifierMap::macos();
    assert_eq!(mac.ctrl, ModifierTarget::Meta);
    assert_eq!(mac.alt, ModifierTarget::Alt);
    assert_eq!(mac.super_key, ModifierTarget::Meta);
    assert_eq!(mac.shift, ModifierTarget::Shift);

    let config = SmartModifierConfig::default();
    assert_eq!(config.mode, SmartModifierMode::Smart);
    assert_eq!(
        config.terminal_bundles.len(),
        BUILTIN_TERMINAL_BUNDLES.len()
    );
    for bundle in BUILTIN_TERMINAL_BUNDLES {
        assert!(config.terminal_bundles.iter().any(|known| known == bundle));
    }
}

#[test]
fn smart_config_selects_profiles() {
    let base = ModifierMap {
        ctrl: ModifierTarget::Alt,
        alt: ModifierTarget::Meta,
        super_key: ModifierTarget::Ctrl,
        shift: ModifierTarget::None,
    };
    let safari = ModifierContext {
        bundle: Some("com.apple.Safari".to_owned()),
        is_terminal: false,
        keep_host_super: false,
    };
    let terminal = ModifierContext {
        bundle: Some("com.apple.Terminal".to_owned()),
        is_terminal: false,
        keep_host_super: false,
    };
    let flagged = ModifierContext {
        bundle: Some("com.example.Shell".to_owned()),
        is_terminal: true,
        keep_host_super: false,
    };
    let unknown = ModifierContext::default();

    let smart = SmartModifierConfig::default();
    assert_eq!(smart.config_for(&base, &safari), ModifierMap::macos());
    assert_eq!(smart.config_for(&base, &terminal), ModifierMap::raw());
    assert_eq!(smart.config_for(&base, &flagged), ModifierMap::raw());
    assert_eq!(smart.config_for(&base, &unknown), ModifierMap::macos());
    assert!(smart.is_terminal(&terminal));
    assert!(smart.is_terminal(&flagged));
    assert!(!smart.is_terminal(&safari));
    assert!(!smart.is_terminal(&unknown));

    let raw = SmartModifierConfig {
        mode: SmartModifierMode::Raw,
        terminal_bundles: Vec::new(),
    };
    assert_eq!(raw.config_for(&base, &safari), base);
    assert_eq!(raw.config_for(&base, &terminal), base);

    let mac = SmartModifierConfig {
        mode: SmartModifierMode::Mac,
        terminal_bundles: Vec::new(),
    };
    assert_eq!(mac.config_for(&base, &terminal), ModifierMap::macos());

    let host_super = ModifierContext {
        bundle: Some("com.apple.Safari".to_owned()),
        is_terminal: false,
        keep_host_super: true,
    };
    let raw_kept = raw.config_for(&base, &host_super);
    assert_eq!(raw_kept.super_key, ModifierTarget::None);
    assert_eq!(raw_kept.ctrl, ModifierTarget::Meta);
    assert_eq!(raw_kept.alt, ModifierTarget::Alt);
    let mac_kept = mac.config_for(&base, &host_super);
    assert_eq!(mac_kept.super_key, ModifierTarget::None);
    assert_eq!(mac_kept.ctrl, ModifierTarget::Meta);
    let terminal_super = ModifierContext {
        bundle: Some("com.apple.Terminal".to_owned()),
        is_terminal: false,
        keep_host_super: true,
    };
    let terminal_map = smart.config_for(&base, &terminal_super);
    assert_eq!(terminal_map.ctrl, ModifierTarget::Ctrl);
    assert_eq!(terminal_map.alt, ModifierTarget::Alt);
    assert_eq!(terminal_map.super_key, ModifierTarget::None);

    let custom = SmartModifierConfig {
        mode: SmartModifierMode::Smart,
        terminal_bundles: vec!["com.example.Term".to_owned()],
    };
    assert!(custom.is_terminal(&ModifierContext {
        bundle: Some("com.example.Term".to_owned()),
        is_terminal: false,
        keep_host_super: false,
    }));
    assert!(!custom.is_terminal(&ModifierContext {
        bundle: Some("com.apple.Terminal".to_owned()),
        is_terminal: false,
        keep_host_super: false,
    }));
    assert_eq!(SmartModifierMode::default(), SmartModifierMode::Smart);
}

#[test]
fn regular_keys_translate_to_qcode_and_ignore_repeat() {
    let mut state = KeymapState::new();
    let map = ModifierMap::raw();
    assert_eq!(
        state.translate(HostKey::A, true, false, Some('a'), &map),
        vec![key("a", true)]
    );
    assert_eq!(
        state.translate(HostKey::A, true, false, Some('a'), &map),
        Vec::new()
    );
    assert_eq!(
        state.translate(HostKey::A, true, true, Some('a'), &map),
        Vec::new()
    );
    assert_eq!(state.held_guest_qcodes(), vec!["a"]);
    assert_eq!(
        state.translate(HostKey::A, false, false, Some('a'), &map),
        vec![key("a", false)]
    );
    assert_eq!(
        state.translate(HostKey::A, false, false, None, &map),
        vec![]
    );
    assert!(state.held_guest_qcodes().is_empty());
    assert_eq!(
        state.translate(HostKey::A, true, false, Some('é'), &map),
        vec![key("a", true)]
    );
}

#[test]
fn text_fallback_helper_uses_text_only_when_no_qcode() {
    assert_eq!(
        text_fallback(Some('é')),
        Some(GuestInputEvent::Text {
            text: "é".to_owned()
        })
    );
    assert_eq!(text_fallback(None), None);
}

#[test]
fn modifier_keys_map_by_target_and_side() {
    let raw = ModifierMap::raw();
    let cases_left = [
        (HostKey::ControlLeft, "ctrl"),
        (HostKey::AltLeft, "alt"),
        (HostKey::MetaLeft, "meta_l"),
        (HostKey::ShiftLeft, "shift"),
    ];
    for (host, guest) in cases_left {
        let mut state = KeymapState::new();
        assert_eq!(press(&mut state, host, &raw), vec![key(guest, true)]);
        assert_eq!(release(&mut state, host, &raw), vec![key(guest, false)]);
    }
    let cases_right = [
        (HostKey::ControlRight, "ctrl_r"),
        (HostKey::AltRight, "alt_r"),
        (HostKey::MetaRight, "meta_r"),
        (HostKey::ShiftRight, "shift_r"),
    ];
    for (host, guest) in cases_right {
        let mut state = KeymapState::new();
        assert_eq!(press(&mut state, host, &raw), vec![key(guest, true)]);
        assert_eq!(release(&mut state, host, &raw), vec![key(guest, false)]);
    }

    let mac = ModifierMap::macos();
    let mut state = KeymapState::new();
    assert_eq!(
        press(&mut state, HostKey::ControlLeft, &mac),
        vec![key("meta_l", true)]
    );
    assert_eq!(
        press(&mut state, HostKey::ControlRight, &mac),
        vec![key("meta_r", true)]
    );
    assert_eq!(
        release(&mut state, HostKey::ControlLeft, &mac),
        vec![key("meta_l", false)]
    );
    assert_eq!(
        release(&mut state, HostKey::ControlRight, &mac),
        vec![key("meta_r", false)]
    );

    let no_shift = ModifierMap {
        shift: ModifierTarget::None,
        ..ModifierMap::raw()
    };
    assert!(press(&mut state, HostKey::ShiftLeft, &no_shift).is_empty());
    assert!(release(&mut state, HostKey::ShiftLeft, &no_shift).is_empty());
    assert!(state.held_guest_qcodes().is_empty());
}

#[test]
fn smart_control_and_super_share_guest_qcode() {
    let config = SmartModifierConfig::default();
    let ctx = ModifierContext {
        bundle: Some("com.apple.Safari".to_owned()),
        is_terminal: false,
        keep_host_super: false,
    };
    let map = config.config_for(&ModifierMap::raw(), &ctx);
    assert_eq!(map, ModifierMap::macos());
    let mut state = KeymapState::new();
    assert_eq!(
        press(&mut state, HostKey::MetaLeft, &map),
        vec![key("meta_l", true)]
    );
    assert_eq!(
        press(&mut state, HostKey::ControlLeft, &map),
        vec![key("meta_l", true)]
    );
    assert_eq!(state.held_guest_qcodes(), vec!["meta_l"]);
    assert!(release(&mut state, HostKey::MetaLeft, &map).is_empty());
    assert_eq!(state.held_guest_qcodes(), vec!["meta_l"]);
    assert_eq!(
        release(&mut state, HostKey::ControlLeft, &map),
        vec![key("meta_l", false)]
    );
    assert!(state.held_guest_qcodes().is_empty());

    assert_eq!(
        press(&mut state, HostKey::MetaRight, &map),
        vec![key("meta_r", true)]
    );
    assert_eq!(
        press(&mut state, HostKey::ControlRight, &map),
        vec![key("meta_r", true)]
    );
    assert!(release(&mut state, HostKey::ControlRight, &map).is_empty());
    assert_eq!(
        release(&mut state, HostKey::MetaRight, &map),
        vec![key("meta_r", false)]
    );
}

#[test]
fn app_windows_mode_keeps_windows_super_for_the_host() {
    let config = SmartModifierConfig::default();
    let ctx = ModifierContext {
        bundle: Some("com.apple.Safari".to_owned()),
        is_terminal: false,
        keep_host_super: true,
    };
    let map = config.config_for(&ModifierMap::raw(), &ctx);
    assert_eq!(map.super_key, ModifierTarget::None);
    assert_eq!(map.ctrl, ModifierTarget::Meta);
    let mut state = KeymapState::new();
    assert!(press(&mut state, HostKey::MetaLeft, &map).is_empty());
    assert!(press(&mut state, HostKey::A, &map).is_empty());
    assert!(release(&mut state, HostKey::A, &map).is_empty());
    assert!(release(&mut state, HostKey::MetaLeft, &map).is_empty());
    // Modifiers and keys held together with the host Super key are suppressed.
    assert!(press(&mut state, HostKey::MetaLeft, &map).is_empty());
    assert!(press(&mut state, HostKey::ControlLeft, &map).is_empty());
    assert!(press(&mut state, HostKey::V, &map).is_empty());
    assert!(state.held_guest_qcodes().is_empty());
    assert!(release(&mut state, HostKey::V, &map).is_empty());
    assert!(release(&mut state, HostKey::ControlLeft, &map).is_empty());
    assert!(release(&mut state, HostKey::MetaLeft, &map).is_empty());
    // Ctrl still works as the Windows-style shortcut modifier (Cmd in macOS).
    assert_eq!(
        press(&mut state, HostKey::ControlLeft, &map),
        vec![key("meta_l", true)]
    );
    assert_eq!(press(&mut state, HostKey::C, &map), vec![key("c", true)]);
    assert_eq!(release(&mut state, HostKey::C, &map), vec![key("c", false)]);
    assert_eq!(
        release(&mut state, HostKey::ControlLeft, &map),
        vec![key("meta_l", false)]
    );
}

#[test]
fn app_windows_mode_always_uses_windows_shortcut_layout() {
    let base = ModifierMap {
        ctrl: ModifierTarget::Alt,
        alt: ModifierTarget::Meta,
        super_key: ModifierTarget::Ctrl,
        shift: ModifierTarget::None,
    };
    let config = SmartModifierConfig {
        mode: SmartModifierMode::Raw,
        terminal_bundles: Vec::new(),
    };
    let app = ModifierContext {
        bundle: Some("com.apple.TextEdit".to_owned()),
        is_terminal: false,
        keep_host_super: true,
    };
    let map = config.config_for(&base, &app);
    assert_eq!(map.ctrl, ModifierTarget::Meta);
    assert_eq!(map.alt, ModifierTarget::Alt);
    assert_eq!(map.shift, ModifierTarget::Shift);
    assert_eq!(map.super_key, ModifierTarget::None);
    let terminal = ModifierContext {
        bundle: Some("com.apple.Terminal".to_owned()),
        is_terminal: true,
        keep_host_super: true,
    };
    let terminal_map = config.config_for(&base, &terminal);
    assert_eq!(terminal_map.ctrl, ModifierTarget::Ctrl);
    assert_eq!(terminal_map.super_key, ModifierTarget::None);
    // Outside App windows the selected Raw mode keeps the configured map.
    let mac = ModifierContext {
        bundle: Some("com.apple.TextEdit".to_owned()),
        is_terminal: false,
        keep_host_super: false,
    };
    assert_eq!(config.config_for(&base, &mac), base);
}

#[test]
fn terminal_profile_keeps_ctrl() {
    let config = SmartModifierConfig::default();
    let ctx = ModifierContext {
        bundle: Some("com.googlecode.iterm2".to_owned()),
        is_terminal: false,
        keep_host_super: false,
    };
    let map = config.config_for(&ModifierMap::macos(), &ctx);
    let mut state = KeymapState::new();
    assert_eq!(
        press(&mut state, HostKey::ControlLeft, &map),
        vec![key("ctrl", true)]
    );
    assert_eq!(
        press(&mut state, HostKey::MetaLeft, &map),
        vec![key("meta_l", true)]
    );
    assert_eq!(
        press(&mut state, HostKey::AltLeft, &map),
        vec![key("alt", true)]
    );
}

#[test]
fn held_modifier_keeps_target_when_map_changes() {
    let mac = ModifierMap::macos();
    let raw = ModifierMap::raw();
    let mut state = KeymapState::new();
    assert_eq!(
        press(&mut state, HostKey::ControlLeft, &mac),
        vec![key("meta_l", true)]
    );
    assert_eq!(
        release(&mut state, HostKey::ControlLeft, &raw),
        vec![key("meta_l", false)]
    );
    assert_eq!(
        press(&mut state, HostKey::ControlLeft, &raw),
        vec![key("ctrl", true)]
    );
    assert_eq!(
        release(&mut state, HostKey::ControlLeft, &mac),
        vec![key("ctrl", false)]
    );
}

#[test]
fn clear_drops_held_state() {
    let map = ModifierMap::raw();
    let mut state = KeymapState::new();
    let _ = press(&mut state, HostKey::MetaLeft, &map);
    let _ = press(&mut state, HostKey::B, &map);
    state.clear();
    assert!(state.held_guest_qcodes().is_empty());
    assert!(release(&mut state, HostKey::B, &map).is_empty());
    assert!(release(&mut state, HostKey::MetaLeft, &map).is_empty());
    assert_eq!(press(&mut state, HostKey::B, &map), vec![key("b", true)]);
}

#[derive(Debug, Clone)]
enum Op {
    Key {
        key: HostKey,
        down: bool,
        repeat: bool,
        text: Option<char>,
    },
    Clear,
}

fn map_variant(index: u8) -> ModifierMap {
    match index % 3 {
        0 => ModifierMap::raw(),
        1 => ModifierMap::macos(),
        _ => ModifierMap {
            ctrl: ModifierTarget::Meta,
            alt: ModifierTarget::None,
            super_key: ModifierTarget::Ctrl,
            shift: ModifierTarget::Shift,
        },
    }
}

fn op_strategy() -> impl Strategy<Value = (u8, Op)> {
    let key_op = (
        0usize..ALL_KEYS.len(),
        any::<bool>(),
        any::<bool>(),
        prop::option::of(prop::char::any()),
    )
        .prop_map(|(index, down, repeat, text)| Op::Key {
            key: ALL_KEYS[index],
            down,
            repeat,
            text,
        });
    (
        0u8..3,
        prop_oneof![key_op.prop_map(|op| op), Just(Op::Clear)],
    )
}

proptest! {
    #[test]
    fn translate_preserves_guest_key_pairing(ops in prop::collection::vec(op_strategy(), 0..80)) {
        let mut state = KeymapState::new();
        let mut outstanding: BTreeMap<&'static str, i32> = BTreeMap::new();
        for (map_index, op) in ops {
            let map = map_variant(map_index);
            let events = match op {
                Op::Clear => {
                    state.clear();
                    outstanding.clear();
                    Vec::new()
                }
                Op::Key { key, down, repeat, text } => {
                    state.translate(key, down, repeat, text, &map)
                }
            };
            for event in events {
                match event {
                    GuestInputEvent::Key { qcode, down } => {
                        let code = ALL_KEYS
                            .iter()
                            .find_map(|k| {
                                qcode_for_host_key(*k).filter(|known| *known == qcode.as_str())
                            })
                            .expect("emitted qcode belongs to the table");
                        let entry = outstanding.entry(code).or_insert(0);
                        if down {
                            *entry += 1;
                        } else {
                            prop_assert!(*entry > 0, "key-up without matching down for {code}");
                            *entry -= 1;
                        }
                    }
                    GuestInputEvent::Text { text } => {
                        prop_assert!(!text.is_empty());
                    }
                    _ => prop_assert!(false, "keymap emitted an unexpected event kind"),
                }
            }
            outstanding.retain(|_, count| *count > 0);
            let expected: Vec<&'static str> = outstanding.keys().copied().collect();
            prop_assert_eq!(state.held_guest_qcodes(), expected);
        }
    }
}
