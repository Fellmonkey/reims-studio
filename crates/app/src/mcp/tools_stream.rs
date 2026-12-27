//! The Stream profile, App windows and guest window-list tools:
//! `stream_status/start/view/pause/resume`, `app_list/install/open/sync/
//! remove` and `windows_list`.
//!
//! Every tool validates its arguments here (-32602 on any violation) and
//! then dispatches the exact same CLI command a shell invocation uses, so
//! behavior (including the running-GUI requirement of the Stream control
//! commands and the app install/open/remove/sync flow) is shared, never
//! duplicated. `windows_list` is local-only: it reads the guest bridge
//! `/windows` snapshot through the CLI's local `windows list` handler.

use serde_json::{Map, Value};

use crate::cli_cmd::Flags;

use super::args::{check_allowed, optional_vm, required_string};
use super::executor::Executor;
use super::outcome_to_tool_result;

/// The two views a Stream session can show.
const STREAM_VIEWS: [&str; 2] = ["app_windows", "mac_mode"];
/// Longest accepted bundle identifier, matching `app remove`'s own limit.
const MAX_BUNDLE_BYTES: usize = 128;

/// Flags carrying only the optional `vm` (the default VM when absent).
fn vm_flags(arguments: &Map<String, Value>) -> Result<Flags, String> {
    Ok(Flags {
        vm: optional_vm(arguments)?,
        ..Flags::default()
    })
}

/// An optional `view`: absent/null is `None`; a string must name one of
/// the supported Stream views.
fn optional_view(arguments: &Map<String, Value>) -> Result<Option<String>, String> {
    match arguments.get("view") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(view)) => validate_view(view).map(Some),
        Some(_) => Err(String::from(
            "view must be a string: app_windows or mac_mode",
        )),
    }
}

/// The required `view` argument, validated against the advertised enum.
fn required_view(arguments: &Map<String, Value>) -> Result<String, String> {
    validate_view(&required_string(arguments, "view")?)
}

fn validate_view(view: &str) -> Result<String, String> {
    if STREAM_VIEWS.contains(&view) {
        Ok(view.to_owned())
    } else {
        Err(format!(
            "view must be app_windows or mac_mode, got {view:?}"
        ))
    }
}

/// A required string argument that must be non-empty (not only
/// whitespace) and free of control characters. The value is returned
/// verbatim for the positional CLI argument; only the validation rejects
/// it, nothing is trimmed or rewritten.
fn required_clean_string(arguments: &Map<String, Value>, field: &str) -> Result<String, String> {
    let value = required_string(arguments, field)?;
    if value.trim().is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    if value.chars().any(char::is_control) {
        return Err(format!("{field} must not contain control characters"));
    }
    Ok(value)
}

/// `bundle` for `app_remove`: non-empty, at most 128 bytes, no control
/// characters — the same bounds the CLI's `app remove` enforces.
fn required_bundle(arguments: &Map<String, Value>) -> Result<String, String> {
    let bundle = required_clean_string(arguments, "bundle")?;
    if bundle.len() > MAX_BUNDLE_BYTES {
        return Err(format!("bundle must be at most {MAX_BUNDLE_BYTES} bytes"));
    }
    Ok(bundle)
}

/// `stream_status{vm?}`: the local `stream status` command. Works
/// without a running GUI (reads the on-disk session state).
pub(crate) fn stream_status_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm"])?;
    let flags = vm_flags(arguments)?;
    outcome_to_tool_result(exec.execute(&["stream", "status"], Vec::new(), &flags))
}

/// `stream_start{vm?, view?}`: start a stopped VM in the Stream profile
/// (optionally overriding the initial view), or switch the active
/// session's view. Needs the running GUI instance, like `stream start`.
pub(crate) fn stream_start_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm", "view"])?;
    let flags = vm_flags(arguments)?;
    let view = optional_view(arguments)?;
    let args = view.map_or_else(Vec::new, |view| vec![view]);
    outcome_to_tool_result(exec.execute(&["stream", "start"], args, &flags))
}

/// `stream_view{view, vm?}`: switch the active Stream session's view
/// without restarting the VM. Needs the running GUI instance.
pub(crate) fn stream_view_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["view", "vm"])?;
    let view = required_view(arguments)?;
    let flags = vm_flags(arguments)?;
    outcome_to_tool_result(exec.execute(&["stream", "view"], vec![view], &flags))
}

/// `stream_pause{vm?}`: pause the Stream session's guest with QMP stop.
pub(crate) fn stream_pause_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm"])?;
    let flags = vm_flags(arguments)?;
    outcome_to_tool_result(exec.execute(&["stream", "pause"], Vec::new(), &flags))
}

/// `stream_resume{vm?}`: resume a paused Stream session.
pub(crate) fn stream_resume_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm"])?;
    let flags = vm_flags(arguments)?;
    outcome_to_tool_result(exec.execute(&["stream", "resume"], Vec::new(), &flags))
}

/// `app_list{vm?}`: apps recorded for a VM in its `apps.json` registry.
/// Local-only, works without a running GUI.
pub(crate) fn app_list_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm"])?;
    let flags = vm_flags(arguments)?;
    outcome_to_tool_result(exec.execute(&["app", "list"], Vec::new(), &flags))
}

/// `app_install{path, vm?}`: install a `.dmg`/`.pkg` file or `.app`
/// bundle through the running GUI instance. `path` travels verbatim as
/// the positional argument (the CLI validates and resolves it).
pub(crate) fn app_install_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["path", "vm"])?;
    let path = required_clean_string(arguments, "path")?;
    let flags = vm_flags(arguments)?;
    outcome_to_tool_result(exec.execute(&["app", "install"], vec![path], &flags))
}

/// `app_open{target, vm?}`: open a bundle identifier or absolute `.app`
/// path in the guest's App windows through the running GUI instance.
pub(crate) fn app_open_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["target", "vm"])?;
    let target = required_clean_string(arguments, "target")?;
    let flags = vm_flags(arguments)?;
    outcome_to_tool_result(exec.execute(&["app", "open"], vec![target], &flags))
}

/// `app_sync{vm?}`: refresh a VM's app registry from the guest through
/// the running GUI instance.
pub(crate) fn app_sync_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm"])?;
    let flags = vm_flags(arguments)?;
    outcome_to_tool_result(exec.execute(&["app", "sync"], Vec::new(), &flags))
}

/// `app_remove{bundle, confirm, vm?}`: uninstall a managed app. Same
/// confirm gate as the snapshot tools: `confirm` must be exactly boolean
/// `true` (absent, false or any other type is -32602 before dispatch),
/// and only then does the underlying `--yes` flag get set.
pub(crate) fn app_remove_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["bundle", "confirm", "vm"])?;
    let bundle = required_bundle(arguments)?;
    match arguments.get("confirm") {
        Some(Value::Bool(true)) => {}
        _ => {
            return Err(String::from(
                "confirm must be true to run a destructive app removal",
            ));
        }
    }
    let flags = Flags {
        vm: optional_vm(arguments)?,
        yes: true,
        ..Flags::default()
    };
    outcome_to_tool_result(exec.execute(&["app", "remove"], vec![bundle], &flags))
}

/// `windows_list{vm?}`: read-only snapshot of the guest's windows from
/// the per-VM bridge `/windows` v2 feed. The local `windows list` CLI
/// command does the loopback request, so this works with or without a
/// running GUI as long as the VM's bridge is up.
pub(crate) fn windows_list_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm"])?;
    let flags = vm_flags(arguments)?;
    outcome_to_tool_result(exec.execute(&["windows", "list"], Vec::new(), &flags))
}
