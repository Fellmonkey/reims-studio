//! The CoW session-clone tools: the `.reims-mcp-session.json`
//! marker types and IO, plus `session_clone`/`session_delete`.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use reims_core::contracts::is_safe_name;

use crate::cli_cmd::Flags;

use super::args::{check_allowed, defaulted_vm, required_string};
use super::executor::Executor;
use super::{tool_error_result, tool_result};

/// File name of the MCP session marker inside a clone's VM folder
/// (`vms/<clone>/.reims-mcp-session.json`). Written by the MCP layer
/// after a successful `session_clone`; it — never the clone's name —
/// is the authority for whether `session_delete` may delete the VM.
pub(crate) const SESSION_MARKER_FILE: &str = ".reims-mcp-session.json";

/// The contents of one [`SESSION_MARKER_FILE`]: which VM the session
/// clone was cloned from, and when the MCP layer created it (UTC,
/// ISO-8601 `YYYY-MM-DDTHH:MM:SSZ`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SessionMarker {
    pub(crate) source_vm: String,
    pub(crate) created_at: String,
}

/// The outcome of consulting one VM folder's session marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SessionMarkerCheck {
    /// A marker exists, parses, and names a safe `source_vm`.
    Valid(SessionMarker),
    /// No marker file in the VM folder.
    Missing,
    /// A marker file exists but is unusable (unreadable, malformed
    /// JSON, or no safe `source_vm`): the VM is not treated as an MCP
    /// session clone, so `session_delete` refuses without deleting.
    Invalid(String),
}

/// The marker path for `vm` under the portable `root`.
pub(crate) fn session_marker_path(root: &Path, vm: &str) -> PathBuf {
    reims_engine_mgr::vm_dir(root, vm).join(SESSION_MARKER_FILE)
}

/// The current UTC time as an ISO-8601 `YYYY-MM-DDTHH:MM:SSZ` label,
/// from the same Unix-label formatting the suspend metadata uses.
fn now_iso8601_z() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        });
    crate::suspend::format_unix_label(seconds).replace(' ', "T") + "Z"
}

/// Writes the session marker for `clone` (cloned from `source`) into
/// the clone folder. The folder must already exist — the real clone
/// created and registered it before this runs.
///
/// # Errors
///
/// Returns a message when the marker cannot be serialized or written.
pub(crate) fn write_session_marker(root: &Path, clone: &str, source: &str) -> Result<(), String> {
    let marker = SessionMarker {
        source_vm: source.to_owned(),
        created_at: now_iso8601_z(),
    };
    let raw = serde_json::to_string_pretty(&marker).map_err(|error| error.to_string())?;
    let path = session_marker_path(root, clone);
    std::fs::write(&path, raw)
        .map_err(|error| format!("cannot write session marker {}: {error}", path.display()))
}

/// Reads and validates the session marker of `vm` under `root`. A
/// valid marker parses as JSON with a non-empty, safe `source_vm`;
/// anything else (missing file, broken JSON, missing/unsafe
/// `source_vm`) is [`SessionMarkerCheck::Missing`] /
/// [`SessionMarkerCheck::Invalid`] — never a reason to delete.
pub(crate) fn check_session_marker(root: &Path, vm: &str) -> SessionMarkerCheck {
    let path = session_marker_path(root, vm);
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return SessionMarkerCheck::Missing;
        }
        Err(error) => {
            return SessionMarkerCheck::Invalid(format!("cannot read {}: {error}", path.display()));
        }
    };
    let marker: SessionMarker = match serde_json::from_str(&raw) {
        Ok(marker) => marker,
        Err(error) => {
            return SessionMarkerCheck::Invalid(format!(
                "session marker {} does not parse: {error}",
                path.display()
            ));
        }
    };
    if marker.source_vm.trim().is_empty() || !is_safe_name(&marker.source_vm) {
        return SessionMarkerCheck::Invalid(format!(
            "session marker {} has no valid source_vm",
            path.display()
        ));
    }
    SessionMarkerCheck::Valid(marker)
}

/// The `isError` result for a `session_delete` the marker check
/// refused: nothing was dispatched and nothing was deleted.
fn not_session_clone_result(vm: &str, reason: &str) -> Value {
    let text = format!("{vm} is not an MCP session clone ({reason}); refusing to delete");
    tool_error_result(
        &text,
        json!({
            "error": "not_an_mcp_session_clone",
            "vm": vm,
            "deleted": false,
        }),
    )
}

