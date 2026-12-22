//! The VM lifecycle and snapshot tools: status/list/start/stop,
//! the asynchronous suspend/resume/restart jobs, `job_status`,
//! and the snapshot tools.

use serde_json::{Map, Value, json};

use crate::cli_cmd::Flags;

use super::args::{check_allowed, optional_bool, optional_vm, required_string};
use super::executor::{Executor, JobSnapshot};
use super::{outcome_to_tool_result, tool_error_result, tool_result_with_job};

pub(crate) fn vm_status_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm"])?;
    let flags = Flags {
        vm: optional_vm(arguments)?,
        ..Flags::default()
    };
    outcome_to_tool_result(exec.execute(&["vm", "status"], Vec::new(), &flags))
}

pub(crate) fn list_vms_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &[])?;
    outcome_to_tool_result(exec.execute(&["vm", "list"], Vec::new(), &Flags::default()))
}

/// `vm_start` is synchronous by design: the brief's async set is only
/// suspend/resume/restart, so `wait` is validated and then ignored —
/// the call returns after the start finished either way.
pub(crate) fn vm_start_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm", "wait"])?;
    let _wait = optional_bool(arguments, "wait")?;
    let flags = Flags {
        vm: optional_vm(arguments)?,
        ..Flags::default()
    };
    outcome_to_tool_result(exec.execute(&["vm", "start"], Vec::new(), &flags))
}

pub(crate) fn vm_stop_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm", "force"])?;
    let flags = Flags {
        vm: optional_vm(arguments)?,
        force: optional_bool(arguments, "force")?.unwrap_or(false),
        ..Flags::default()
    };
    outcome_to_tool_result(exec.execute(&["vm", "stop"], Vec::new(), &flags))
}

/// Shared body of the asynchronous lifecycle tools (`vm_restart`,
/// `vm_suspend`, `vm_resume`): start the job, then either acknowledge
/// `{job_id, status: "running"}` at once or (with `wait: true`) poll
/// the registry until the job settles and return its outcome with the
/// job identity merged in. The wait is bounded ([`AWAIT_JOB_TIMEOUT`]):
/// this runs on the single stdio loop, so an unbounded wait would block
/// every later request (no ping, no job_status, no EOF); on the deadline
/// the tool answers with the still-running job id instead.
pub(crate) fn async_lifecycle_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
    tool: &str,
    path: &[&str],
) -> Result<Value, String> {
    check_allowed(arguments, &["vm", "wait"])?;
    let wait = optional_bool(arguments, "wait")?.unwrap_or(false);
    let flags = Flags {
        vm: optional_vm(arguments)?,
        ..Flags::default()
    };
    let job_id = match exec.start_job(path, Vec::new(), &flags) {
        Ok(job_id) => job_id,
        Err(message) => {
            return Ok(tool_error_result(
                &message,
                json!({ "error": message, "tool": tool }),
            ));
        }
    };
    if !wait {
        return Ok(json!({
            "content": [{ "type": "text", "text": format!("{tool} started job {job_id} (running)") }],
            "structuredContent": { "job_id": job_id, "status": "running" },
            "isError": false,
        }));
    }
    let Some(snapshot) = await_job(exec, &job_id)? else {
        return Ok(json!({
            "content": [{ "type": "text", "text": format!("{tool} job {job_id} is still running; poll job_status for the outcome") }],
            "structuredContent": { "job_id": job_id, "status": "running" },
            "isError": false,
        }));
    };
    match snapshot.outcome {
        Some(outcome) => match outcome.code {
            0 => Ok(tool_result_with_job(
                outcome,
                false,
                Some((&job_id, &snapshot.status)),
            )),
            2 => Err(outcome.human),
            _ => Ok(tool_result_with_job(
                outcome,
                true,
                Some((&job_id, &snapshot.status)),
            )),
        },
        // A settled snapshot always carries its outcome (the registry
        // writes both fields together); treat a bare one as a failure
        // rather than fabricating a success.
        None => Ok(tool_error_result(
            "job finished without an outcome",
            json!({ "error": "job finished without an outcome", "job_id": job_id, "status": snapshot.status }),
        )),
    }
}

