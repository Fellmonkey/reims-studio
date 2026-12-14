use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, Once, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use reims_core::prelude::KeymapConfig;

use super::{CmdOutcome, Flags, settings};

/// One QMP round-trip against the running VM. Requires a readable settings
/// file up front so misuse (wrong portable root) fails before touching QEMU;
/// the socket path itself does not need the port.
fn qmp_roundtrip(root: &Path, vm: &str, command: &Value) -> Result<Value, String> {
    let _settings = settings(root)?;
    let socket = crate::actions::ctl::qmp_socket_path(root, vm);
    let key = crate::qmp::SessionKey::new(Some(socket), 0);
    crate::qmp::with_qmp_session(&key, |reader| {
        crate::qmp::send(reader, command)?;
        crate::qmp::read_reply(reader)
    })
}

/// Sends one command, turning a QMP `error` reply into a failure.
fn qmp_send(root: &Path, vm: &str, command: &Value) -> Result<(), String> {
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
fn qmp_send_many(root: &Path, vm: &str, commands: &[Value]) -> Result<(), String> {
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

pub(super) fn qmp_outcome(root: &Path, vm: &str, args: &[String]) -> CmdOutcome {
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
fn resolve_keymap(root: &Path, vm: &str, flags: &Flags) -> KeymapConfig {
    let mut keymap = super::vm_config_for(root, vm)
        .map_or_else(|_| KeymapConfig::default(), |config| config.keymap);
    if let Some(preset) = &flags.keymap {
        keymap.ctrl = preset.ctrl;
        keymap.alt = preset.alt;
        keymap.super_key = preset.super_key;
        keymap.shift = preset.shift;
    }
    keymap
}

pub(super) fn key_outcome(root: &Path, vm: &str, args: &[String], flags: &Flags) -> CmdOutcome {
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
fn queue_type_via_bridge(root: &Path, vm: &str, text: &str) -> Result<(), String> {
    let port = settings(root)?.bridge_port;
    let token_path = root.join("vms").join(vm).join("bridge.token");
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
    service_queued_paste(root, vm, &agent, port, token.trim())
}

/// Consecutive empty `paste-pending` polls (after a pending paste was
/// seen) that mean "another presser already did it". Two, not one: a
/// single empty answer can be a bridge/agent transient (the agent
/// re-staging between its own attempts clears and re-arms the pending
/// seq), and returning success then would report text typed that never
/// landed. Transport failures do not count at all (see the `Err` arm
/// in [`wait_queued_paste`]) — they prove nothing about the paste.
const EMPTY_POLLS_AFTER_PENDING: u32 = 2;

/// One `GET /input/paste-pending` answer, decoded. The bridge serves
/// exactly three body shapes: `<seq>` while a paste is staged
/// ([`PastePoll::Pending`]), the `done:<seq>` completion marker while
/// idle after the latest paste was pressed and confirmed
/// ([`PastePoll::Done`]), and an empty body
/// ([`PastePoll::Empty`] — nothing pending, no completion on record,
/// or an older bridge that never learned the marker).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PastePoll {
    /// A paste is staged and waiting for a presser to claim it.
    Pending(u64),
    /// The latest completed paste, sequence carried along. Observed by
    /// this waiter (which only polls after its own `/input/type` POST,
    /// and the bridge clears the marker on that POST and on every new
    /// staging) it can only be a paste that completed after that POST
    /// — pressed by the other presser, possibly without this waiter
    /// ever seeing it pending.
    Done(u64),
    /// Nothing pending and no completion marker.
    Empty,
}

/// Parses one `paste-pending` body into a [`PastePoll`]. A malformed
/// or non-numeric body (including a `done:` prefix with no valid
/// positive sequence behind it) is an `Err`, so the wait loop treats
/// it like a failed read — sleep and poll again — never as a cleared
/// paste.
fn parse_paste_poll_body(body: &str) -> Result<PastePoll, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Ok(PastePoll::Empty);
    }
    if let Some(rest) = trimmed.strip_prefix("done:") {
        return match rest.trim().parse::<u64>() {
            Ok(seq) if seq > 0 => Ok(PastePoll::Done(seq)),
            Ok(_) => Err(String::from("bad paste-pending body: done sequence is 0")),
            Err(error) => Err(format!("bad paste-pending body: {error}")),
        };
    }
    trimmed
        .parse::<u64>()
        .map(PastePoll::Pending)
        .map_err(|error| format!("bad paste-pending body: {error}"))
}

/// Waits for the guest agent to stage the queued text, claims the paste
/// if the GUI tick has not, presses Cmd+V over QMP, and confirms — or
/// returns once the bridge reports the paste done (the GUI pressed
/// it, seen directly as the `done:<seq>` marker or as the pending
/// paste clearing).
fn service_queued_paste(
    root: &Path,
    vm: &str,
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
    // `fetch_pending`: `Ok(PastePoll::Empty)` is the bridge saying
    // nothing is staged and no paste completed (empty body);
    // transport/body/parse failures are `Err` so the wait loop never
    // mistakes them for a cleared paste.
    let mut fetch_pending = || -> Result<PastePoll, String> {
        let mut response = agent
            .get(&format!("http://127.0.0.1:{port}/input/paste-pending"))
            .header("Authorization", &auth)
            .call()
            .map_err(|error| format!("reading the pending paste failed: {error}"))?;
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|error| format!("reading the pending paste failed: {error}"))?;
        parse_paste_poll_body(&body)
    };
    let mut try_claim = |seq: u64, claim_token: &str| {
        crate::bridge::claim_paste(agent, port, token, claim_token, seq)
    };
    let mut press_and_confirm = |seq: u64, claim_token: &str| -> Result<(), String> {
        let chord = key_chord_command("cmd+v", &KeymapConfig::raw())?;
        qmp_send(root, vm, &chord)?;
        crate::bridge::confirm_paste_done(agent, port, token, claim_token, seq)
    };
    wait_queued_paste(
        deadline,
        std::time::Duration::from_millis(200),
        &mut fetch_pending,
        &mut try_claim,
        &mut press_and_confirm,
    )
}

