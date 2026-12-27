//! MCP (Model Context Protocol) server over stdio.
//!
//! `reims-studio --mcp [--portable <dir>]` speaks JSON-RPC 2.0, one
//! message per line (NDJSON) on stdin/stdout: `initialize`, `ping`,
//! `tools/list` and `tools/call` for the console tools (screenshot,
//! key, key_down/key_up, type, type_secret, click, mouse, drag,
//! button_down/button_up, release), the lifecycle tools (vm_status,
//! list_vms, vm_start, vm_stop, vm_restart, vm_suspend, vm_resume,
//! job_status), snapshots (snapshot_list/create/restore/delete), the
//! CoW session-clone tools (session_clone/session_delete), the Stream
//! profile and App windows tools (stream_status/start/view/pause/resume,
//! app_list/install/open/sync/remove), the guest window snapshot tool
//! (windows_list) and a raw QMP passthrough (`qmp`). Stdout carries
//! JSON-RPC only; audit logs go to stderr and never include typed text,
//! pixels, QMP arguments, snapshot names, paths, bundle identifiers,
//! app names or window titles.
//!
//! Every tool runs through the same [`crate::cli_cmd::dispatch`] the
//! `--cli` entry point uses (pipe-first against a running GUI, local
//! otherwise), except the screenshot, which captures through the `shot`
//! command into a unique temp PNG and crops/downscales/re-encodes it in
//! memory. Every per-VM tool accepts any VM (`vm` optional, defaulting
//! to the default VM) and passes it through the same flags/dispatch
//! path as `--cli --vm`. The long-running lifecycle operations
//! (`vm_suspend`, `vm_resume`, `vm_restart`) are asynchronous jobs:
//! the tool returns a `job_id` at once and `job_status` (or
//! `wait: true` on the starting tool) reports the outcome, while
//! `vm_start`/`vm_stop` stay synchronous.

mod args;
mod executor;
mod protocol;
mod screenshot;
mod tools_console;
mod tools_lifecycle;
mod tools_schema;
mod tools_session;
mod tools_stream;

#[cfg(test)]
mod contract_tests;

#[cfg(test)]
mod stream_tests;

use serde_json::{Map, Value, json};

use reims_core::contracts::is_safe_name;

use crate::cli_cmd::CmdOutcome;

use args::qmp_tool;
use executor::{Executor, audit_secret_line, validate_secret_setting};
use screenshot::screenshot_tool;
use tools_console::{
    button_down_tool, button_up_tool, drag_tool, key_held_tool, key_tool, pointer_tool,
    release_tool, type_secret_tool, type_tool,
};
use tools_lifecycle::{
    async_lifecycle_tool, job_status_tool, list_vms_tool, snapshot_confirm_tool,
    snapshot_create_tool, snapshot_list_tool, vm_start_tool, vm_status_tool, vm_stop_tool,
};
use tools_session::{session_clone_tool, session_delete_tool};
use tools_stream::{
    app_install_tool, app_list_tool, app_open_tool, app_remove_tool, app_sync_tool,
    stream_pause_tool, stream_resume_tool, stream_start_tool, stream_status_tool, stream_view_tool,
    windows_list_tool,
};

/// The `--mcp` entry point, re-exported so `crate::mcp::run` stays
/// the public path for `boot.rs`.
pub(crate) use protocol::run;

// Types and helpers the test module below reaches through
// `super::`; sibling modules import these directly from their
// owning submodule, so the re-exports stay test-only.
#[cfg(test)]
pub(crate) use executor::{JobRegistry, JobSnapshot, secret_env_name};
#[cfg(test)]
pub(crate) use protocol::{MAX_LINE_BYTES, ServerState, handle_line, parse_mcp_root, serve};
#[cfg(test)]
pub(crate) use screenshot::{
    Region, ScreenshotFormat, clamp_region, map_region_to_source, process_screenshot,
};
#[cfg(test)]
pub(crate) use tools_console::scale_coord;
#[cfg(test)]
pub(crate) use tools_lifecycle::await_job_within;
#[cfg(test)]
pub(crate) use tools_session::{
    SESSION_MARKER_FILE, SessionMarker, SessionMarkerCheck, check_session_marker,
    session_marker_path, write_session_marker,
};

