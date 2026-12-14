//! Shared tool-argument readers and validators (strict JSON
//! types, safe VM names, advertised-key checks), plus the raw
//! `qmp` passthrough tool.

use serde_json::{Map, Value};

use reims_core::contracts::is_safe_name;
use reims_core::prelude::KeymapConfig;

use crate::cli_cmd::Flags;

use super::executor::Executor;
use super::outcome_to_tool_result;

/// Raw QMP passthrough: `command` must be an object whose `execute`
/// is a non-empty string; it is serialized verbatim for the `qmp`
/// CLI command (which parses it back). Audit logging (in
/// [`super::audit_log`]) sees only the execute name, never the arguments.
pub(crate) fn qmp_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["command", "vm"])?;
    let Some(command) = arguments.get("command") else {
        return Err(String::from("command is required and must be an object"));
    };
    let Some(execute) = command.get("execute").and_then(Value::as_str) else {
        return Err(String::from(
            "command must be an object with a string execute field",
        ));
    };
    if execute.trim().is_empty() {
        return Err(String::from("command.execute must not be empty"));
    }
    if !command.is_object() {
        return Err(String::from("command must be an object"));
    }
    let flags = Flags {
        vm: optional_vm(arguments)?,
        ..Flags::default()
    };
    let raw = serde_json::to_string(command).map_err(|error| format!("command: {error}"))?;
    outcome_to_tool_result(exec.execute(&["qmp"], vec![raw], &flags))
}

/// The optional `vm` after validation (safe name), defaulting to the
/// default VM.
pub(crate) fn defaulted_vm(arguments: &Map<String, Value>) -> Result<String, String> {
    Ok(optional_vm(arguments)?.unwrap_or_else(|| String::from(reims_engine_mgr::DEFAULT_VM)))
}

/// Every argument key must be one the tool advertises; anything else
/// is a -32602 (the schemas say `additionalProperties: false`).
pub(crate) fn check_allowed(
    arguments: &Map<String, Value>,
    allowed: &[&str],
) -> Result<(), String> {
    for key in arguments.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown argument: {key}"));
        }
    }
    Ok(())
}

/// The optional `vm`: absent/null is `None`; a string must be a safe
/// single path component ([`is_safe_name`]); anything else is -32602.
pub(crate) fn optional_vm(arguments: &Map<String, Value>) -> Result<Option<String>, String> {
    match arguments.get("vm") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let Some(vm) = value.as_str() else {
                return Err(String::from("vm must be a string"));
            };
            if is_safe_name(vm) {
                Ok(Some(vm.to_owned()))
            } else {
                Err(format!(
                    "vm must be a safe single path component (a VM folder name), got {vm:?}"
                ))
            }
        }
    }
}

pub(crate) fn required_string(
    arguments: &Map<String, Value>,
    field: &str,
) -> Result<String, String> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| format!("{field} is required and must be a string"))
}

/// Strict non-negative-integer reading: JSON floats (including `1.5`
/// and `1.0`), negatives and non-numbers are all rejected, which is
/// what `Value::as_u64` naturally does.
pub(crate) fn required_u64(arguments: &Map<String, Value>, field: &str) -> Result<u64, String> {
    arguments
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{field} is required and must be a non-negative integer"))
}

pub(crate) fn optional_u64(
    arguments: &Map<String, Value>,
    field: &str,
) -> Result<Option<u64>, String> {
    match arguments.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("{field} must be a non-negative integer")),
    }
}

/// An optional `ref_width`/`ref_height`: a positive integer when
/// present (zero would divide by nothing when scaling).
pub(crate) fn optional_reference(
    arguments: &Map<String, Value>,
    field: &str,
) -> Result<Option<u64>, String> {
    match optional_u64(arguments, field)? {
        None => Ok(None),
        Some(0) => Err(format!("{field} must be a positive integer")),
        Some(reference) => Ok(Some(reference)),
    }
}

/// The optional boolean: absent/null is `None`; only a real JSON
/// boolean is accepted (a string `"true"` is -32602, matching the
/// strict integer readers).
pub(crate) fn optional_bool(
    arguments: &Map<String, Value>,
    field: &str,
) -> Result<Option<bool>, String> {
    match arguments.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(format!("{field} must be a boolean")),
    }
}

pub(crate) fn optional_keymap(
    arguments: &Map<String, Value>,
) -> Result<Option<KeymapConfig>, String> {
    match arguments.get("keymap") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let Some(name) = value.as_str() else {
                return Err(String::from("keymap must be a string: raw or mac"));
            };
            KeymapConfig::from_preset_name(name)
                .map(Some)
                .map_err(|_| format!("keymap must be raw or mac, got {name:?}"))
        }
    }
}