/// The claim race between this process and the GUI tick, factored over
/// its three effects so tests can drive it with a fake bridge:
///
/// - `fetch_pending` reports the staged seq (`Ok(PastePoll::Pending)`),
///   the `done:<seq>` completion marker (`Ok(PastePoll::Done)`),
///   nothing staged (`Ok(PastePoll::Empty)`), or a failed read (`Err`).
/// - `try_claim(seq, token)` claims the paste for this presser:
///   `Ok(true)` won, `Ok(false)` a 409 (the other presser holds it),
///   `Err` transport failure.
/// - `press_and_confirm(seq, token)` presses Cmd+V and confirms.
///
/// Exit conditions: our claim wins and the press confirms (`Ok`); a
/// `Done(seq)` marker arrives (`Ok`, never having claimed — see the
/// arm below); or a pending paste we saw is gone for
/// [`EMPTY_POLLS_AFTER_PENDING`] consecutive empty polls — the other
/// presser claimed, pressed and confirmed between our polls, which is
/// exactly the successful insertion the caller is waiting for (`Ok`,
/// never having claimed; kept for bridges too old to serve the
/// marker). A 409 therefore never spins to the deadline: it keeps
/// polling until the pending clears. Only a paste that never becomes
/// pending at all (the agent never staged) hits the deadline `Err`.
fn wait_queued_paste<F, C, P>(
    deadline: std::time::Instant,
    poll_interval: std::time::Duration,
    fetch_pending: &mut F,
    try_claim: &mut C,
    press_and_confirm: &mut P,
) -> Result<(), String>
where
    F: FnMut() -> Result<PastePoll, String>,
    C: FnMut(u64, &str) -> Result<bool, String>,
    P: FnMut(u64, &str) -> Result<(), String>,
{
    let mut saw_pending = false;
    let mut empty_polls: u32 = 0;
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
        match fetch_pending() {
            // A failed read proves nothing: neither a cleared paste nor
            // a still-staged one. Sleep and poll again without touching
            // the empty streak.
            Err(_) => std::thread::sleep(poll_interval),
            // The other presser finished. This waiter only starts
            // polling after its own `POST /input/type` succeeded, and
            // that POST returns no sequence (the 204 body is discarded
            // in `queue_type_via_bridge`), so the sequence cannot be
            // compared against "ours" here. What makes the marker
            // trustworthy anyway: the bridge clears its last-done
            // marker both when text is queued (`/input/type`) and when
            // a paste is newly staged, so a `done:<seq>` observed by
            // this poll loop completed *after* our POST — the GUI tick
            // in this same process claimed, pressed and confirmed,
            // possibly entirely between two of our polls (the case
            // `saw_pending` never caught and used to hang to the
            // deadline). Our own completion never arrives here: a won
            // claim returns through `press_and_confirm` directly. The
            // consciously accepted residue: a paste staged *before*
            // our POST (e.g. an IME phrase queued moments earlier)
            // completing in the same window would also read as our
            // success. The only competitor is the GUI tick of this
            // same user's session serving the same input queue, and
            // sequential CLI commands cannot be overtaken from outside
            // that window — the marker is the best signal available.
            Ok(PastePoll::Done(_seq)) => return Ok(()),
            Ok(PastePoll::Empty) => {
                if saw_pending {
                    empty_polls += 1;
                    if empty_polls >= EMPTY_POLLS_AFTER_PENDING {
                        return Ok(());
                    }
                }
                std::thread::sleep(poll_interval);
            }
            Ok(PastePoll::Pending(seq)) => {
                saw_pending = true;
                empty_polls = 0;
                let claim_token = match &claim_for {
                    Some((held_seq, held_token)) if *held_seq == seq => held_token.clone(),
                    _ => {
                        let minted = crate::bridge::new_paste_claim_token();
                        claim_for = Some((seq, minted.clone()));
                        minted
                    }
                };
                // Ok(false) (the GUI claimed it) and Err (transport) both mean
                // "not ours to press": sleep and poll again. The poll loop
                // above turns the pending clearing into the success return.
                if matches!(try_claim(seq, &claim_token), Ok(true)) {
                    return press_and_confirm(seq, &claim_token);
                }
                std::thread::sleep(poll_interval);
            }
        }
    }
}