/// USB-tablet absolute coordinate maximum (device units `0..=32767`).
pub(crate) const TABLET_MAX: u64 = 32_767;
/// Screenshot width bounds and default (client-visible contract).
pub(crate) const SCREENSHOT_MIN_WIDTH: u64 = 64;
pub(crate) const SCREENSHOT_MAX_WIDTH: u64 = 1_920;
pub(crate) const SCREENSHOT_DEFAULT_WIDTH: u32 = 1_280;
/// `type` limits: at most 4000 runes and 64 KiB of UTF-8 (the guest
/// bridge's queued-typing cap). The rune cap binds first for valid
/// UTF-8 (4 bytes per rune at most), but both are checked so the rule
/// stays obvious at the MCP boundary.
pub(crate) const TYPE_MAX_RUNES: usize = 4_000;
pub(crate) const TYPE_MAX_BYTES: usize = 64 * 1024;

/// A tool-result error value (isError), for refusals decided before
/// dispatch (a failed job start, an empty screenshot region).
pub(crate) fn tool_error_result(text: &str, structured: Value) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": structured,
        "isError": true,
    })
}

/// Maps a command outcome to a tool result: code 0 is success, code 1
/// (and anything else operational) is an `isError` tool result — never
/// a JSON-RPC error — and code 2 (usage) is the caller's cue for a
/// -32602 instead, returned here as `Err`.
pub(crate) fn outcome_to_tool_result(outcome: CmdOutcome) -> Result<Value, String> {
    match outcome.code {
        0 => Ok(tool_result(outcome, false)),
        2 => Err(outcome.human),
        _ => Ok(tool_result(outcome, true)),
    }
}

pub(crate) fn tool_result(outcome: CmdOutcome, is_error: bool) -> Value {
    tool_result_with_job(outcome, is_error, None)
}

/// [`tool_result`] with an async `job_id`/`status` pair merged into the
/// structured payload (object payloads gain the fields; any other
/// payload is wrapped under `outcome` so nothing is lost).
pub(crate) fn tool_result_with_job(
    outcome: CmdOutcome,
    is_error: bool,
    job: Option<(&str, &str)>,
) -> Value {
    // A pipe-answered success carries no human rendering; fall back to
    // the structured payload (or a bare OK for a null payload) so the
    // text content is never empty for a successful call.
    let text = if outcome.human.is_empty() {
        if outcome.data.is_null() {
            String::from("OK")
        } else {
            serde_json::to_string_pretty(&outcome.data).unwrap_or_default()
        }
    } else {
        outcome.human
    };
    let structured = match job {
        None => outcome.data,
        Some((job_id, status)) => {
            if let Value::Object(mut object) = outcome.data {
                object.insert(String::from("job_id"), Value::String(job_id.to_owned()));
                object.insert(String::from("status"), Value::String(status.to_owned()));
                Value::Object(object)
            } else {
                json!({
                    "job_id": job_id,
                    "status": status,
                    "outcome": outcome.data,
                })
            }
        }
    };
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": structured,
        "isError": is_error,
    })
}

/// Executes one `tools/call`: validates the arguments per tool
/// (-32602 on any violation, returned as `Err`) and otherwise
/// dispatches through the executor. Every per-VM tool forwards its
/// `vm` (or the default) through `Flags` exactly like `--cli --vm`.
pub(crate) fn call_tool(params: Option<&Value>, exec: &dyn Executor) -> Result<Value, String> {
    let Some(params) = params.and_then(Value::as_object) else {
        return Err(String::from("tools/call params must be an object"));
    };
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err(String::from("tools/call requires a string tool name"));
    };
    let arguments = match params.get("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(arguments)) => arguments.clone(),
        Some(_) => return Err(String::from("tool arguments must be an object")),
    };
    audit_log(name, &arguments, exec);
    match name {
        "screenshot" => screenshot_tool(&arguments, exec),
        "key" => key_tool(&arguments, exec),
        "key_down" => key_held_tool(&arguments, exec, true),
        "key_up" => key_held_tool(&arguments, exec, false),
        "type" => type_tool(&arguments, exec),
        "type_secret" => type_secret_tool(&arguments, exec),
        "click" => pointer_tool(&arguments, exec, true),
        "mouse" => pointer_tool(&arguments, exec, false),
        "drag" => drag_tool(&arguments, exec),
        "button_down" => button_down_tool(&arguments, exec),
        "button_up" => button_up_tool(&arguments, exec),
        "release" => release_tool(&arguments, exec),
        "vm_status" => vm_status_tool(&arguments, exec),
        "list_vms" => list_vms_tool(&arguments, exec),
        "vm_start" => vm_start_tool(&arguments, exec),
        "vm_stop" => vm_stop_tool(&arguments, exec),
        "vm_restart" => async_lifecycle_tool(&arguments, exec, "vm_restart", &["vm", "restart"]),
        "vm_suspend" => async_lifecycle_tool(&arguments, exec, "vm_suspend", &["vm", "suspend"]),
        "vm_resume" => async_lifecycle_tool(&arguments, exec, "vm_resume", &["vm", "resume"]),
        "job_status" => job_status_tool(&arguments, exec),
        "snapshot_list" => snapshot_list_tool(&arguments, exec),
        "snapshot_create" => snapshot_create_tool(&arguments, exec),
        "snapshot_restore" => snapshot_confirm_tool(&arguments, exec, true),
        "snapshot_delete" => snapshot_confirm_tool(&arguments, exec, false),
        "session_clone" => session_clone_tool(&arguments, exec),
        "session_delete" => session_delete_tool(&arguments, exec),
        "stream_status" => stream_status_tool(&arguments, exec),
        "stream_start" => stream_start_tool(&arguments, exec),
        "stream_view" => stream_view_tool(&arguments, exec),
        "stream_pause" => stream_pause_tool(&arguments, exec),
        "stream_resume" => stream_resume_tool(&arguments, exec),
        "app_list" => app_list_tool(&arguments, exec),
        "app_install" => app_install_tool(&arguments, exec),
        "app_open" => app_open_tool(&arguments, exec),
        "app_sync" => app_sync_tool(&arguments, exec),
        "app_remove" => app_remove_tool(&arguments, exec),
        "windows_list" => windows_list_tool(&arguments, exec),
        "qmp" => qmp_tool(&arguments, exec),
        other => Err(format!("unknown tool: {other}")),
    }
}