/// How long `wait: true` polls before answering with the still-running job
/// id: long enough for a suspend/resume to settle, short enough that a stuck
/// job cannot block the stdio loop forever.
const AWAIT_JOB_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
/// Poll interval while waiting: lifecycle jobs settle in whole seconds at
/// the fastest.
const AWAIT_JOB_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Polls `job_status` until the job leaves `running`; `None` at the
/// deadline, so the caller can answer with the job id instead of blocking.
fn await_job(exec: &dyn Executor, job_id: &str) -> Result<Option<JobSnapshot>, String> {
    await_job_within(exec, job_id, AWAIT_JOB_TIMEOUT)
}

/// [`await_job`] with an explicit budget, so the deadline path is testable
/// without waiting the production timeout.
pub(crate) fn await_job_within(
    exec: &dyn Executor,
    job_id: &str,
    timeout: std::time::Duration,
) -> Result<Option<JobSnapshot>, String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let snapshot = exec.job_status(job_id)?;
        if snapshot.status != "running" {
            return Ok(Some(snapshot));
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        std::thread::sleep(AWAIT_JOB_POLL.min(remaining));
    }
}

pub(crate) fn job_status_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["job_id"])?;
    let job_id = required_string(arguments, "job_id")?;
    if job_id.is_empty() {
        return Err(String::from("job_id must not be empty"));
    }
    // An unknown id is an invalid argument (-32602), not a tool error:
    // the caller named a job this server never started (or already
    // evicted past the registry cap).
    let snapshot = exec.job_status(&job_id)?;
    let (text, outcome_data, code, is_error) = match &snapshot.outcome {
        Some(outcome) => {
            let text = if outcome.human.is_empty() {
                if outcome.data.is_null() {
                    format!("job {job_id} {}", snapshot.status)
                } else {
                    serde_json::to_string_pretty(&outcome.data).unwrap_or_default()
                }
            } else {
                outcome.human.clone()
            };
            (text, outcome.data.clone(), outcome.code, outcome.code != 0)
        }
        None => (
            format!("job {job_id} {}", snapshot.status),
            Value::Null,
            -1,
            false,
        ),
    };
    Ok(json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": {
            "job_id": job_id,
            "status": snapshot.status,
            "outcome": outcome_data,
            "code": code,
        },
        "isError": is_error,
    }))
}

pub(crate) fn snapshot_list_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm"])?;
    let flags = Flags {
        vm: optional_vm(arguments)?,
        ..Flags::default()
    };
    outcome_to_tool_result(exec.execute(&["snapshot", "list"], Vec::new(), &flags))
}

pub(crate) fn snapshot_create_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm", "name"])?;
    let name = required_snapshot_name(arguments)?;
    let flags = Flags {
        vm: optional_vm(arguments)?,
        ..Flags::default()
    };
    outcome_to_tool_result(exec.execute(&["snapshot", "create"], vec![name], &flags))
}

/// `snapshot_restore`/`snapshot_delete` share the confirm gate: the
/// `confirm` argument must be exactly boolean `true` (absent, false or
/// any other type is -32602 before dispatch), and only then does the
/// underlying `--yes` flag get set.
pub(crate) fn snapshot_confirm_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
    restore: bool,
) -> Result<Value, String> {
    check_allowed(arguments, &["vm", "name", "confirm"])?;
    let name = required_snapshot_name(arguments)?;
    match arguments.get("confirm") {
        Some(Value::Bool(true)) => {}
        _ => {
            return Err(String::from(
                "confirm must be true to run a destructive snapshot operation",
            ));
        }
    }
    let flags = Flags {
        vm: optional_vm(arguments)?,
        yes: true,
        ..Flags::default()
    };
    let verb = if restore { "restore" } else { "delete" };
    outcome_to_tool_result(exec.execute(&["snapshot", verb], vec![name], &flags))
}

fn required_snapshot_name(arguments: &Map<String, Value>) -> Result<String, String> {
    let name = required_string(arguments, "name")?;
    if name.trim().is_empty() {
        return Err(String::from("name must not be empty"));
    }
    Ok(name)
}