pub(super) fn type_outcome(root: &Path, vm: &str, args: &[String]) -> CmdOutcome {
    if args.is_empty() {
        return CmdOutcome::usage("type requires text, e.g.: type hello");
    }
    let text = args.join(" ");
    let commands = match type_commands(&text) {
        Ok(commands) => commands,
        Err(error) => {
            return match queue_type_via_bridge(root, vm, &text) {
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
    if let Err(error) = qmp_send_many(root, vm, &commands) {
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

/// Validates one pointer-button name for `input-send-event`, normalized
/// to lowercase. Only the three QEMU tablet buttons are held inputs;
/// anything else is a usage error before anything is sent or recorded.
fn validate_button(button: &str) -> Result<String, String> {
    let normalized = button.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "left" | "right" | "middle" => Ok(normalized),
        _ => Err(format!(
            "button must be left, right or middle, got {button:?}"
        )),
    }
}

/// Builds the raw `input-send-event` button command for an already
/// validated button name.
fn button_event_value(button: &str, down: bool) -> Value {
    json!({
        "execute": "input-send-event",
        "arguments": { "events": [
            { "type": "btn", "data": { "button": button, "down": down } },
        ] },
    })
}

/// Builds the `input-send-event` command for one button press/release.
fn button_command(button: &str, down: bool) -> Result<Value, String> {
    Ok(button_event_value(&validate_button(button)?, down))
}

/// Builds the left-button press/release command the click/drag paths use.
fn left_button_command(down: bool) -> Value {
    button_event_value("left", down)
}

/// Move first, then press/release as their own commands: the USB tablet
/// polls its state, so a press/release bundled with the move in one command
/// can come and go between polls and the guest never sees the click.
/// Shared with the bridge's host-drop pre-click (`bridge::typing::click_at`).
pub(crate) fn pointer_commands(x: u64, y: u64, click: bool) -> Vec<Value> {
    let mut commands = vec![move_command(x, y)];
    if click {
        commands.push(left_button_command(true));
        commands.push(left_button_command(false));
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
    let mut commands = vec![move_command(x1, y1), left_button_command(true)];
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
    commands.push(left_button_command(false));
    commands
}

pub(super) fn pointer_outcome(root: &Path, vm: &str, args: &[String], click: bool) -> CmdOutcome {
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
        if let Err(error) = qmp_send(root, vm, &command) {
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
pub(super) fn drag_outcome(root: &Path, vm: &str, args: &[String]) -> CmdOutcome {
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
    let socket = crate::actions::ctl::qmp_socket_path(root, vm);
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

/// Builds the `input-send-event` command for one key press/release:
/// a single `key` event whose key is the QEMU qcode. This is the held
/// counterpart of `send-key` (`crate::qmp::send_key_command`), which
/// presses and releases in one command and so cannot hold a chord.
pub(super) fn key_event_command(qcode: &str, down: bool) -> Value {
    json!({
        "execute": "input-send-event",
        "arguments": { "events": [
            { "type": "key", "data": { "down": down, "key": { "type": "qcode", "data": qcode } } },
        ] },
    })
}

/// How long a held key/button stays down without being touched again.
/// Every `note_down` (a fresh press, or a repeat `key-down` of the same
/// key) re-arms this TTL, so a client holding a modifier and acting on
/// it periodically never trips the sweeper mid-gesture.
const HELD_TTL: Duration = Duration::from_secs(120);

/// Re-arm delay after a release the guest VM actively refused (a QMP
/// `error` reply): the VM is alive, so the release is retried rather
/// than dropped.
const HELD_REARM: Duration = Duration::from_secs(30);

/// Sweeper tick: expired entries are released within one tick of their
/// deadline, so the effective hold is TTL plus at most this interval.
const HELD_SWEEP_INTERVAL: Duration = Duration::from_secs(5);

/// One held input: a guest key qcode or a named pointer button.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum HeldKey {
    Key(String),
    Button(String),
}

impl HeldKey {
    /// The `key:<qcode>` / `button:<name>` spelling the `release`
    /// command and its reports use.
    fn label(&self) -> String {
        match self {
            HeldKey::Key(qcode) => format!("key:{qcode}"),
            HeldKey::Button(button) => format!("button:{button}"),
        }
    }
}

/// Ledger state for one held input: which process-local root releases
/// it, the generation a stale sweeper snapshot must match, and the
/// instant after which the sweeper takes over.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HeldRecord {
    root: PathBuf,
    generation: u64,
    deadline: Instant,
}

/// A snapshot of one ledger entry, the unit the sweeper and `release`
/// work from: `generation` is re-checked before anything is sent, so a
/// snapshot taken before a re-press can never release the new press.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HeldEntry {
    vm: String,
    key: HeldKey,
    root: PathBuf,
    generation: u64,
    deadline: Instant,
}

/// The result of one release send, classified for the ledger: a QMP
/// `error` reply (`Operational`) proves the VM is alive and refused —
/// retry later; any connection/settings failure (`Unavailable`) is
/// treated as a dead VM and the record is forgotten (see
/// [`HeldLedger::finish_release`] for the honest limit of that call).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReleaseSendResult {
    Ok,
    Operational(String),
    Unavailable(String),
}

/// What [`HeldLedger::finish_release`] did with one snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReleaseDisposition {
    /// Released and removed from the ledger.
    Released,
    /// The VM could not be reached; the record was forgotten.
    Forgotten,
    /// The VM refused the release; the record was re-armed +30 s.
    Rearmed,
    /// The snapshot generation no longer matches (a newer press owns
    /// the key now, or the entry is already gone): nothing was touched.
    Stale,
}

/// The process-local held-input ledger. Pure map logic over caller
/// supplied `Instant`s so tests drive expiry with a fake clock; the
/// production sweeper feeds it real time.
#[derive(Debug, Default)]
struct HeldLedger {
    records: HashMap<(String, HeldKey), HeldRecord>,
}

impl HeldLedger {
    fn new() -> Self {
        Self {
            records: HashMap::new(),
        }
    }

    /// Records (or re-records) one press *before* its down event is
    /// sent — the send may never return answers while the key is
    /// already down in the guest, and the sweeper must still know.
    /// Returns the new generation; the deadline re-arms to now + TTL.
    fn note_down(&mut self, root: &Path, vm: &str, key: HeldKey, now: Instant) -> u64 {
        let record = self
            .records
            .entry((vm.to_owned(), key))
            .or_insert_with(|| HeldRecord {
                root: root.to_path_buf(),
                generation: 0,
                deadline: now,
            });
        record.root = root.to_path_buf();
        record.generation = record.generation.saturating_add(1);
        record.deadline = now + HELD_TTL;
        record.generation
    }

    /// Drops one entry after a successful explicit key/button up.
    fn note_up(&mut self, vm: &str, key: &HeldKey) -> Option<HeldEntry> {
        self.records
            .remove(&(vm.to_owned(), key.clone()))
            .map(|record| HeldEntry {
                vm: vm.to_owned(),
                key: key.clone(),
                root: record.root.clone(),
                generation: record.generation,
                deadline: record.deadline,
            })
    }

    fn record(&self, vm: &str, key: &HeldKey) -> Option<&HeldRecord> {
        self.records.get(&(vm.to_owned(), key.clone()))
    }

    /// Snapshots the entries for one VM (`None` = every VM), in a
    /// deterministic `(vm, label)` order so reports and tests are stable.
    fn snapshot_held(&self, vm: Option<&str>) -> Vec<HeldEntry> {
        let mut entries: Vec<HeldEntry> = self
            .records
            .iter()
            .filter(|((entry_vm, _), _)| vm.is_none_or(|vm| vm == entry_vm.as_str()))
            .map(|((entry_vm, key), record)| HeldEntry {
                vm: entry_vm.clone(),
                key: key.clone(),
                root: record.root.clone(),
                generation: record.generation,
                deadline: record.deadline,
            })
            .collect();
        entries.sort_by(|left, right| {
            left.vm
                .cmp(&right.vm)
                .then_with(|| left.key.label().cmp(&right.key.label()))
        });
        entries
    }

    /// Snapshots every entry whose deadline has passed at `now`.
    fn snapshot_expired(&self, now: Instant) -> Vec<HeldEntry> {
        self.snapshot_held(None)
            .into_iter()
            .filter(|entry| entry.deadline <= now)
            .collect()
    }

    /// Snapshots the entries an explicit `release` targets: all held
    /// for `vm` when `filter` is `None`, else the listed inputs that
    /// are actually held, in the caller's order (duplicates dropped).
    /// A listed-but-not-held input is simply absent — releasing it
    /// again would be a no-op on the guest anyway.
    fn snapshot_selected(&self, vm: &str, filter: Option<&[HeldKey]>) -> Vec<HeldEntry> {
        let Some(filter) = filter else {
            return self.snapshot_held(Some(vm));
        };
        let mut seen: Vec<&HeldKey> = Vec::new();
        let mut entries = Vec::new();
        for key in filter {
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            if let Some(record) = self.record(vm, key) {
                entries.push(HeldEntry {
                    vm: vm.to_owned(),
                    key: key.clone(),
                    root: record.root.clone(),
                    generation: record.generation,
                    deadline: record.deadline,
                });
            }
        }
        entries
    }

    /// The generation guard: `true` only while the snapshot still
    /// describes the ledger's current press of this input.
    fn should_release(&self, entry: &HeldEntry) -> bool {
        self.record(&entry.vm, &entry.key)
            .is_some_and(|record| record.generation == entry.generation)
    }

    /// Applies one send result to a snapshot taken earlier. The
    /// generation is checked again here: a press that landed while the
    /// send was in flight keeps its record (the sweeper will send a
    /// fresh, harmless extra key-up at its own deadline).
    ///
    /// `Unavailable` forgets the record instead of re-arming forever.
    /// A connection failure cannot be told apart from a dead VM here —
    /// `qmp_send` surfaces both as one error string — so the choice is
    /// deliberate: against a dead VM there is nothing left to release,
    /// and retrying a transient failure against a live VM is traded
    /// for not pinning a corpse's entry in the ledger indefinitely.
    /// The residue (a transient blip on a live VM can leave the guest
    /// key down until reset) is documented in `docs/MCP.md`.
    fn finish_release(
        &mut self,
        entry: &HeldEntry,
        now: Instant,
        result: ReleaseSendResult,
    ) -> ReleaseDisposition {
        if !self.should_release(entry) {
            return ReleaseDisposition::Stale;
        }
        match result {
            ReleaseSendResult::Ok => {
                self.records.remove(&(entry.vm.clone(), entry.key.clone()));
                ReleaseDisposition::Released
            }
            ReleaseSendResult::Unavailable(_) => {
                self.records.remove(&(entry.vm.clone(), entry.key.clone()));
                ReleaseDisposition::Forgotten
            }
            ReleaseSendResult::Operational(_) => {
                if let Some(record) = self.record_mut(&entry.vm, &entry.key) {
                    record.deadline = now + HELD_REARM;
                }
                ReleaseDisposition::Rearmed
            }
        }
    }

    fn record_mut(&mut self, vm: &str, key: &HeldKey) -> Option<&mut HeldRecord> {
        self.records.get_mut(&(vm.to_owned(), key.clone()))
    }

    /// Releases one snapshot entry, checking the generation guard
    /// *before* sending: a stale snapshot (superseded by a re-press)
    /// never reaches the guest at all. Test-facing convenience: the
    /// production sweeper applies the same steps lock-by-lock so it
    /// never holds the ledger lock across a QMP round-trip.
    #[cfg(test)]
    fn release_entry<F>(
        &mut self,
        entry: &HeldEntry,
        now: Instant,
        send: &mut F,
    ) -> ReleaseDisposition
    where
        F: FnMut(&HeldEntry) -> ReleaseSendResult,
    {
        if !self.should_release(entry) {
            return ReleaseDisposition::Stale;
        }
        let result = send(entry);
        self.finish_release(entry, now, result)
    }

    /// Sweeps every entry expired at `now`, releasing through `send`.
    #[cfg(test)]
    fn sweep_expired<F>(
        &mut self,
        now: Instant,
        mut send: F,
    ) -> Vec<(HeldEntry, ReleaseDisposition)>
    where
        F: FnMut(&HeldEntry) -> ReleaseSendResult,
    {
        self.snapshot_expired(now)
            .iter()
            .map(|entry| {
                let disposition = self.release_entry(entry, now, &mut send);
                (entry.clone(), disposition)
            })
            .collect()
    }
}

/// The one process-local ledger. It lives in whichever process
/// executes the input commands — the GUI process on the pipe path, the
/// MCP/`--cli` process itself otherwise — which is why the held
/// commands are `execute` arms: the pipe must deliver them to the
/// process whose ledger (and sweeper) owns the press.
static HELD_LEDGER: OnceLock<Mutex<HeldLedger>> = OnceLock::new();
static HELD_SWEEPER: Once = Once::new();

fn lock_held_ledger() -> MutexGuard<'static, HeldLedger> {
    HELD_LEDGER
        .get_or_init(|| Mutex::new(HeldLedger::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Starts the sweeper thread on first use: one tick every
/// [`HELD_SWEEPER_INTERVAL`] releases whatever expired in this process.
/// Detached — a process exits with its threads, and the MCP EOF hook
/// (or the executing process's own death) is covered separately.
fn ensure_held_sweeper() {
    HELD_SWEEPER.call_once(|| {
        let _spawned = std::thread::Builder::new()
            .name(String::from("reims-held-sweeper"))
            .spawn(|| {
                loop {
                    std::thread::sleep(HELD_SWEEP_INTERVAL);
                    sweep_held_expired(Instant::now());
                }
            });
    });
}

fn note_down_held(root: &Path, vm: &str, key: HeldKey, now: Instant) -> u64 {
    ensure_held_sweeper();
    lock_held_ledger().note_down(root, vm, key, now)
}

fn note_up_held(vm: &str, key: &HeldKey) -> Option<HeldEntry> {
    lock_held_ledger().note_up(vm, key)
}

/// The up command one held entry releases with.
fn up_command_for_key(key: &HeldKey) -> Value {
    match key {
        HeldKey::Key(qcode) => key_event_command(qcode, false),
        // Button names only enter the ledger through `validate_button`.
        HeldKey::Button(button) => {
            button_command(button, false).unwrap_or_else(|_| button_event_value(button, false))
        }
    }
}

/// Sends one release over QMP and classifies the outcome for the
/// ledger: a `QMP error:` reply proves a live VM refused (re-arm and
/// retry); every other failure (connection, settings, closed socket)
/// is `Unavailable` — the VM is treated as gone and the record is
/// forgotten rather than retried forever. See
/// [`HeldLedger::finish_release`].
fn send_up_for_entry(entry: &HeldEntry) -> ReleaseSendResult {
    match qmp_send(&entry.root, &entry.vm, &up_command_for_key(&entry.key)) {
        Ok(()) => ReleaseSendResult::Ok,
        Err(error) if error.starts_with("QMP error:") => ReleaseSendResult::Operational(error),
        Err(error) => ReleaseSendResult::Unavailable(error),
    }
}

/// One sweeper pass over the shared ledger with the real clock. The
/// lock is never held across a QMP round-trip: snapshot, re-check the
/// generation guard under the lock, send unlocked, then apply the
/// result under the lock (which re-checks the generation).
fn sweep_held_expired(now: Instant) {
    let snapshots = lock_held_ledger().snapshot_expired(now);
    for entry in snapshots {
        if !lock_held_ledger().should_release(&entry) {
            continue;
        }
        let result = send_up_for_entry(&entry);
        lock_held_ledger().finish_release(&entry, Instant::now(), result);
    }
}

/// Releases every held input this process knows about, best effort —
/// the MCP stdio EOF hook calls it so a cleanly closed local MCP
/// server never leaves guest keys down. On the pipe path the ledger
/// lives in the GUI process, where this is a no-op for the MCP
/// process and the GUI sweeper releases at TTL instead (see
/// `docs/MCP.md`).
pub(crate) fn release_all_local() {
    let snapshots = lock_held_ledger().snapshot_held(None);
    for entry in snapshots {
        if !lock_held_ledger().should_release(&entry) {
            continue;
        }
        let result = send_up_for_entry(&entry);
        lock_held_ledger().finish_release(&entry, Instant::now(), result);
    }
}

/// Resolves one chord to guest qcodes under `keymap` — the same
/// pipeline `key` uses, so a held chord and a tapped chord spell the
/// same keys.
fn chord_qcodes(chord: &str, keymap: &KeymapConfig) -> Result<Vec<String>, String> {
    crate::qmp::parse_key_chord(chord, keymap)
}

/// Resolves every chord in `args` to guest qcodes under `keymap`, in
/// order — the one loop `key_down_outcome` and `key_up_outcome` share
/// (the first bad chord refuses the whole command before anything is
/// sent).
fn resolve_chord_qcodes(args: &[String], keymap: &KeymapConfig) -> Result<Vec<String>, String> {
    let mut qcodes: Vec<String> = Vec::new();
    for chord in args {
        qcodes.append(&mut chord_qcodes(chord, keymap)?);
    }
    Ok(qcodes)
}

pub(super) fn key_down_outcome(
    root: &Path,
    vm: &str,
    args: &[String],
    flags: &Flags,
) -> CmdOutcome {
    if args.is_empty() {
        return CmdOutcome::usage(
            "key-down requires a key chord, e.g.: key-down ctrl+alt (held until key-up, release, or the 120s TTL)",
        );
    }
    let keymap = resolve_keymap(root, vm, flags);
    let qcodes = match resolve_chord_qcodes(args, &keymap) {
        Ok(qcodes) => qcodes,
        Err(error) => return CmdOutcome::usage(error),
    };
    // Record before sending each down event: the send may not return
    // (a wedged QMP session) while the key is already down in the
    // guest, and the ledger is the only thing that can release it later.
    for qcode in &qcodes {
        note_down_held(root, vm, HeldKey::Key(qcode.clone()), Instant::now());
        if let Err(error) = qmp_send(root, vm, &key_event_command(qcode, true)) {
            return CmdOutcome::fail(error);
        }
    }
    CmdOutcome::ok(
        json!({ "keys_down": qcodes, "vm": vm }),
        format!(
            "Pressed and holding {} key(s) for {vm}: {}.",
            qcodes.len(),
            qcodes.join(", ")
        ),
    )
}

pub(super) fn key_up_outcome(root: &Path, vm: &str, args: &[String], flags: &Flags) -> CmdOutcome {
    if args.is_empty() {
        return CmdOutcome::usage(
            "key-up requires a key chord, e.g.: key-up ctrl+alt (releases a chord held by key-down)",
        );
    }
    let keymap = resolve_keymap(root, vm, flags);
    let qcodes = match resolve_chord_qcodes(args, &keymap) {
        Ok(qcodes) => qcodes,
        Err(error) => return CmdOutcome::usage(error),
    };
    // Release in reverse press order (the last key down goes first),
    // as a human letting go of a chord does. A failed send keeps the
    // ledger record, so the sweeper retries at the entry's deadline.
    for qcode in qcodes.iter().rev() {
        if let Err(error) = qmp_send(root, vm, &key_event_command(qcode, false)) {
            return CmdOutcome::fail(error);
        }
        note_up_held(vm, &HeldKey::Key(qcode.clone()));
    }
    CmdOutcome::ok(
        json!({ "keys_up": qcodes, "vm": vm }),
        format!("Released {} key(s) for {vm}.", qcodes.len()),
    )
}

pub(super) fn button_down_outcome(root: &Path, vm: &str, args: &[String]) -> CmdOutcome {
    let Some(button_arg) = args.first() else {
        return CmdOutcome::usage(
            "button-down requires a button, e.g.: button-down left [x y] (held until button-up, release, or the 120s TTL)",
        );
    };
    let button = match validate_button(button_arg) {
        Ok(button) => button,
        Err(error) => return CmdOutcome::usage(error),
    };
    let coords = match args.len() {
        1 => None,
        3 => match (args[1].parse::<u64>(), args[2].parse::<u64>()) {
            (Ok(x), Ok(y)) => Some((x, y)),
            _ => {
                return CmdOutcome::usage(
                    "button-down coordinates must be non-negative integers: button-down <button> <x> <y>",
                );
            }
        },
        _ => {
            return CmdOutcome::usage(
                "button-down takes a button and optional coordinates: button-down <left|right|middle> [x y]",
            );
        }
    };
    // Move first (its own command, like a click), then record, then
    // press as its own command: the tablet polls, so a press bundled
    // with the move can come and go between polls unseen.
    if let Some((x, y)) = coords
        && let Err(error) = qmp_send(root, vm, &move_command(x, y))
    {
        return CmdOutcome::fail(error);
    }
    note_down_held(root, vm, HeldKey::Button(button.clone()), Instant::now());
    let command = match button_command(&button, true) {
        Ok(command) => command,
        Err(error) => return CmdOutcome::usage(error),
    };
    if let Err(error) = qmp_send(root, vm, &command) {
        return CmdOutcome::fail(error);
    }
    let mut data = json!({ "button": button, "down": true, "vm": vm });
    if let Some((x, y)) = coords {
        data["x"] = json!(x);
        data["y"] = json!(y);
    }
    CmdOutcome::ok(
        data,
        format!("Pressed and holding the {button} button for {vm}."),
    )
}

pub(super) fn button_up_outcome(root: &Path, vm: &str, args: &[String]) -> CmdOutcome {
    if args.len() != 1 {
        return CmdOutcome::usage(
            "button-up requires a button, e.g.: button-up left (releases a button held by button-down)",
        );
    }
    let button = match validate_button(&args[0]) {
        Ok(button) => button,
        Err(error) => return CmdOutcome::usage(error),
    };
    let command = match button_command(&button, false) {
        Ok(command) => command,
        Err(error) => return CmdOutcome::usage(error),
    };
    if let Err(error) = qmp_send(root, vm, &command) {
        return CmdOutcome::fail(error);
    }
    note_up_held(vm, &HeldKey::Button(button.clone()));
    CmdOutcome::ok(
        json!({ "button": button, "down": false, "vm": vm }),
        format!("Released the {button} button for {vm}."),
    )
}

/// Parses `release` tokens into the selection it releases: no tokens
/// releases everything held for the VM; `key:<chord>` /
/// `button:<name>` tokens release those inputs (chords resolve to
/// qcodes under the VM's keymap). A bare `keys:` / `buttons:` marker
/// means "that category, but nothing listed" — an explicit empty
/// selection, NOT "all of that category" — so `release{keys:[]}` from
/// MCP can never widen into a release-everything.
fn parse_release_selection(
    root: &Path,
    vm: &str,
    args: &[String],
    flags: &Flags,
) -> Result<Option<Vec<HeldKey>>, String> {
    if args.is_empty() {
        return Ok(None);
    }
    let keymap = resolve_keymap(root, vm, flags);
    let mut selected: Vec<HeldKey> = Vec::new();
    for token in args {
        if token == "keys:" || token == "buttons:" {
            continue;
        }
        if let Some(chord) = token.strip_prefix("key:") {
            if chord.trim().is_empty() {
                return Err(String::from(
                    "release key: tokens need a chord, e.g.: release key:ctrl+c",
                ));
            }
            for qcode in chord_qcodes(chord, &keymap)? {
                selected.push(HeldKey::Key(qcode));
            }
        } else if let Some(button) = token.strip_prefix("button:") {
            selected.push(HeldKey::Button(validate_button(button)?));
        } else {
            return Err(format!(
                "release accepts key:<chord> and button:<left|right|middle> tokens, got {token:?}"
            ));
        }
    }
    Ok(Some(selected))
}

pub(super) fn release_outcome(root: &Path, vm: &str, args: &[String], flags: &Flags) -> CmdOutcome {
    let filter = match parse_release_selection(root, vm, args, flags) {
        Ok(filter) => filter,
        Err(error) => return CmdOutcome::usage(error),
    };
    let snapshots = lock_held_ledger().snapshot_selected(vm, filter.as_deref());
    let mut released_keys: Vec<String> = Vec::new();
    let mut released_buttons: Vec<String> = Vec::new();
    let mut forgotten: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    let mut skipped_stale: usize = 0;
    for entry in snapshots {
        if !lock_held_ledger().should_release(&entry) {
            skipped_stale += 1;
            continue;
        }
        let result = send_up_for_entry(&entry);
        match lock_held_ledger().finish_release(&entry, Instant::now(), result) {
            ReleaseDisposition::Released => match &entry.key {
                HeldKey::Key(qcode) => released_keys.push(qcode.clone()),
                HeldKey::Button(button) => released_buttons.push(button.clone()),
            },
            ReleaseDisposition::Forgotten => forgotten.push(entry.key.label()),
            ReleaseDisposition::Rearmed => failed.push(entry.key.label()),
            ReleaseDisposition::Stale => skipped_stale += 1,
        }
    }
    let released = released_keys.len() + released_buttons.len();
    let failed_total = failed.len();
    let data = json!({
        "vm": vm,
        "released": released,
        "keys": released_keys,
        "buttons": released_buttons,
        "forgotten": forgotten,
        "failed": failed,
        "skipped_stale": skipped_stale,
    });
    let human = format!("Released {released} held input(s) for {vm}.");
    if failed_total > 0 {
        CmdOutcome::fail_with(
            data,
            format!(
                "{human} Failed to release {failed_total} input(s); they stay in the ledger and are retried in 30s."
            ),
        )
    } else {
        CmdOutcome::ok(data, human)
    }
}

#[cfg(test)]
mod held_tests {
    use super::{
        Duration, HeldKey, HeldLedger, ReleaseDisposition, ReleaseSendResult, button_command,
        key_event_command, lock_held_ledger,
    };
    use reims_core::prelude::KeymapConfig;
    use serde_json::json;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::time::Instant;

    fn root() -> PathBuf {
        PathBuf::from("/tmp/reims-held-test")
    }

    #[test]
    fn sweep_before_ttl_is_a_no_op_and_after_ttl_releases() {
        let t0 = Instant::now();
        let mut ledger = HeldLedger::new();
        let generation = ledger.note_down(&root(), "vm1", HeldKey::Key(String::from("ctrl")), t0);
        assert_eq!(generation, 1);
        let sent: Rc<RefCell<Vec<HeldKey>>> = Rc::new(RefCell::new(Vec::new()));
        let send = {
            let sent = Rc::clone(&sent);
            move |entry: &super::HeldEntry| {
                sent.borrow_mut().push(entry.key.clone());
                ReleaseSendResult::Ok
            }
        };
        let mut send = send;
        // One second before the deadline: nothing expires.
        let early = ledger.sweep_expired(t0 + Duration::from_secs(119), &mut send);
        assert!(early.is_empty(), "sweep before TTL must be a no-op");
        assert!(sent.borrow().is_empty());
        assert!(
            ledger
                .record("vm1", &HeldKey::Key(String::from("ctrl")))
                .is_some()
        );

        // At the deadline the entry expires and is released.
        let swept = ledger.sweep_expired(t0 + Duration::from_secs(120), &mut send);
        assert_eq!(swept.len(), 1);
        assert_eq!(swept[0].1, ReleaseDisposition::Released);
        assert_eq!(
            sent.borrow().clone(),
            vec![HeldKey::Key(String::from("ctrl"))]
        );
        assert!(
            ledger
                .record("vm1", &HeldKey::Key(String::from("ctrl")))
                .is_none(),
            "released entry leaves the ledger"
        );
    }

    #[test]
    fn press_after_snapshot_blocks_the_stale_release() {
        let t0 = Instant::now();
        let mut ledger = HeldLedger::new();
        ledger.note_down(&root(), "vm1", HeldKey::Key(String::from("c")), t0);
        let snapshot = ledger.snapshot_expired(t0 + Duration::from_secs(121));
        assert_eq!(snapshot.len(), 1);
        // The client presses again after the snapshot was taken: the
        // generation moves on and the deadline re-arms.
        let later = t0 + Duration::from_secs(121);
        let generation = ledger.note_down(&root(), "vm1", HeldKey::Key(String::from("c")), later);
        assert_eq!(generation, 2);
        let sent: Rc<RefCell<Vec<HeldKey>>> = Rc::new(RefCell::new(Vec::new()));
        let send = {
            let sent = Rc::clone(&sent);
            move |entry: &super::HeldEntry| {
                sent.borrow_mut().push(entry.key.clone());
                ReleaseSendResult::Ok
            }
        };
        let mut send = send;
        let disposition = ledger.release_entry(&snapshot[0], later, &mut send);
        assert_eq!(disposition, ReleaseDisposition::Stale);
        assert!(sent.borrow().is_empty(), "a stale snapshot never sends");
        let record = ledger
            .record("vm1", &HeldKey::Key(String::from("c")))
            .expect("the new press survives the stale snapshot");
        assert_eq!(record.generation, 2);
        assert_eq!(record.deadline, later + Duration::from_secs(120));
    }

    #[test]
    fn refused_release_rearms_for_thirty_seconds() {
        let t0 = Instant::now();
        let mut ledger = HeldLedger::new();
        ledger.note_down(&root(), "vm1", HeldKey::Button(String::from("left")), t0);
        let expired_at = t0 + Duration::from_secs(120);
        let mut refused = |_entry: &super::HeldEntry| {
            ReleaseSendResult::Operational(String::from("QMP error: {\"error\":{}}"))
        };
        let swept = ledger.sweep_expired(expired_at, &mut refused);
        assert_eq!(swept.len(), 1);
        assert_eq!(swept[0].1, ReleaseDisposition::Rearmed);
        let record = ledger
            .record("vm1", &HeldKey::Button(String::from("left")))
            .expect("a refused release stays in the ledger");
        assert_eq!(record.generation, 1);
        assert_eq!(record.deadline, expired_at + Duration::from_secs(30));

        // Not before the re-armed deadline, and then it releases.
        let sent: Rc<RefCell<Vec<HeldKey>>> = Rc::new(RefCell::new(Vec::new()));
        let send = {
            let sent = Rc::clone(&sent);
            move |entry: &super::HeldEntry| {
                sent.borrow_mut().push(entry.key.clone());
                ReleaseSendResult::Ok
            }
        };
        let mut send = send;
        assert!(
            ledger
                .sweep_expired(expired_at + Duration::from_secs(29), &mut send)
                .is_empty()
        );
        let swept = ledger.sweep_expired(expired_at + Duration::from_secs(30), &mut send);
        assert_eq!(swept.len(), 1);
        assert_eq!(swept[0].1, ReleaseDisposition::Released);
    }

    #[test]
    fn unreachable_vm_forgets_the_record() {
        let t0 = Instant::now();
        let mut ledger = HeldLedger::new();
        ledger.note_down(&root(), "vm1", HeldKey::Key(String::from("esc")), t0);
        let mut unreachable = |_entry: &super::HeldEntry| {
            ReleaseSendResult::Unavailable(String::from("QMP read failed: connection refused"))
        };
        let swept = ledger.sweep_expired(t0 + Duration::from_secs(120), &mut unreachable);
        assert_eq!(swept.len(), 1);
        assert_eq!(swept[0].1, ReleaseDisposition::Forgotten);
        assert!(
            ledger
                .record("vm1", &HeldKey::Key(String::from("esc")))
                .is_none(),
            "an unreachable VM's entry is forgotten, not retried forever"
        );
    }

    #[test]
    fn snapshot_selected_honours_the_filter_and_drops_missing_keys() {
        let t0 = Instant::now();
        let mut ledger = HeldLedger::new();
        ledger.note_down(&root(), "vm1", HeldKey::Key(String::from("ctrl")), t0);
        ledger.note_down(&root(), "vm1", HeldKey::Key(String::from("c")), t0);
        ledger.note_down(&root(), "vm1", HeldKey::Button(String::from("left")), t0);
        ledger.note_down(&root(), "vm2", HeldKey::Key(String::from("ctrl")), t0);

        let all_vm1 = ledger.snapshot_selected("vm1", None);
        assert_eq!(all_vm1.len(), 3, "vm2's press is not in vm1's release");

        let only_c = ledger.snapshot_selected(
            "vm1",
            Some(&[
                HeldKey::Key(String::from("c")),
                HeldKey::Key(String::from("x")),
            ]),
        );
        assert_eq!(
            only_c
                .iter()
                .map(|entry| entry.key.clone())
                .collect::<Vec<_>>(),
            vec![HeldKey::Key(String::from("c"))],
            "listed-but-not-held keys are absent, held ones keep caller order"
        );

        let nothing = ledger.snapshot_selected("vm1", Some(&[]));
        assert!(
            nothing.is_empty(),
            "an explicit empty selection selects nothing"
        );
    }

    #[test]
    fn key_event_command_shape_round_trips_parse_key_chord() {
        for (chord, keymap) in [
            ("esc", KeymapConfig::raw()),
            ("ctrl+c", KeymapConfig::raw()),
            ("cmd+space", KeymapConfig::raw()),
            ("ctrl+alt+delete", KeymapConfig::macos()),
        ] {
            let qcodes = crate::qmp::parse_key_chord(chord, &keymap)
                .unwrap_or_else(|error| panic!("{chord} parses: {error}"));
            for qcode in &qcodes {
                for down in [true, false] {
                    assert_eq!(
                        key_event_command(qcode, down),
                        json!({
                            "execute": "input-send-event",
                            "arguments": { "events": [
                                { "type": "key", "data": { "down": down, "key": { "type": "qcode", "data": qcode } } },
                            ] },
                        }),
                        "{chord} -> {qcode} down={down}"
                    );
                }
            }
        }
        assert!(
            crate::qmp::parse_key_chord("ctrl++c", &KeymapConfig::raw()).is_err(),
            "an unusable chord is rejected before any key event is built"
        );
    }

    #[test]
    fn button_command_covers_all_three_buttons_and_validates() {
        for button in ["left", "right", "middle"] {
            for down in [true, false] {
                assert_eq!(
                    button_command(button, down).expect("a real button"),
                    json!({
                        "execute": "input-send-event",
                        "arguments": { "events": [
                            { "type": "btn", "data": { "button": button, "down": down } },
                        ] },
                    }),
                    "{button} down={down}"
                );
            }
        }
        // Case and surrounding space normalize to the canonical name.
        assert_eq!(
            button_command(" Right ", true).expect("normalized"),
            json!({
                "execute": "input-send-event",
                "arguments": { "events": [
                    { "type": "btn", "data": { "button": "right", "down": true } },
                ] },
            })
        );
        for bogus in ["", "fourth", "middle-button", "scroll", "left1"] {
            assert!(
                button_command(bogus, true).is_err(),
                "{bogus:?} must be rejected"
            );
        }
    }

    /// End to end over a fake QMP peer: `key_down_outcome` records the
    /// press in the process-global held ledger and sends the down
    /// event, `release_outcome` sends the matching up event and drops
    /// the record, and a second `release` is a no-op (nothing held,
    /// nothing sent). The VM name is unique to this test so the
    /// global ledger cannot collide with parallel tests; the QMP
    /// session lock serializes against the other fake-QMP tests.
    #[test]
    fn held_key_down_and_release_reach_the_fake_qmp_socket() {
        use super::{key_down_outcome, release_outcome};
        use crate::cli_cmd::Flags;

        let _session_lock = crate::qmp::lock_for_test();

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::write(
            root.join("settings.toml"),
            "schema_version = 1\nchannel = \"master\"\nbridge_port = 8080\nqmp_port = 4444\n",
        )
        .expect("settings");
        let vm = "held-fake-vm";
        let socket = crate::actions::ctl::qmp_socket_path(root, vm);
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent).expect("socket dir");
        }
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("fake qmp listener");
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server_stop = stop.clone();
        let server = std::thread::spawn(move || {
            crate::qmp::serve_fake_qmp_listener(listener, &server_stop, |request, _captured| {
                if request["execute"] == "input-send-event" {
                    crate::qmp::FakeAction::Reply(serde_json::json!({ "return": {} }))
                } else {
                    crate::qmp::FakeAction::AutoReply
                }
            })
        });

        // Press and hold `c`: down event on the wire, record in the ledger.
        let outcome = key_down_outcome(root, vm, &[String::from("c")], &Flags::default());
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["keys_down"], json!(["c"]));
        assert_eq!(
            lock_held_ledger()
                .record(vm, &HeldKey::Key(String::from("c")))
                .map(|record| record.generation),
            Some(1),
            "the press is recorded before/with its down event"
        );

        // Release everything held for the VM: the up event goes out
        // and the record leaves the ledger.
        let outcome = release_outcome(root, vm, &[], &Flags::default());
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["released"], 1, "{}", outcome.data);
        assert_eq!(outcome.data["keys"], json!(["c"]));
        assert!(
            lock_held_ledger()
                .record(vm, &HeldKey::Key(String::from("c")))
                .is_none(),
            "released entry leaves the ledger"
        );

        // A second release finds nothing held and sends nothing.
        let outcome = release_outcome(root, vm, &[], &Flags::default());
        assert_eq!(outcome.code, 0, "{}", outcome.human);
        assert_eq!(outcome.data["released"], 0, "{}", outcome.data);

        crate::qmp::invalidate_qmp_session();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        crate::qmp::wake_fake_qmp_listener(&socket).expect("wake fake qmp listener");
        let (all_requests, _connections) = server.join().expect("fake qmp server");
        let _ = std::fs::remove_file(&socket);

        let events: Vec<serde_json::Value> = all_requests
            .into_iter()
            .filter(|request| request["execute"] == "input-send-event")
            .collect();
        assert_eq!(
            events.len(),
            2,
            "exactly the down and the up event reached the socket (the repeat release sent nothing): {events:?}"
        );
        for (request, down) in events.iter().zip([true, false]) {
            assert_eq!(
                request["arguments"]["events"],
                json!([
                    { "type": "key", "data": { "down": down, "key": { "type": "qcode", "data": "c" } } },
                ]),
                "down={down} frame for c"
            );
        }
    }
}

#[cfg(test)]
mod queued_paste_tests {
    use super::{PastePoll, parse_paste_poll_body, wait_queued_paste};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    /// Scripted `paste-pending` answers.
    type PendingScript = VecDeque<Result<PastePoll, String>>;

    /// Scripted `paste-pending` answers plus call logs for the claim
    /// and press effects. `presses` records `(seq, token)` pairs the
    /// wait loop asked to press under.
    struct FakeBridge {
        script: Rc<RefCell<PendingScript>>,
        fetches: Rc<RefCell<usize>>,
        claims: Rc<RefCell<Vec<(u64, String)>>>,
        presses: Rc<RefCell<Vec<(u64, String)>>>,
    }

    impl FakeBridge {
        fn new(script: Vec<Result<PastePoll, String>>) -> Self {
            Self {
                script: Rc::new(RefCell::new(script.into())),
                fetches: Rc::new(RefCell::new(0)),
                claims: Rc::new(RefCell::new(Vec::new())),
                presses: Rc::new(RefCell::new(Vec::new())),
            }
        }

        fn fetch_count(&self) -> usize {
            *self.fetches.borrow()
        }

        fn presses(&self) -> Vec<(u64, String)> {
            self.presses.borrow().clone()
        }
    }

    /// Runs the wait loop against `bridge` with a 1 ms poll interval and
    /// a generous deadline (success paths exit on script logic, long
    /// before it). The claim answer is fixed per test.
    fn run_wait(
        bridge: &FakeBridge,
        claim_answer: Result<bool, String>,
        press_outcome: Result<(), String>,
    ) -> Result<(), String> {
        let script = Rc::clone(&bridge.script);
        let fetches = Rc::clone(&bridge.fetches);
        let mut fetch_pending = move || -> Result<PastePoll, String> {
            *fetches.borrow_mut() += 1;
            script
                .borrow_mut()
                .pop_front()
                .expect("fetch script exhausted: wait loop polled past the script")
        };
        let claims = Rc::clone(&bridge.claims);
        let claim_answer = claim_answer.clone();
        let mut try_claim = move |seq: u64, claim_token: &str| {
            claims.borrow_mut().push((seq, claim_token.to_owned()));
            claim_answer.clone()
        };
        let presses = Rc::clone(&bridge.presses);
        let mut press_and_confirm = move |seq: u64, claim_token: &str| {
            presses.borrow_mut().push((seq, claim_token.to_owned()));
            press_outcome.clone()
        };
        wait_queued_paste(
            Instant::now() + Duration::from_secs(30),
            Duration::from_millis(1),
            &mut fetch_pending,
            &mut try_claim,
            &mut press_and_confirm,
        )
    }

    #[test]
    fn other_presser_done_is_success() {
        // Pending appears, our claim is refused (409: the GUI tick holds
        // it), then the pending clears: the GUI pressed and confirmed.
        // The extra scripted seq after the two empty polls proves the
        // loop exited on the second empty poll instead of polling on.
        let bridge = FakeBridge::new(vec![
            Ok(PastePoll::Pending(7)),
            Ok(PastePoll::Pending(7)),
            Ok(PastePoll::Empty),
            Ok(PastePoll::Empty),
            Ok(PastePoll::Pending(9)),
        ]);
        let outcome = run_wait(&bridge, Ok(false), Ok(()));
        assert_eq!(outcome, Ok(()));
        assert_eq!(bridge.fetch_count(), 4);
        assert!(bridge.presses().is_empty(), "we never pressed");
    }

    #[test]
    fn single_empty_poll_does_not_finish() {
        // One empty poll between sightings (agent re-staging) must not
        // be mistaken for the other presser's done.
        let bridge = FakeBridge::new(vec![
            Ok(PastePoll::Pending(7)),
            Ok(PastePoll::Empty),
            Ok(PastePoll::Pending(7)),
            Ok(PastePoll::Empty),
            Ok(PastePoll::Empty),
        ]);
        let outcome = run_wait(&bridge, Ok(false), Ok(()));
        assert_eq!(outcome, Ok(()));
        assert_eq!(bridge.fetch_count(), 5);
        assert!(bridge.presses().is_empty(), "we never pressed");
    }

    #[test]
    fn transport_error_does_not_count_as_empty() {
        // Failed reads between empty polls neither finish the wait nor
        // reset the streak: only genuine empty answers count.
        let bridge = FakeBridge::new(vec![
            Ok(PastePoll::Pending(7)),
            Err(String::from("connection reset")),
            Ok(PastePoll::Empty),
            Err(String::from("connection reset")),
            Ok(PastePoll::Empty),
        ]);
        let outcome = run_wait(&bridge, Ok(false), Ok(()));
        assert_eq!(outcome, Ok(()));
        assert_eq!(bridge.fetch_count(), 5);
        assert!(bridge.presses().is_empty(), "we never pressed");
    }

    #[test]
    fn pending_never_appears_times_out() {
        // The agent never stages: the deadline error stands, and we
        // never claim or press anything.
        let bridge = FakeBridge::new(Vec::new());
        let fetches = Rc::clone(&bridge.fetches);
        let mut fetch_pending = move || -> Result<PastePoll, String> {
            *fetches.borrow_mut() += 1;
            Ok(PastePoll::Empty)
        };
        let claims = Rc::clone(&bridge.claims);
        let mut try_claim = |seq: u64, claim_token: &str| {
            claims.borrow_mut().push((seq, claim_token.to_owned()));
            Ok(true)
        };
        let presses = Rc::clone(&bridge.presses);
        let mut press_and_confirm = |seq: u64, claim_token: &str| {
            presses.borrow_mut().push((seq, claim_token.to_owned()));
            Ok(())
        };
        let outcome = wait_queued_paste(
            Instant::now() + Duration::from_millis(250),
            Duration::from_millis(20),
            &mut fetch_pending,
            &mut try_claim,
            &mut press_and_confirm,
        );
        let error = outcome.expect_err("a paste that never stages must time out");
        assert!(error.contains("timed out"), "unexpected error: {error}");
        assert!(bridge.claims.borrow().is_empty(), "never claimed");
        assert!(bridge.presses().is_empty(), "never pressed");
    }

    #[test]
    fn our_claim_presses_once_under_our_token() {
        let bridge = FakeBridge::new(vec![Ok(PastePoll::Pending(3))]);
        let outcome = run_wait(&bridge, Ok(true), Ok(()));
        assert_eq!(outcome, Ok(()));
        let presses = bridge.presses();
        assert_eq!(presses.len(), 1, "pressed exactly once");
        let (seq, token) = &presses[0];
        assert_eq!(*seq, 3);
        assert!(!token.is_empty(), "press carries the claim token");
        assert_eq!(
            bridge.claims.borrow().clone(),
            presses,
            "claim and press share the token"
        );
    }

    #[test]
    fn press_failure_propagates() {
        let bridge = FakeBridge::new(vec![Ok(PastePoll::Pending(5))]);
        let outcome = run_wait(&bridge, Ok(true), Err(String::from("QMP error: boom")));
        assert_eq!(outcome, Err(String::from("QMP error: boom")));
        assert_eq!(bridge.presses().len(), 1);
    }

    #[test]
    fn done_marker_without_saw_pending_is_success() {
        // The regression this seam exists for: the GUI tick claimed,
        // pressed and confirmed the whole paste between two of this
        // waiter's polls, so pending was never seen (`saw_pending`
        // stays false). The bridge's `done:<seq>` marker is the only
        // evidence, and it must succeed at once — claim answer is
        // agreeable (`Ok(true)`) on purpose: the loop must not even
        // claim, let alone press.
        let bridge = FakeBridge::new(vec![Ok(PastePoll::Done(7)), Ok(PastePoll::Pending(9))]);
        let outcome = run_wait(&bridge, Ok(true), Ok(()));
        assert_eq!(outcome, Ok(()));
        assert_eq!(bridge.fetch_count(), 1, "exited on the first poll");
        assert!(bridge.claims.borrow().is_empty(), "never claimed");
        assert!(bridge.presses().is_empty(), "we never pressed");
    }

    #[test]
    fn pending_then_done_marker_is_success() {
        // Pending seen, our claim refused (409), then the completion
        // marker instead of two empty polls: success on the marker
        // itself, without waiting out the empty streak.
        let bridge = FakeBridge::new(vec![
            Ok(PastePoll::Pending(7)),
            Ok(PastePoll::Done(7)),
            Ok(PastePoll::Pending(9)),
        ]);
        let outcome = run_wait(&bridge, Ok(false), Ok(()));
        assert_eq!(outcome, Ok(()));
        assert_eq!(bridge.fetch_count(), 2);
        assert!(bridge.presses().is_empty(), "we never pressed");
    }

    #[test]
    fn pending_body_parses_all_three_shapes() {
        assert_eq!(parse_paste_poll_body(""), Ok(PastePoll::Empty));
        assert_eq!(parse_paste_poll_body("  \n"), Ok(PastePoll::Empty));
        assert_eq!(parse_paste_poll_body("7"), Ok(PastePoll::Pending(7)));
        assert_eq!(parse_paste_poll_body("done:7"), Ok(PastePoll::Done(7)));
        assert_eq!(parse_paste_poll_body(" done:42 "), Ok(PastePoll::Done(42)));
        // Malformed bodies are failed reads, never a cleared paste.
        for body in ["done:", "done:x", "done:0", "garbage", "7x"] {
            assert!(
                parse_paste_poll_body(body).is_err(),
                "{body:?} must not parse as a poll answer"
            );
        }
    }
}
