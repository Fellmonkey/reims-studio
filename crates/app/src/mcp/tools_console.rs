//! The console-driving tools: key/pointer/drag/hold/release and
//! `type_secret`, plus the coordinate-scaling helpers they share.

use serde_json::{Map, Value, json};

use crate::cli_cmd::Flags;

use super::args::{
    check_allowed, optional_keymap, optional_reference, optional_u64, optional_vm, required_string,
    required_u64,
};
use super::executor::{Executor, validate_secret_setting};
use super::{
    TABLET_MAX, TYPE_MAX_BYTES, TYPE_MAX_RUNES, outcome_to_tool_result, tool_error_result,
};

/// Scales one coordinate from reference pixels into tablet units:
/// `value * 32767 / reference`, clamped to `0..=32767`. A zero
/// reference (rejected by argument validation before this is called
/// with client data) degrades to a plain clamp so the pure function
/// stays total.
pub(crate) fn scale_coord(value: u64, reference: u64) -> u64 {
    if reference == 0 {
        return value.min(TABLET_MAX);
    }
    let scaled = (u128::from(value) * u128::from(TABLET_MAX)) / u128::from(reference);
    u64::try_from(scaled.min(u128::from(TABLET_MAX))).unwrap_or(TABLET_MAX)
}

/// Resolves one pointer coordinate: scaled (and clamped) when a
/// reference size is given, else required to already be a tablet unit.
fn resolve_coord(value: u64, reference: Option<u64>, field: &str) -> Result<u64, String> {
    match reference {
        Some(reference) => Ok(scale_coord(value, reference)),
        None if value <= TABLET_MAX => Ok(value),
        None => Err(format!(
            "{field} must be in 0..={TABLET_MAX} (tablet units), or pass ref_width/ref_height to scale from pixels"
        )),
    }
}

pub(crate) fn key_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["chord", "keymap", "vm"])?;
    let chord = required_string(arguments, "chord")?;
    if chord.trim().is_empty() {
        return Err(String::from("chord must not be empty"));
    }
    let flags = Flags {
        vm: optional_vm(arguments)?,
        options: crate::cli_cmd::CommandOptions::Keymap {
            keymap: optional_keymap(arguments)?,
            // `optional_keymap` rejects anything but `raw`/`mac` up front.
            invalid: false,
        },
        ..Flags::default()
    };
    outcome_to_tool_result(exec.execute(&["key"], vec![chord], &flags))
}

pub(crate) fn type_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["text", "vm"])?;
    let text = required_string(arguments, "text")?;
    let runes = text.chars().count();
    if runes == 0 || runes > TYPE_MAX_RUNES || text.len() > TYPE_MAX_BYTES {
        return Err(format!(
            "text must be 1..={TYPE_MAX_RUNES} characters and at most {TYPE_MAX_BYTES} bytes"
        ));
    }
    let flags = Flags {
        vm: optional_vm(arguments)?,
        ..Flags::default()
    };
    outcome_to_tool_result(exec.execute(&["type"], vec![text], &flags))
}

pub(crate) fn pointer_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
    click: bool,
) -> Result<Value, String> {
    let name = if click { "click" } else { "mouse" };
    check_allowed(arguments, &["x", "y", "ref_width", "ref_height", "vm"])?;
    let (x, y) = pointer_coordinates(arguments)?;
    let flags = Flags {
        vm: optional_vm(arguments)?,
        ..Flags::default()
    };
    outcome_to_tool_result(exec.execute(&[name], vec![x.to_string(), y.to_string()], &flags))
}

