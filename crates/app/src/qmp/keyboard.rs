//! Key spelling for QMP: the one character/chord table behind the CLI
//! `key` command and the autoinstall runner's typing, plus the `send-key`
//! command shape and the reply framing they share with the session code.
//! Moved verbatim out of `qmp.rs`; the `crate::qmp::...` paths callers
//! already use are preserved by re-exports there.

use std::io::{BufRead, BufReader, Write};
use std::time::Duration;

use super::QmpStream;

/// The QKeyCode(s) for one character on a US layout: lowercase and digits
/// plain, uppercase and shifted punctuation as shift+key. `None` when the
/// character has no key. The one table behind both the CLI typer and the
/// autoinstall/guest-paste typing, so they cannot drift apart.
pub(crate) fn char_qcodes(character: char) -> Option<Vec<&'static str>> {
    const LETTERS: &str = "abcdefghijklmnopqrstuvwxyz";
    const DIGITS: &str = "0123456789";
    let (modified, base): (bool, &'static str) = match character {
        'a'..='z' => {
            let index = character as usize - 'a' as usize;
            (false, &LETTERS[index..index + 1])
        }
        'A'..='Z' => {
            let index = character as usize - 'A' as usize;
            (true, &LETTERS[index..index + 1])
        }
        '0'..='9' => {
            let index = character as usize - '0' as usize;
            (false, &DIGITS[index..index + 1])
        }
        ' ' => (false, "spc"),
        '\n' | '\r' => (false, "ret"),
        '\t' => (false, "tab"),
        '-' => (false, "minus"),
        '=' => (false, "equal"),
        '[' => (false, "bracket_left"),
        ']' => (false, "bracket_right"),
        ';' => (false, "semicolon"),
        '\'' => (false, "apostrophe"),
        '`' => (false, "grave_accent"),
        '\\' => (false, "backslash"),
        ',' => (false, "comma"),
        '.' => (false, "dot"),
        '/' => (false, "slash"),
        '!' => (true, "1"),
        '@' => (true, "2"),
        '#' => (true, "3"),
        '$' => (true, "4"),
        '%' => (true, "5"),
        '^' => (true, "6"),
        '&' => (true, "7"),
        '*' => (true, "8"),
        '(' => (true, "9"),
        ')' => (true, "0"),
        '_' => (true, "minus"),
        '+' => (true, "equal"),
        '{' => (true, "bracket_left"),
        '}' => (true, "bracket_right"),
        ':' => (true, "semicolon"),
        '"' => (true, "apostrophe"),
        '~' => (true, "grave_accent"),
        '|' => (true, "backslash"),
        '<' => (true, "comma"),
        '>' => (true, "dot"),
        '?' => (true, "slash"),
        _ => return None,
    };
    let mut keys = Vec::new();
    if modified {
        keys.push("shift");
    }
    keys.push(base);
    Some(keys)
}

/// Pause between successive keystrokes of one typed run. Sent
/// back-to-back, keys are lost between the guest keyboard device's polls
/// (observed live as dropped characters mid-string); every typer paces
/// with this one value so they cannot drift apart. The pace must also
/// exceed the send-key hold time below: with overlapping holds the
/// guest sees the next keydown while a modifier from the previous
/// character is still down, and a lost release then sticks the
/// modifier (observed live as an endless `?` flood in a Recovery
/// terminal after a `*`/`/` sequence).
pub(crate) const KEY_PACE: Duration = Duration::from_millis(60);

/// Builds the one `send-key` command shape every typer uses, hold time
/// included: with none, the guest's keyboard polling can miss keys sent
/// back-to-back (observed live as dropped characters). 40 ms spans
/// several guest USB polls so no keystroke is missed, while staying
/// below [`KEY_PACE`] so successive chords never overlap.
pub(crate) fn send_key_command(keys: &[&str]) -> serde_json::Value {
    serde_json::json!({
        "execute": "send-key",
        "arguments": {
            "keys": keys
                .iter()
                .map(|key| serde_json::json!({ "type": "qcode", "data": key }))
                .collect::<Vec<_>>(),
            "hold-time": 40,
        },
    })
}