/// `session_clone{vm?, name?}`: clone the source VM (`vm`, defaulting
/// to the default VM) through the same `vm clone` command the CLI
/// uses — the source travels as `flags.vm` (the CLI's `target_vm`)
/// and the optional new name positionally; with no name the CLI path
/// applies its own default (`<source>-clone`, then `-2`, `-3`, …).
/// Only a successful clone gets the session marker written into its
/// folder; a refused or failed clone is reported as-is (`isError` /
/// usage) and no marker is written.
pub(crate) fn session_clone_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm", "name"])?;
    let source = defaulted_vm(arguments)?;
    let name = optional_clone_name(arguments)?;
    let flags = Flags {
        vm: Some(source.clone()),
        ..Flags::default()
    };
    let args = name.clone().map_or_else(Vec::new, |name| vec![name]);
    let outcome = exec.execute(&["vm", "clone"], args, &flags);
    match outcome.code {
        0 => {
            let Some(clone_name) = outcome
                .data
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| is_safe_name(name))
                .map(ToOwned::to_owned)
            else {
                // A success without a usable clone name cannot be
                // marked; report it honestly instead of guessing.
                let text = String::from(
                    "clone reported success but its outcome carries no VM name; \
                     cannot write the session marker",
                );
                return Ok(tool_error_result(
                    &text,
                    json!({
                        "error": text,
                        "source": source,
                        "marker": false,
                    }),
                ));
            };
            // The outcome's own source spelling wins when present;
            // the requested source is the fallback (the CLI reports
            // the same name it cloned).
            let marker_source = outcome
                .data
                .get("source")
                .and_then(Value::as_str)
                .filter(|name| is_safe_name(name))
                .map_or_else(|| source.clone(), ToOwned::to_owned);
            if let Err(error) =
                write_session_marker(exec.portable_root(), &clone_name, &marker_source)
            {
                return Ok(tool_error_result(
                    &error,
                    json!({
                        "error": error,
                        "source": marker_source,
                        "name": clone_name,
                        "marker": false,
                        "outcome": outcome.data,
                    }),
                ));
            }
            // Forward the clone outcome's fields (name, source, mac,
            // backing_file, virtual_bytes) and flag the marker.
            let text = format!("{} Session marker written.", outcome.human);
            let structured = match outcome.data {
                Value::Object(mut object) => {
                    object.insert(String::from("marker"), Value::Bool(true));
                    Value::Object(object)
                }
                other => json!({
                    "source": marker_source,
                    "name": clone_name,
                    "marker": true,
                    "outcome": other,
                }),
            };
            Ok(json!({
                "content": [{ "type": "text", "text": text }],
                "structuredContent": structured,
                "isError": false,
            }))
        }
        2 => Err(outcome.human),
        _ => Ok(tool_result(outcome, true)),
    }
}

/// The optional `session_clone` name: absent/null is `None` (the CLI
/// path picks the default); a string must, once trimmed, be a safe
/// single path component — validated here exactly like `vm`, before
/// anything is dispatched.
fn optional_clone_name(arguments: &Map<String, Value>) -> Result<Option<String>, String> {
    match arguments.get("name") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let Some(raw) = value.as_str() else {
                return Err(String::from("name must be a string"));
            };
            let name = raw.trim();
            if is_safe_name(name) {
                Ok(Some(name.to_owned()))
            } else {
                Err(format!(
                    "name must be a safe single path component (a VM folder name), got {raw:?}"
                ))
            }
        }
    }
}

/// `session_delete{vm}`: delete a VM only when it is an MCP-owned
/// session clone — its folder must carry a valid
/// [`SESSION_MARKER_FILE`] (parses, with a `source_vm` inside).
/// Without a valid marker the call is an `isError`
/// "not an MCP session clone" and nothing is dispatched (owned-only
/// cleanup). With a valid marker it runs `vm delete` with
/// `yes: true` and `keep_files: false`: the call itself is the
/// confirmation (no separate `confirm` argument), the whole clone
/// folder — marker included — goes away on success, and a refused
/// delete (e.g. the clone is running) leaves the marker in place.
pub(crate) fn session_delete_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm"])?;
    // Unlike the other per-VM tools, `vm` is required here: a
    // destructive delete must name its target explicitly rather than
    // fall back to the default VM.
    let vm = required_string(arguments, "vm")?;
    if !is_safe_name(&vm) {
        return Err(format!(
            "vm must be a safe single path component (a VM folder name), got {vm:?}"
        ));
    }
    let marker = match check_session_marker(exec.portable_root(), &vm) {
        SessionMarkerCheck::Valid(marker) => marker,
        SessionMarkerCheck::Missing => {
            return Ok(not_session_clone_result(
                &vm,
                &format!("no {} in vms/{vm}/", SESSION_MARKER_FILE),
            ));
        }
        SessionMarkerCheck::Invalid(reason) => {
            return Ok(not_session_clone_result(&vm, &reason));
        }
    };
    let flags = Flags {
        vm: Some(vm.clone()),
        yes: true,
        ..Flags::default()
    };
    let outcome = exec.execute(&["vm", "delete"], Vec::new(), &flags);
    match outcome.code {
        0 => {
            let structured = match outcome.data {
                Value::Object(mut object) => {
                    object.insert(
                        String::from("source_vm"),
                        Value::String(marker.source_vm.clone()),
                    );
                    object.insert(String::from("marker"), Value::Bool(true));
                    Value::Object(object)
                }
                other => json!({
                    "source_vm": marker.source_vm,
                    "marker": true,
                    "vm": vm,
                    "outcome": other,
                }),
            };
            let text = if outcome.human.is_empty() {
                let rendered = serde_json::to_string_pretty(&structured).unwrap_or_default();
                if rendered.is_empty() {
                    String::from("OK")
                } else {
                    rendered
                }
            } else {
                outcome.human
            };
            Ok(json!({
                "content": [{ "type": "text", "text": text }],
                "structuredContent": structured,
                "isError": false,
            }))
        }
        2 => Err(outcome.human),
        _ => Ok(tool_result(outcome, true)),
    }
}
