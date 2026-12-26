use std::path::Path;

use serde_json::{Value, json};

use super::super::{CmdOutcome, settings};
use super::qmp::qmp_send;

/// Builds the `input-send-event` command for an absolute move. Coordinates
/// are QEMU tablet device units (0..=32767, not screen pixels) and pass
/// through untouched.
pub(super) fn move_command(x: u64, y: u64) -> Value {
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
pub(super) fn validate_button(button: &str) -> Result<String, String> {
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
pub(super) fn button_event_value(button: &str, down: bool) -> Value {
    json!({
        "execute": "input-send-event",
        "arguments": { "events": [
            { "type": "btn", "data": { "button": button, "down": down } },
        ] },
    })
}

/// Builds the `input-send-event` command for one button press/release.
pub(super) fn button_command(button: &str, down: bool) -> Result<Value, String> {
    Ok(button_event_value(&validate_button(button)?, down))
}

/// Builds the left-button press/release command the click/drag paths use.
fn left_button_command(down: bool) -> Value {
    button_event_value("left", down)
}

/// Move first, then press/release as their own commands: the USB tablet
/// polls its state, so a press/release bundled with the move in one command
/// can come and go between polls and the guest never sees the click.
/// Shared with the bridge's frontmost paste press (`bridge::typing::click_at`).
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
pub(crate) fn drag_commands(x1: u64, y1: u64, x2: u64, y2: u64) -> Vec<Value> {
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

pub(crate) fn pointer_outcome(root: &Path, vm: &str, args: &[String], click: bool) -> CmdOutcome {
    let name = if click { "click" } else { "mouse" };
    let (Some(x), Some(y)) = (args.first(), args.get(1)) else {
        return CmdOutcome::usage(format!(
            "{name} requires coordinates: {name} <x> <y> (QEMU tablet units, 0..32767)"
        ));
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
pub(crate) fn drag_outcome(root: &Path, vm: &str, args: &[String]) -> CmdOutcome {
    let coords: Option<[u64; 4]> = (args.len() == 4)
        .then(|| {
            let values: Option<Vec<u64>> = args.iter().map(|arg| arg.parse().ok()).collect();
            values.and_then(|values| <[u64; 4]>::try_from(values).ok())
        })
        .flatten();
    let Some([x1, y1, x2, y2]) = coords else {
        return CmdOutcome::usage(
            "drag requires coordinates: drag <x1> <y1> <x2> <y2> (QEMU tablet units, 0..32767)",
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
pub(crate) fn key_event_command(qcode: &str, down: bool) -> Value {
    json!({
        "execute": "input-send-event",
        "arguments": { "events": [
            { "type": "key", "data": { "down": down, "key": { "type": "qcode", "data": qcode } } },
        ] },
    })
}