/// Writes one QMP command as a newline-delimited JSON object.
pub(crate) fn send(
    reader: &mut BufReader<QmpStream>,
    command: &serde_json::Value,
) -> Result<(), String> {
    let mut line = serde_json::to_string(command).map_err(|error| error.to_string())?;
    line.push('\n');
    reader
        .get_mut()
        .write_all(line.as_bytes())
        .and_then(|()| reader.get_mut().flush())
        .map_err(|error| format!("QMP write failed: {error}"))
}

/// Reads QEMU's one-line QMP greeting.
pub(crate) fn read_greeting(reader: &mut BufReader<QmpStream>) -> Result<(), String> {
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| format!("QMP read failed: {error}"))?;
        if read == 0 {
            return Err(String::from("QEMU closed the QMP connection"));
        }
        if line.trim().is_empty() {
            continue;
        }
        return if line.contains("\"QMP\"") {
            Ok(())
        } else {
            Err(format!("unexpected QMP greeting: {}", line.trim()))
        };
    }
}

/// Reads lines until a command reply arrives.
pub(crate) fn read_reply(reader: &mut BufReader<QmpStream>) -> Result<serde_json::Value, String> {
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| format!("QMP read failed: {error}"))?;
        if read == 0 {
            return Err(String::from("QEMU closed the QMP connection"));
        }
        if line.trim().is_empty() {
            continue;
        }
        let value: serde_json::Value =
            serde_json::from_str(&line).map_err(|error| format!("bad QMP reply: {error}"))?;
        if value.get("return").is_some() || value.get("error").is_some() {
            return Ok(value);
        }
    }
}

/// Turns a QMP error reply into the launcher's error text.
pub(crate) fn expect_success(reply: serde_json::Value) -> Result<(), String> {
    match reply.get("error") {
        Some(error) => Err(format!("QMP rejected the command: {error}")),
        None => Ok(()),
    }
}

/// Sends one `execute` command (with optional `arguments`) over `reader` and
/// returns the reply's `return` payload (`Null` when QEMU sends none).
///
/// This is the one send + read + [`expect_success`] sequence every caller
/// needs: an error reply surfaces as `QMP rejected the command: …` instead of
/// being read as a payload.
///
/// # Errors
///
/// Returns the write/read failure, a malformed reply, or `expect_success`'s
/// error text for an error reply.
pub(crate) fn execute_command(
    reader: &mut BufReader<QmpStream>,
    name: &str,
    args: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let mut payload = serde_json::json!({ "execute": name });
    if let Some(args) = args {
        payload["arguments"] = args;
    }
    send(reader, &payload)?;
    let reply = read_reply(reader)?;
    expect_success(reply.clone())?;
    Ok(reply
        .get("return")
        .cloned()
        .unwrap_or(serde_json::Value::Null))
}

/// The guest qcode for one modifier target, side-aware: the bare (left)
/// spellings map `Meta` to `meta_l`, the explicit right-side tokens
/// (`ctrl_r`, `alt_r`) keep their side (`Meta` → `meta_r`). `None` drops
/// the modifier from the chord.
fn target_qcode(target: reims_core::prelude::ModTarget, right: bool) -> Option<&'static str> {
    use reims_core::prelude::ModTarget;
    match (target, right) {
        (ModTarget::None, _) => None,
        (ModTarget::Ctrl, false) => Some("ctrl"),
        (ModTarget::Ctrl, true) => Some("ctrl_r"),
        (ModTarget::Alt, false) => Some("alt"),
        (ModTarget::Alt, true) => Some("alt_r"),
        (ModTarget::Meta, false) => Some("meta_l"),
        (ModTarget::Meta, true) => Some("meta_r"),
        (ModTarget::Shift, false) => Some("shift"),
        (ModTarget::Shift, true) => Some("shift_r"),
    }
}

/// The canonical spelling of a host chord, for binding matching: every
/// alias of a modifier group collapses to the group name (`ctrl`,
/// `alt`, `shift`, `super` — Cmd spellings included), the base-key
/// aliases (`spc`, `ret`, `esc`) take their long form (`space`, `enter`,
/// `escape`), modifiers are deduplicated and emitted in the fixed
/// ctrl/alt/shift/super order, and base keys follow in their given
/// order. `alt+spc`, `ALT+SPACE` and `option+space` all canonicalize to
/// `alt+space`.
///
/// # Errors
///
/// Returns an error for an empty part (`ctrl++alt`, a blank chord).
pub(crate) fn canonical_host_chord(chord: &str) -> Result<String, String> {
    let (mods, base) = canonical_parts(chord)?;
    Ok(join_canonical(mods, &base))
}

