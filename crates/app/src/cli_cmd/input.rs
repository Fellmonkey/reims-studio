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
        qmp_send(root, &chord)?;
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
/// Shared with the bridge's host-drop pre-click (`bridge::typing::click_at`).
pub(crate) fn pointer_commands(x: u64, y: u64, click: bool) -> Vec<Value> {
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
