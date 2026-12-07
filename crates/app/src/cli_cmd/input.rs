use std::path::Path;

use serde_json::{Value, json};

use reims_core::prelude::KeymapConfig;

use super::{CmdOutcome, Flags, settings};

/// One QMP round-trip against the running VM. Requires a readable settings
/// file up front so misuse (wrong portable root) fails before touching QEMU;
/// the socket path itself does not need the port.
fn qmp_roundtrip(root: &Path, command: &Value) -> Result<Value, String> {
    let _settings = settings(root)?;
    let socket = crate::actions::ctl::qmp_socket_path(root, reims_engine_mgr::DEFAULT_VM);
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

/// Builds the QMP `send-key` command for one chord under `keymap`
/// (see [`crate::qmp::parse_key_chord`] for the pipeline). The hold
/// time matches the guest-setup typer's, so a fast Cmd chord is not
/// released before the guest polls the keyboard.
pub(super) fn key_chord_command(chord: &str, keymap: &KeymapConfig) -> Result<Value, String> {
    let keys = crate::qmp::parse_key_chord(chord, keymap)?;
    Ok(json!({
        "execute": "send-key",
        "arguments": {
            "keys": keys
                .iter()
                .map(|key| json!({ "type": "qcode", "data": key }))
                .collect::<Vec<_>>(),
            "hold-time": 100,
        },
    }))
}

/// The keymap a `key` command runs under: the VM's saved keymap (raw
/// when unreadable or absent), with a `--keymap` flag overwriting only
/// its modifier rows — bindings always survive a preset choice, here
/// as in the Settings UI. Read from `vm.toml` on every invocation, so
/// the pipe-served and in-process paths resolve identically.
fn resolve_keymap(root: &Path, flags: &Flags) -> KeymapConfig {
    let mut keymap =
        super::vm_config(root).map_or_else(|_| KeymapConfig::default(), |config| config.keymap);
    if let Some(preset) = &flags.keymap {
        keymap.ctrl = preset.ctrl;
        keymap.alt = preset.alt;
        keymap.super_key = preset.super_key;
        keymap.shift = preset.shift;
    }
    keymap
}

pub(super) fn key_outcome(root: &Path, args: &[String], flags: &Flags) -> CmdOutcome {
    if args.is_empty() {
        return CmdOutcome::usage(
            "key requires a key chord, e.g.: key esc | key ctrl+alt+delete | key cmd+c",
        );
    }
    let keymap = resolve_keymap(root, flags);
    let mut commands = Vec::new();
    for chord in args {
        match key_chord_command(chord, &keymap) {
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

/// Builds the `input-send-event` command for an absolute move. Coordinates
/// are device units (the tablet's absolute range) and pass through untouched.
fn move_command(x: u64, y: u64) -> Value {
    json!({
        "execute": "input-send-event",
        "arguments": { "events": [
            { "type": "abs", "data": { "axis": "x", "value": x } },
            { "type": "abs", "data": { "axis": "y", "value": y } },
        ] },
    })
}

/// Builds the `input-send-event` command for a left button press/release.
fn button_command(down: bool) -> Value {
    json!({
        "execute": "input-send-event",
        "arguments": { "events": [
            { "type": "btn", "data": { "button": "left", "down": down } },
        ] },
    })
}

/// Move first, then press/release as their own commands: the USB tablet
/// polls its state, so a press/release bundled with the move in one command
/// can come and go between polls and the guest never sees the click.
pub(super) fn pointer_commands(x: u64, y: u64, click: bool) -> Vec<Value> {
    let mut commands = vec![move_command(x, y)];
    if click {
        commands.push(button_command(true));
        commands.push(button_command(false));
    }
    commands
}

/// Interpolation steps for [`drag_commands`]: enough points that the guest
/// sees continuous motion (and crosses any drag threshold) on the way.
const DRAG_STEPS: u64 = 16;

/// Move, press, interpolated moves, release: one drag as a command list for
/// a single QMP connection (a held button does not survive hopscotching
/// between connections the way a plain click does).
pub(super) fn drag_commands(x1: u64, y1: u64, x2: u64, y2: u64) -> Vec<Value> {
    let mut commands = vec![move_command(x1, y1), button_command(true)];
    for step in 1..=DRAG_STEPS {
        let x =
            (x1 as f64 + (x2 as f64 - x1 as f64) * step as f64 / DRAG_STEPS as f64).round() as u64;
        let y =
            (y1 as f64 + (y2 as f64 - y1 as f64) * step as f64 / DRAG_STEPS as f64).round() as u64;
        commands.push(move_command(x, y));
    }
    commands.push(button_command(false));
    commands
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
    for command in pointer_commands(x, y, click) {
        if let Err(error) = qmp_send(root, &command) {
            return CmdOutcome::fail(error);
        }
    }
    CmdOutcome::ok(
        json!({ "x": x, "y": y, "clicked": click }),
        format!(
            "Pointer {} ({x}, {y}).",
            if click { "clicked at" } else { "moved to" }
        ),
    )
}

/// Presses at `(x1, y1)`, moves to `(x2, y2)` and releases, over one QMP
/// connection with a short pause between points so the tablet's polls see
/// the motion instead of coalescing it away.
pub(super) fn drag_outcome(root: &Path, args: &[String]) -> CmdOutcome {
    let coords: Option<[u64; 4]> = (args.len() == 4)
        .then(|| {
            let values: Option<Vec<u64>> = args.iter().map(|arg| arg.parse().ok()).collect();
            values.and_then(|values| <[u64; 4]>::try_from(values).ok())
        })
        .flatten();
    let Some([x1, y1, x2, y2]) = coords else {
        return CmdOutcome::usage(
            "drag requires coordinates: drag <x1> <y1> <x2> <y2> (device units, 0..32767)",
        );
    };
    if let Err(error) = settings(root) {
        return CmdOutcome::fail(error);
    }
    let socket = crate::actions::ctl::qmp_socket_path(root, reims_engine_mgr::DEFAULT_VM);
    let mut reader = match crate::qmp::connect_unix(&socket, std::time::Duration::from_secs(5)) {
        Ok(reader) => reader,
        Err(error) => return CmdOutcome::fail(error),
    };
    let commands = drag_commands(x1, y1, x2, y2);
    let last = commands.len() - 1;
    for (index, command) in commands.iter().enumerate() {
        let result = crate::qmp::send(&mut reader, command)
            .and_then(|()| crate::qmp::read_reply(&mut reader));
        match result {
            Ok(reply) if !reply.to_string().contains("\"error\"") => {}
            Ok(reply) => return CmdOutcome::fail(format!("QMP error: {reply}")),
            Err(error) => return CmdOutcome::fail(error),
        }
        // Between points while held (after the press, before the release):
        // let the tablet poll catch up so the guest tracks a real drag.
        if (1..last).contains(&index) {
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
    }
    CmdOutcome::ok(
        json!({ "from": [x1, y1], "to": [x2, y2], "steps": DRAG_STEPS }),
        format!("Dragged ({x1}, {y1}) -> ({x2}, {y2})."),
    )
}