/// Modifier group indexes in canonical order: ctrl, alt, shift, super.
const MOD_CTRL: usize = 0;
const MOD_ALT: usize = 1;
const MOD_SHIFT: usize = 2;
const MOD_SUPER: usize = 3;

/// The canonical groups and base tokens of a chord: modifier flags in
/// ctrl/alt/shift/super order plus the base tokens in given order.
fn canonical_parts(chord: &str) -> Result<([bool; 4], Vec<String>), String> {
    let mut mods = [false; 4];
    let mut base: Vec<String> = Vec::new();
    for part in chord.split('+') {
        let normalized = part.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Err(format!("empty key in chord '{chord}'"));
        }
        match normalized.as_str() {
            "ctrl" | "control" | "ctrl_r" => mods[MOD_CTRL] = true,
            "alt" | "option" | "opt" | "alt_r" => mods[MOD_ALT] = true,
            "shift" | "shift_r" => mods[MOD_SHIFT] = true,
            "cmd" | "command" | "meta" | "super" | "win" | "meta_l" | "meta_r" => {
                mods[MOD_SUPER] = true;
            }
            "spc" => base.push(String::from("space")),
            "ret" => base.push(String::from("enter")),
            "esc" => base.push(String::from("escape")),
            other => base.push(other.to_owned()),
        }
    }
    Ok((mods, base))
}

/// Joins canonical modifier flags and base tokens into a chord string.
fn join_canonical(mods: [bool; 4], base: &[String]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (present, name) in mods.into_iter().zip(["ctrl", "alt", "shift", "super"]) {
        if present {
            parts.push(String::from(name));
        }
    }
    parts.extend(base.iter().cloned());
    parts.join("+")
}

/// Parses one key chord (`ctrl+c`, `cmd+space`) into QEMU qcode names,
/// applying only the VM's per-modifier
/// [`KeymapConfig`](reims_core::prelude::KeymapConfig) mapping — never the
/// whole-chord bindings. The guest paste chord and the autoinstall typing
/// use this, so bindings cannot leak into them.
///
/// Order: each `+`-separated part is trimmed and lowercased, friendly
/// aliases resolve to their modifier *group* (`control` joins `ctrl`,
/// `option`/`opt` join `alt`, `cmd`/`command`/`meta`/`super`/`win` join
/// the Super group, and `shift` has its own row), then each group is
/// mapped through the config. A target of `None` drops the token.
/// Explicit `meta_l`/`meta_r` tokens name the guest key directly and
/// pass through unmapped, as does every non-modifier key. A chord left
/// empty by the mapping is an error, as is an empty part
/// (`ctrl++alt`).
///
/// # Errors
///
/// Returns why the chord is unusable: an empty part, or nothing left
/// after the keymap dropped every key.
pub(crate) fn parse_key_chord_mods(
    chord: &str,
    keymap: &reims_core::prelude::KeymapConfig,
) -> Result<Vec<String>, String> {
    let mut keys = Vec::new();
    for part in chord.split('+') {
        let normalized = part.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Err(format!("empty key in chord '{chord}'"));
        }
        // Non-modifier keys — and the pass-through spellings `meta_l`,
        // `meta_r` — keep their normalized name; QEMU judges anything
        // it does not know.
        let mapped: Option<&str> = match normalized.as_str() {
            "ctrl" | "control" => target_qcode(keymap.ctrl, false),
            "ctrl_r" => target_qcode(keymap.ctrl, true),
            "alt" | "option" | "opt" => target_qcode(keymap.alt, false),
            "alt_r" => target_qcode(keymap.alt, true),
            "shift" => target_qcode(keymap.shift, false),
            "shift_r" => target_qcode(keymap.shift, true),
            "super" | "win" | "cmd" | "command" | "meta" => target_qcode(keymap.super_key, false),
            "escape" => Some("esc"),
            "enter" | "return" => Some("ret"),
            "space" => Some("spc"),
            other => {
                keys.push(other.to_owned());
                continue;
            }
        };
        if let Some(qcode) = mapped {
            keys.push(qcode.to_owned());
        }
    }
    if keys.is_empty() {
        return Err(format!(
            "key chord '{chord}' is empty after the keymap mapping"
        ));
    }
    Ok(keys)
}

