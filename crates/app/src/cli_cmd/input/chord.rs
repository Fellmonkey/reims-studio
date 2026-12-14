use std::path::Path;
use std::time::Instant;

use serde_json::json;

use reims_core::prelude::KeymapConfig;

use super::super::{CmdOutcome, Flags};
use super::held::{
    HeldKey, ReleaseDisposition, lock_held_ledger, note_down_held, note_up_held, send_up_for_entry,
};
use super::pointer::{button_command, key_event_command, move_command, validate_button};
use super::qmp::{qmp_send, resolve_keymap};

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

pub(crate) fn key_down_outcome(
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

pub(crate) fn key_up_outcome(root: &Path, vm: &str, args: &[String], flags: &Flags) -> CmdOutcome {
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

pub(crate) fn button_down_outcome(root: &Path, vm: &str, args: &[String]) -> CmdOutcome {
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

pub(crate) fn button_up_outcome(root: &Path, vm: &str, args: &[String]) -> CmdOutcome {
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

pub(crate) fn release_outcome(root: &Path, vm: &str, args: &[String], flags: &Flags) -> CmdOutcome {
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