pub(crate) fn drag_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(
        arguments,
        &["x1", "y1", "x2", "y2", "ref_width", "ref_height", "vm"],
    )?;
    let ref_width = optional_reference(arguments, "ref_width")?;
    let ref_height = optional_reference(arguments, "ref_height")?;
    let x1 = resolve_coord(required_u64(arguments, "x1")?, ref_width, "x1")?;
    let y1 = resolve_coord(required_u64(arguments, "y1")?, ref_height, "y1")?;
    let x2 = resolve_coord(required_u64(arguments, "x2")?, ref_width, "x2")?;
    let y2 = resolve_coord(required_u64(arguments, "y2")?, ref_height, "y2")?;
    let flags = Flags {
        vm: optional_vm(arguments)?,
        ..Flags::default()
    };
    outcome_to_tool_result(exec.execute(
        &["drag"],
        vec![
            x1.to_string(),
            y1.to_string(),
            x2.to_string(),
            y2.to_string(),
        ],
        &flags,
    ))
}

/// `key_down`/`key_up`: one chord in, one internal execute arm out.
/// Chord validation (and the failure that becomes -32602) happens in
/// the executing process through the same per-VM keymap resolution as
/// the `key` tool — the ledger there is what makes the hold work.
pub(crate) fn key_held_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
    down: bool,
) -> Result<Value, String> {
    check_allowed(arguments, &["chord", "vm"])?;
    let chord = required_string(arguments, "chord")?;
    if chord.trim().is_empty() {
        return Err(String::from("chord must not be empty"));
    }
    let flags = Flags {
        vm: optional_vm(arguments)?,
        ..Flags::default()
    };
    let path = if down {
        &["key-down"][..]
    } else {
        &["key-up"][..]
    };
    outcome_to_tool_result(exec.execute(path, vec![chord], &flags))
}

/// Validates one advertised pointer-button name (exact enum spelling,
/// like the other MCP enums).
fn validate_button_name(button: &str) -> Result<(), String> {
    match button {
        "left" | "right" | "middle" => Ok(()),
        _ => Err(format!(
            "button must be left, right or middle, got {button:?}"
        )),
    }
}

fn required_button(arguments: &Map<String, Value>) -> Result<String, String> {
    let button = required_string(arguments, "button")?;
    validate_button_name(&button)?;
    Ok(button)
}

/// `button_down`: press and hold one button, moving to (x, y) first
/// when coordinates are given. The coordinates resolve exactly like
/// `click` (tablet units, or scaled reference pixels) and travel as
/// trailing args; the executing process moves, records the hold, then
/// presses as its own command.
pub(crate) fn button_down_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(
        arguments,
        &["button", "x", "y", "ref_width", "ref_height", "vm"],
    )?;
    let button = required_button(arguments)?;
    let ref_width = optional_reference(arguments, "ref_width")?;
    let ref_height = optional_reference(arguments, "ref_height")?;
    let mut args = vec![button];
    match (optional_u64(arguments, "x")?, optional_u64(arguments, "y")?) {
        (None, None) => {}
        (Some(x), Some(y)) => {
            args.push(resolve_coord(x, ref_width, "x")?.to_string());
            args.push(resolve_coord(y, ref_height, "y")?.to_string());
        }
        _ => return Err(String::from("x and y must be given together")),
    }
    let flags = Flags {
        vm: optional_vm(arguments)?,
        ..Flags::default()
    };
    outcome_to_tool_result(exec.execute(&["button-down"], args, &flags))
}

/// `button_up`: release one button held by `button_down`.
pub(crate) fn button_up_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["button", "vm"])?;
    let button = required_button(arguments)?;
    let flags = Flags {
        vm: optional_vm(arguments)?,
        ..Flags::default()
    };
    outcome_to_tool_result(exec.execute(&["button-up"], vec![button], &flags))
}

/// One optional string-array argument (`release` keys/buttons):
/// absent/null is `None`; a present array must hold only strings.
fn optional_string_array(
    arguments: &Map<String, Value>,
    field: &str,
) -> Result<Option<Vec<String>>, String> {
    match arguments.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(ToOwned::to_owned)
                    .ok_or_else(|| format!("{field} entries must be strings"))
            })
            .collect::<Result<Vec<String>, String>>()
            .map(Some),
        Some(_) => Err(format!("{field} must be an array of strings")),
    }
}

