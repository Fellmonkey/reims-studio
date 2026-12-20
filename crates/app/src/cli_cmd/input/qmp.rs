use std::path::Path;

use serde_json::{Value, json};

use reims_core::prelude::KeymapConfig;

use super::super::{CmdOutcome, Flags, settings};

/// One QMP round-trip against the running VM. Requires a readable settings
/// file up front so misuse (wrong portable root) fails before touching QEMU;
/// the socket path itself does not need the port.
pub(super) fn qmp_roundtrip(root: &Path, vm: &str, command: &Value) -> Result<Value, String> {
    let _settings = settings(root)?;
    let socket = crate::actions::ctl::qmp_socket_path(root, vm);
    let key = crate::qmp::SessionKey::new(Some(socket), 0);
    crate::qmp::with_qmp_session(&key, |reader| {
        crate::qmp::send(reader, command)?;
        crate::qmp::read_reply(reader)
    })
}

/// Sends one command, turning a QMP `error` reply into a failure.
pub(super) fn qmp_send(root: &Path, vm: &str, command: &Value) -> Result<(), String> {
    let reply = qmp_roundtrip(root, vm, command)?;
    if let Some(error) = reply.get("error") {
        return Err(format!("QMP error: {error}"));
    }
    Ok(())
}

/// Sends a whole typed run over one session, pacing successive keystrokes
/// by [`crate::qmp::KEY_PACE`]: back-to-back `send-key` commands lose
/// characters between the guest keyboard device's polls, and one lock
/// hold keeps another feature's commands out of the middle of the text.
pub(super) fn qmp_send_many(root: &Path, vm: &str, commands: &[Value]) -> Result<(), String> {
    let _settings = settings(root)?;
    let socket = crate::actions::ctl::qmp_socket_path(root, vm);
    let key = crate::qmp::SessionKey::new(Some(socket), 0);
    crate::qmp::with_qmp_session(&key, |reader| {
        for (index, command) in commands.iter().enumerate() {
            if index > 0 {
                std::thread::sleep(crate::qmp::KEY_PACE);
            }
            let reply =
                crate::qmp::send(reader, command).and_then(|()| crate::qmp::read_reply(reader))?;
            if let Some(error) = reply.get("error") {
                return Err(format!("QMP error: {error}"));
            }
        }
        Ok(())
    })
}

pub(crate) fn qmp_outcome(root: &Path, vm: &str, args: &[String]) -> CmdOutcome {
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
    match qmp_roundtrip(root, vm, &command) {
        Ok(reply) => {
            if let Some(error) = reply.get("error") {
                CmdOutcome {
                    code: 1,
                    data: reply.clone(),
                    human: format!("QMP error: {error}"),
                }
            } else {
                CmdOutcome::ok(
                    reply.clone(),
                    serde_json::to_string_pretty(&reply).unwrap_or_default(),
                )
            }
        }
        Err(error) => CmdOutcome::fail(error),
    }
}

/// Builds the QMP `send-key` command for one chord under `keymap`
/// (see [`crate::qmp::parse_key_chord`] for the pipeline). The hold
/// time matches the shared typing primitives', so a fast Cmd chord is
/// not released before the guest polls the keyboard.
pub(crate) fn key_chord_command(chord: &str, keymap: &KeymapConfig) -> Result<Value, String> {
    let keys = crate::qmp::parse_key_chord(chord, keymap)?;
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    Ok(crate::qmp::send_key_command(&refs))
}

/// The keymap a `key` command runs under: the VM's saved keymap (raw
/// when unreadable or absent), with a `--keymap` flag overwriting only
/// its modifier rows — bindings always survive a preset choice, here
/// as in the Settings UI. Read from `vm.toml` on every invocation, so
/// the pipe-served and in-process paths resolve identically.
pub(super) fn resolve_keymap(root: &Path, vm: &str, flags: &Flags) -> KeymapConfig {
    let mut keymap = super::super::vm_config_for(root, vm)
        .map_or_else(|_| KeymapConfig::default(), |config| config.keymap);
    if let Some(preset) = flags.options.keymap() {
        keymap.ctrl = preset.ctrl;
        keymap.alt = preset.alt;
        keymap.super_key = preset.super_key;
        keymap.shift = preset.shift;
    }
    keymap
}

pub(crate) fn key_outcome(root: &Path, vm: &str, args: &[String], flags: &Flags) -> CmdOutcome {
    if args.is_empty() {
        return CmdOutcome::usage(
            "key requires a key chord, e.g.: key esc | key ctrl+alt+delete | key cmd+c",
        );
    }
    let keymap = resolve_keymap(root, vm, flags);
    let mut commands = Vec::new();
    for chord in args {
        match key_chord_command(chord, &keymap) {
            Ok(command) => commands.push(command),
            Err(error) => return CmdOutcome::usage(error),
        }
    }
    for command in &commands {
        if let Err(error) = qmp_send(root, vm, command) {
            return CmdOutcome::fail(error);
        }
    }
    CmdOutcome::ok(
        json!({ "keys_sent": commands.len() }),
        format!("Sent {} key chord(s).", commands.len()),
    )
}

/// Builds one `send-key` command per character of `text` (shared table
/// and command shape in `crate::qmp`).
pub(crate) fn type_commands(text: &str) -> Result<Vec<Value>, String> {
    let mut commands = Vec::new();
    for character in text.chars() {
        let Some(qcodes) = crate::qmp::char_qcodes(character) else {
            return Err(format!(
                "no key for character '{character}' (U+{:04X})",
                character as u32
            ));
        };
        commands.push(crate::qmp::send_key_command(&qcodes));
    }
    Ok(commands)
}
