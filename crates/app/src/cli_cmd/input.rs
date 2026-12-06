use std::path::Path;

use serde_json::{Value, json};

use super::{CmdOutcome, settings};

/// One QMP round-trip against the running VM. Requires a readable settings
/// file up front so misuse (wrong portable root) fails before touching QEMU;
/// the socket path itself does not need the port.
fn qmp_roundtrip(root: &Path, command: &Value) -> Result<Value, String> {
    let _settings = settings(root)?;
    let socket =
        crate::actions::ctl::ctl_vm_dir(root, reims_engine_mgr::DEFAULT_VM).join("qmp.sock");
    let mut reader = crate::qmp::connect_unix(&socket, std::time::Duration::from_secs(5))?;
    crate::qmp::send(&mut reader, command)?;
    crate::qmp::read_reply(&mut reader)
}

/// Sends one command, turning a QMP `error` reply into a failure.
fn qmp_send(root: &Path, command: &Value) -> Result<(), String> {
    let reply = qmp_roundtrip(root, command)?;
    if let Some(error) = reply.get("error") {
        return Err(format!("QMP error: {error}"));
    }
    Ok(())
}

pub(super) fn qmp_outcome(root: &Path, args: &[String]) -> CmdOutcome {
    if args.is_empty() {
        return CmdOutcome::usage(
            "qmp requires a JSON command, e.g.: qmp '{\"execute\":\"query-status\"}'",
        );
    }
    let raw = args.join(" ");
    let command: Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(error) => return CmdOutcome::usage(format!("invalid JSON command: {error}")),
    };
    match qmp_roundtrip(root, &command) {
        Ok(reply) => CmdOutcome::ok(
            reply.clone(),
            serde_json::to_string_pretty(&reply).unwrap_or_default(),
        ),
        Err(error) => CmdOutcome::fail(error),
    }
}

/// Parses one key chord (`ctrl+alt+delete`) into a QMP `send-key` command.
/// A few friendly aliases map to their QKeyCode names; anything else is
/// passed through for QEMU to judge.
pub(super) fn key_chord_command(chord: &str) -> Result<Value, String> {
    let mut keys = Vec::new();
    for part in chord.split('+') {
        if part.is_empty() {
            return Err(format!("empty key in chord '{chord}'"));
        }
        let qcode = match part {
            "enter" | "return" => "ret",
            "escape" => "esc",
            "space" => "spc",
            other => other,
        };
        keys.push(json!({ "type": "qcode", "data": qcode }));
    }
    Ok(json!({
        "execute": "send-key",
        "arguments": { "keys": keys },
    }))
}

pub(super) fn key_outcome(root: &Path, args: &[String]) -> CmdOutcome {
    if args.is_empty() {
        return CmdOutcome::usage("key requires a key chord, e.g.: key esc | key ctrl+alt+delete");
    }
    let mut commands = Vec::new();
    for chord in args {
        match key_chord_command(chord) {
            Ok(command) => commands.push(command),
            Err(error) => return CmdOutcome::usage(error),
        }
    }
    for command in &commands {
        if let Err(error) = qmp_send(root, command) {
            return CmdOutcome::fail(error);
        }
    }
    CmdOutcome::ok(
        json!({ "keys_sent": commands.len() }),
        format!("Sent {} key chord(s).", commands.len()),
    )
}

/// QKeyCode names for `a`-`z` and `0`-`9`, so characters map without leaking.
static LETTERS: &str = "abcdefghijklmnopqrstuvwxyz";
static DIGITS: &str = "0123456789";

/// The QKeyCode(s) for one character: lowercase and digits plain, uppercase
/// and shifted punctuation as shift+key. `None` when the character has no key.
fn char_qcodes(character: char) -> Option<Vec<&'static str>> {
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

/// Builds one `send-key` command per character of `text`.
pub(super) fn type_commands(text: &str) -> Result<Vec<Value>, String> {
    let mut commands = Vec::new();
    for character in text.chars() {
        let Some(qcodes) = char_qcodes(character) else {
            return Err(format!(
                "no key for character '{character}' (U+{:04X})",
                character as u32
            ));
        };
        commands.push(json!({
            "execute": "send-key",
            "arguments": {
                "keys": qcodes
                    .iter()
                    .map(|qcode| json!({ "type": "qcode", "data": qcode }))
                    .collect::<Vec<_>>(),
            },
        }));
    }
    Ok(commands)
}

pub(super) fn type_outcome(root: &Path, args: &[String]) -> CmdOutcome {
    if args.is_empty() {
        return CmdOutcome::usage("type requires text, e.g.: type hello");
    }
    let text = args.join(" ");
    let commands = match type_commands(&text) {
        Ok(commands) => commands,
        Err(error) => return CmdOutcome::usage(error),
    };
    for command in &commands {
        if let Err(error) = qmp_send(root, command) {
            return CmdOutcome::fail(error);
        }
    }
    CmdOutcome::ok(
        json!({ "chars_sent": text.chars().count() }),
        format!("Typed {} character(s).", text.chars().count()),
    )
}

/// Builds the `input-send-event` command for an absolute move, plus a left
/// press/release pair when `click` is set. Coordinates are device units (the
/// tablet's absolute range) and pass through untouched.
pub(super) fn pointer_command(x: u64, y: u64, click: bool) -> Value {
    let mut events = vec![
        json!({ "type": "abs", "data": { "axis": "x", "value": x } }),
        json!({ "type": "abs", "data": { "axis": "y", "value": y } }),
    ];
    if click {
        events.push(json!({ "type": "btn", "data": { "button": "left", "down": true } }));
        events.push(json!({ "type": "btn", "data": { "button": "left", "down": false } }));
    }
    json!({
        "execute": "input-send-event",
        "arguments": { "events": events },
    })
}

pub(super) fn pointer_outcome(root: &Path, args: &[String], click: bool) -> CmdOutcome {
    let name = if click { "click" } else { "mouse" };
    let (Some(x), Some(y)) = (args.first(), args.get(1)) else {
        return CmdOutcome::usage(format!("{name} requires coordinates: {name} <x> <y>"));
    };
    let (Ok(x), Ok(y)) = (x.parse::<u64>(), y.parse::<u64>()) else {
        return CmdOutcome::usage(format!(
            "{name} coordinates must be non-negative integers: {name} <x> <y>"
        ));
    };
    if let Err(error) = qmp_send(root, &pointer_command(x, y, click)) {
        return CmdOutcome::fail(error);
    }
    CmdOutcome::ok(
        json!({ "x": x, "y": y, "clicked": click }),
        format!(
            "Pointer {} ({x}, {y}).",
            if click { "clicked at" } else { "moved to" }
        ),
    )
}