/// `release`: release held inputs for one VM through the internal
/// arm. Omitted `keys`/`buttons` mean "everything held of that kind";
/// a present (even empty) array means "only these" — encoded with a
/// bare `keys:`/`buttons:` marker token so an empty array can never
/// widen into release-everything in the executing process.
pub(crate) fn release_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["keys", "buttons", "vm"])?;
    let keys = optional_string_array(arguments, "keys")?;
    let buttons = optional_string_array(arguments, "buttons")?;
    let mut args: Vec<String> = Vec::new();
    if let Some(keys) = &keys {
        if keys.iter().any(|chord| chord.trim().is_empty()) {
            return Err(String::from("keys entries must not be empty"));
        }
        args.push(String::from("keys:"));
        args.extend(keys.iter().map(|chord| format!("key:{chord}")));
    }
    if let Some(buttons) = &buttons {
        for button in buttons {
            validate_button_name(button)?;
        }
        args.push(String::from("buttons:"));
        args.extend(buttons.iter().map(|button| format!("button:{button}")));
    }
    let flags = Flags {
        vm: optional_vm(arguments)?,
        ..Flags::default()
    };
    outcome_to_tool_result(exec.execute(&["release"], args, &flags))
}

/// `type_secret`: type the secret configured for `setting` into the
/// guest. The secret comes from [`Executor::secret`] (the server
/// process environment in production) — never from the tool arguments
/// (the schema has no text field and `additionalProperties: false`
/// refuses one) — and is handed only to the internal `type` execute.
/// Everything that comes back is rebuilt here: success reports just
/// `chars_sent` + `vm`, and any failure collapses to a generic
/// message, because the underlying type outcome's error text can
/// contain the very character that has no key.
pub(crate) fn type_secret_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["setting", "vm"])?;
    let setting = required_string(arguments, "setting")?;
    validate_secret_setting(&setting)?;
    let vm_option = optional_vm(arguments)?;
    let vm = vm_option
        .clone()
        .unwrap_or_else(|| String::from(reims_engine_mgr::DEFAULT_VM));
    let Some(secret) = exec.secret(&setting).filter(|secret| !secret.is_empty()) else {
        return Ok(tool_error_result(
            &format!("secret_missing: no secret configured for setting {setting}"),
            json!({
                "error": "secret_missing",
                "setting": setting,
                "vm": vm,
                "chars_sent": 0,
            }),
        ));
    };
    let runes = secret.chars().count();
    if runes > TYPE_MAX_RUNES || secret.len() > TYPE_MAX_BYTES {
        return Ok(tool_error_result(
            &format!(
                "secret for setting {setting} exceeds the {TYPE_MAX_RUNES}-character / {TYPE_MAX_BYTES}-byte typing limit"
            ),
            json!({
                "error": "secret_too_long",
                "setting": setting,
                "vm": vm,
                "chars_sent": 0,
            }),
        ));
    }
    let flags = Flags {
        vm: vm_option,
        ..Flags::default()
    };
    let outcome = exec.execute(&["type"], vec![secret], &flags);
    match outcome.code {
        0 => Ok(json!({
            "content": [{
                "type": "text",
                "text": format!("Typed {runes} character(s)."),
            }],
            "structuredContent": { "chars_sent": runes, "vm": vm },
            "isError": false,
        })),
        _ => Ok(tool_error_result(
            &format!("failed to type secret for setting {setting}"),
            json!({
                "error": "type_secret_failed",
                "setting": setting,
                "vm": vm,
                "chars_sent": 0,
            }),
        )),
    }
}

/// Reads and resolves the `(x, y)` coordinate pair shared by click and
/// mouse.
fn pointer_coordinates(arguments: &Map<String, Value>) -> Result<(u64, u64), String> {
    let ref_width = optional_reference(arguments, "ref_width")?;
    let ref_height = optional_reference(arguments, "ref_height")?;
    let x = resolve_coord(required_u64(arguments, "x")?, ref_width, "x")?;
    let y = resolve_coord(required_u64(arguments, "y")?, ref_height, "y")?;
    Ok((x, y))
}
