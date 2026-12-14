use std::path::Path;

use serde_json::json;

use reims_core::prelude::KeymapConfig;

use super::super::{CmdOutcome, settings};
use super::qmp::{key_chord_command, qmp_send, qmp_send_many, type_commands};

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
pub(super) enum PastePoll {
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
pub(super) fn parse_paste_poll_body(body: &str) -> Result<PastePoll, String> {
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
pub(super) fn wait_queued_paste<F, C, P>(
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

pub(crate) fn type_outcome(root: &Path, vm: &str, args: &[String]) -> CmdOutcome {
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