/// Audit line for one tool call: tool name, validated VM name (or the
/// default), and a content-free length (typed-text byte length, chord
/// byte length, or requested screenshot width) — never the text, the
/// chord, any pixels, a snapshot name, a path, a bundle identifier, an
/// app name, a window title, or QMP arguments. The `qmp` tool logs only
/// the (sanitized) `execute` name. Kept as a pure builder so the
/// content-free guarantee is unit-testable without capturing stderr.
fn audit_line(tool: &str, arguments: &Map<String, Value>, exec: &dyn Executor) -> String {
    let vm = arguments
        .get("vm")
        .and_then(Value::as_str)
        .filter(|vm| is_safe_name(vm))
        .unwrap_or(reims_engine_mgr::DEFAULT_VM);
    if tool == "type_secret" {
        // Only the (sanitized) setting name and the secret's byte
        // length are logged — and only for a setting that passes
        // validation; the secret itself is looked up purely to
        // measure it here and is dropped immediately.
        let setting = arguments
            .get("setting")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let len = if validate_secret_setting(setting).is_ok() {
            exec.secret(setting).map_or(0, |secret| secret.len())
        } else {
            0
        };
        return audit_secret_line(setting, vm, len);
    }
    if tool == "qmp" {
        let execute = arguments
            .get("command")
            .and_then(|command| command.get("execute"))
            .and_then(Value::as_str)
            .map_or_else(String::new, sanitize_audit_token);
        return format!("reims-mcp tool=qmp vm={vm} command={execute}");
    }
    let len = match tool {
        "type" => arguments
            .get("text")
            .and_then(Value::as_str)
            .map_or(0, str::len),
        "key" | "key_down" | "key_up" => arguments
            .get("chord")
            .and_then(Value::as_str)
            .map_or(0, str::len),
        "screenshot" => arguments
            .get("max_width")
            .and_then(Value::as_u64)
            .map_or_else(
                || usize::try_from(SCREENSHOT_DEFAULT_WIDTH).unwrap_or(0),
                |width| usize::try_from(width).unwrap_or(usize::MAX),
            ),
        _ => 0,
    };
    format!("reims-mcp tool={tool} vm={vm} len={len}")
}

/// Writes the content-free audit line for one tool call to stderr.
fn audit_log(tool: &str, arguments: &Map<String, Value>, exec: &dyn Executor) {
    eprintln!("{}", audit_line(tool, arguments, exec));
}

/// Keeps an audit-log token on one line: anything outside
/// `[A-Za-z0-9_-]` becomes `_`, capped at 64 chars. A QMP `execute`
/// name is normally a plain identifier; this only bounds a hostile or
/// malformed one so it cannot forge extra log lines.
pub(crate) fn sanitize_audit_token(token: &str) -> String {
    token
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
                character
            } else {
                '_'
            }
        })
        .take(64)
        .collect()
}

#[cfg(test)]
mod tests;