/// Parses one host chord through the full resolution pipeline: an
/// exact binding whose canonical host spelling equals the incoming
/// chord's wins, and its guest chord is the final intent — parsed with
/// aliases only (cmd→`meta_l`, option→`alt`, space→`spc`, modifiers
/// literal, so a guest `ctrl` stays `ctrl` even under the macOS
/// modifier preset), never re-matched. With no matching binding, the
/// chord goes through the per-modifier pipeline
/// ([`parse_key_chord_mods`]). Bindings carrying a `*` token, or whose
/// guest side does not parse, are invalid and skipped: a hand-edited
/// `vm.toml` must not make every `key` invocation fail.
///
/// # Errors
///
/// Returns why the chord is unusable, from canonicalization.
pub(crate) fn parse_key_chord(
    chord: &str,
    keymap: &reims_core::prelude::KeymapConfig,
) -> Result<Vec<String>, String> {
    let canonical = canonical_host_chord(chord)?;
    for binding in &keymap.bindings {
        if has_star_token(&binding.host) || has_star_token(&binding.guest) {
            continue;
        }
        if canonical_host_chord(&binding.host).ok().as_deref() == Some(canonical.as_str())
            && let Ok(keys) =
                parse_key_chord_mods(&binding.guest, &reims_core::prelude::KeymapConfig::raw())
        {
            return Ok(keys);
        }
    }
    parse_key_chord_mods(chord, keymap)
}

/// Whether a chord side carries a standalone `*` token. Bindings have
/// no wildcard: a `*` anywhere makes the rule invalid (skipped at
/// resolution, rejected by [`validate_key_binding`]).
fn has_star_token(side: &str) -> bool {
    side.split('+')
        .any(|part| part.trim().eq_ignore_ascii_case("*"))
}

/// Validates one candidate binding and returns the canonical host
/// chord. Both sides must canonicalize, neither may carry a `*` token,
/// and the guest side must parse under the raw modifier mapping, so
/// its validity never depends on the currently configured targets.
///
/// # Errors
///
/// Returns the canonicalization or parse error for either side.
pub(crate) fn validate_key_binding(host: &str, guest: &str) -> Result<String, String> {
    let canonical = canonical_host_chord(host)?;
    canonical_host_chord(guest)?;
    if has_star_token(host) || has_star_token(guest) {
        return Err(String::from("'*' is not a valid key in a binding"));
    }
    parse_key_chord_mods(guest, &reims_core::prelude::KeymapConfig::raw())?;
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::{char_qcodes, send_key_command};

    #[test]
    fn char_qcodes_maps_plain_and_shifted_keys() {
        // (character, expected qcodes) — the US-layout table both typers
        // share: unshifted keys plain, uppercase and shifted punctuation
        // as shift+key.
        let table: [(char, &[&str]); 14] = [
            ('a', &["a"]),
            ('z', &["z"]),
            ('A', &["shift", "a"]),
            ('7', &["7"]),
            ('!', &["shift", "1"]),
            (')', &["shift", "0"]),
            (' ', &["spc"]),
            ('\n', &["ret"]),
            ('\r', &["ret"]),
            ('\t', &["tab"]),
            ('\\', &["backslash"]),
            ('|', &["shift", "backslash"]),
            ('?', &["shift", "slash"]),
            ('~', &["shift", "grave_accent"]),
        ];
        for (character, expected) in table {
            assert_eq!(
                char_qcodes(character).as_deref(),
                Some(expected),
                "{character:?} must map to {expected:?}"
            );
        }
    }

    #[test]
    fn char_qcodes_rejects_characters_without_a_key() {
        for character in ['\0', 'é', '€', '\u{1f600}'] {
            assert_eq!(char_qcodes(character), None, "{character:?} has no key");
        }
    }

    #[test]
    fn send_key_command_wraps_keys_as_qcodes_with_hold_time() {
        assert_eq!(
            send_key_command(&["shift", "a"]),
            serde_json::json!({
                "execute": "send-key",
                "arguments": {
                    "keys": [
                        {"type": "qcode", "data": "shift"},
                        {"type": "qcode", "data": "a"},
                    ],
                    "hold-time": 40,
                },
            })
        );
        assert_eq!(
            send_key_command(&[]),
            serde_json::json!({
                "execute": "send-key",
                "arguments": { "keys": [], "hold-time": 40 },
            }),
            "an empty chord still carries the hold time"
        );
    }
}
