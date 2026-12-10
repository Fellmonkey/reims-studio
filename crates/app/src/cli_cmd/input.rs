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
    let key = crate::qmp::SessionKey::new(Some(socket), 0);
    crate::qmp::with_qmp_session(&key, |reader| {
        crate::qmp::send(reader, command)?;
        crate::qmp::read_reply(reader)
    })
}

/// Sends one command, turning a QMP `error` reply into a failure.
fn qmp_send(root: &Path, command: &Value) -> Result<(), String> {
    let reply = qmp_roundtrip(root, command)?;
    if let Some(error) = reply.get("error") {
        return Err(format!("QMP error: {error}"));
    }
    Ok(())
}

/// Sends a whole typed run over one session, pacing successive keystrokes
/// by [`crate::qmp::KEY_PACE`]: back-to-back `send-key` commands lose
/// characters between the guest keyboard device's polls, and one lock
/// hold keeps another feature's commands out of the middle of the text.
fn qmp_send_many(root: &Path, commands: &[Value]) -> Result<(), String> {
    let _settings = settings(root)?;
    let socket = crate::actions::ctl::qmp_socket_path(root, reims_engine_mgr::DEFAULT_VM);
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
/// time matches the guest-setup typer's, so a fast Cmd chord is not
/// released before the guest polls the keyboard.
pub(super) fn key_chord_command(chord: &str, keymap: &KeymapConfig) -> Result<Value, String> {
    let keys = crate::qmp::parse_key_chord(chord, keymap)?;
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    Ok(crate::qmp::send_key_command(&refs))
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

/// Builds one `send-key` command per character of `text` (shared table
/// and command shape in `crate::qmp`).
pub(super) fn type_commands(text: &str) -> Result<Vec<Value>, String> {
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

/// Queues unicode text for the guest agent to insert. QMP `send-key` has
/// no qcode for most non-ASCII characters, so they travel through the
/// bridge queue instead; the agent stages them on the guest pasteboard
/// and asks the launcher to press Cmd+V over QMP (no Accessibility
/// grant needed in the guest). Fails when the bridge is not serving
/// (launcher not running the VM) or has no token.
fn queue_type_via_bridge(root: &Path, text: &str) -> Result<(), String> {
    let port = settings(root)?.bridge_port;
    let token_path = root
        .join("vms")
        .join(reims_engine_mgr::DEFAULT_VM)
        .join("bridge.token");
    let token = std::fs::read_to_string(&token_path)
        .map_err(|error| format!("cannot read the bridge token ({error})"))?;
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(3));
    agent
        .post(&format!("http://127.0.0.1:{port}/input/type"))
        .header("Authorization", format!("Bearer {}", token.trim()))
        .send(text.to_owned())
        .map(|_| ())
        .map_err(|error| {
            format!(
                "guest bridge unreachable on port {port} ({error}); \
                 unicode typing needs the launcher running the guest agent"
            )
        })?;
    // The agent inserts the text via a staged paste that waits for a
    // host-side Cmd+V. With the GUI running its tick services that;
    // without it (headless testing) this process does — claim-gated so
    // exactly one of us presses.
    service_queued_paste(root, &agent, port, token.trim())
}

/// Waits for the guest agent to stage the queued text, claims the paste
/// if the GUI tick has not, presses Cmd+V over QMP, and confirms — or
/// returns once the pending paste clears (the GUI pressed it).
fn service_queued_paste(
    root: &Path,
    agent: &ureq::Agent,
    port: u16,
    token: &str,
) -> Result<(), String> {
    let auth = format!("Bearer {token}");
    // The agent-side worst case (restore the saved clipboard, stage the
    // new pasteboard, signal the bridge) can exceed 30 s before the paste
    // is even pending; the bridge's own 10 s window is per staged POST
    // and re-arms per attempt, so this wait gets a wider budget.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    let mut saw_pending = false;
    // One claim token per seq-attempt, reused across this repoll loop for
    // the same seq (a 409 stand-down keeps retrying as the same presser);
    // a new seq mints a new token.
    let mut claim_for: Option<(u64, String)> = None;
    loop {
        if std::time::Instant::now() >= deadline {
            return Err(String::from(
                "timed out waiting for the guest agent to confirm the paste",
            ));
        }
        let pending = agent
            .get(&format!("http://127.0.0.1:{port}/input/paste-pending"))
            .header("Authorization", &auth)
            .call()
            .ok()
            .and_then(|mut response| response.body_mut().read_to_string().ok())
            .and_then(|body| body.trim().parse::<u64>().ok());
        let Some(seq) = pending else {
            if saw_pending {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            continue;
        };
        saw_pending = true;
        let claim_token = match &claim_for {
            Some((held_seq, held_token)) if *held_seq == seq => held_token.clone(),
            _ => {
                let minted = crate::bridge::new_paste_claim_token();
                claim_for = Some((seq, minted.clone()));
                minted
            }
        };
        // Ok(false) (the GUI claimed it) and Err (transport) both mean
        // "not ours to press": sleep and poll again, as before.
        let claimed = matches!(
            crate::bridge::claim_paste(agent, port, token, &claim_token, seq),
            Ok(true)
        );
        if !claimed {
            std::thread::sleep(std::time::Duration::from_millis(200));
            continue;
        }
        let chord = key_chord_command("cmd+v", &KeymapConfig::raw())?;
        qmp_send(root, &chord)?;
        crate::bridge::confirm_paste_done(agent, port, token, &claim_token, seq)?;
        return Ok(());
    }
}

pub(super) fn type_outcome(root: &Path, args: &[String]) -> CmdOutcome {
    if args.is_empty() {
        return CmdOutcome::usage("type requires text, e.g.: type hello");
    }
    let text = args.join(" ");
    let commands = match type_commands(&text) {
        Ok(commands) => commands,
        Err(error) => {
            return match queue_type_via_bridge(root, &text) {
                Ok(()) => CmdOutcome::ok(
                    json!({ "queued": true, "chars_sent": text.chars().count() }),
                    format!(
                        "Queued {} character(s) for the guest agent to type.",
                        text.chars().count()
                    ),
                ),
                Err(queue_error) => CmdOutcome::usage(format!(
                    "{error}; also not queueable for the guest agent: {queue_error}"
                )),
            };
        }
    };
    if let Err(error) = qmp_send_many(root, &commands) {
        return CmdOutcome::fail(error);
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
        // Endpoints are parsed u64 pixel coordinates and step/DRAG_STEPS
        // is in 0..=1, so each interpolation stays between its endpoints:
        // a non-negative coordinate whose f64 rounding is sub-pixel noise.
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "interpolating between u64 pixel endpoints with step/16 in 0..=1 keeps the result a non-negative coordinate; >2^53 precision is sub-pixel"
        )]
        let x =
            (x1 as f64 + (x2 as f64 - x1 as f64) * step as f64 / DRAG_STEPS as f64).round() as u64;
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "interpolating between u64 pixel endpoints with step/16 in 0..=1 keeps the result a non-negative coordinate; >2^53 precision is sub-pixel"
        )]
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
    let key = crate::qmp::SessionKey::new(Some(socket), 0);
    let commands = drag_commands(x1, y1, x2, y2);
    let last = commands.len() - 1;
    let drag_result = crate::qmp::with_qmp_session(&key, |reader| {
        for (index, command) in commands.iter().enumerate() {
            let reply =
                crate::qmp::send(reader, command).and_then(|()| crate::qmp::read_reply(reader))?;
            if reply.get("error").is_some() {
                return Err(format!("QMP error: {reply}"));
            }
            // Between points while held (after the press, before the release):
            // let the tablet poll catch up so the guest tracks a real drag.
            if (1..last).contains(&index) {
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
        }
        Ok(())
    });
    if let Err(error) = drag_result {
        return CmdOutcome::fail(error);
    }
    CmdOutcome::ok(
        json!({ "from": [x1, y1], "to": [x2, y2], "steps": DRAG_STEPS }),
        format!("Dragged ({x1}, {y1}) -> ({x2}, {y2})."),
    )
}
