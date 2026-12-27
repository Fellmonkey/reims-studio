//! Bounded process execution and file verification helpers for the runner.

use std::path::Path;
use std::process::Output;
use std::time::Duration;

use crate::proc;

use super::super::commands::content_fingerprint;
use super::super::types::{HostMutationRecord, RunnerError};

/// Deadline for read-only probes and the user-level autostart script.
pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
/// Deadline for elevated fixes (the user may leave a UAC or pkexec prompt open).
pub(super) const ELEVATED_TIMEOUT: Duration = Duration::from_secs(300);
/// Deadline for per-user desktop tools (`xdg-mime`, `update-mime-database`).
pub(super) const USER_TOOL_TIMEOUT: Duration = Duration::from_secs(30);

/// Runs a user-level PowerShell script bounded by [`PROBE_TIMEOUT`].
pub(super) fn run_user_powershell(script: &str) -> Option<Output> {
    proc::run_bounded_output(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", script],
        PROBE_TIMEOUT,
    )
}

/// Runs a user-level PowerShell script and maps spawn failures, timeouts
/// and non-zero exits to a [`RunnerError`] carrying `what`.
pub(super) fn run_user_powershell_checked(script: &str, what: &str) -> Result<Output, RunnerError> {
    let output = run_user_powershell(script)
        .ok_or_else(|| RunnerError(format!("{what}: PowerShell did not finish in time")))?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(RunnerError(format!("{what}: {}", output_detail(&output))))
    }
}

/// Runs a bounded per-user tool command and returns its output when the
/// process started and exited.
pub(super) fn run_user_command(
    program: &str,
    args: &[&str],
    what: &str,
) -> Result<Output, RunnerError> {
    proc::run_bounded_output(program, args, USER_TOOL_TIMEOUT).ok_or_else(|| {
        RunnerError(format!(
            "{what}: {program} did not finish within {} seconds",
            USER_TOOL_TIMEOUT.as_secs()
        ))
    })
}

/// Extracts a concise failure detail from a bounded process output.
pub(super) fn output_detail(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if !stderr.is_empty() {
        return stderr.to_owned();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stdout = stdout.trim();
    if !stdout.is_empty() {
        return stdout.to_owned();
    }
    format!("exit status {}", output.status)
}

/// Runs an elevated Windows command through the UAC wrapper.
pub(super) fn run_elevated_windows(command: &str) -> Result<(), RunnerError> {
    let output = proc::run_bounded_output(
        "powershell.exe",
        &["-NoProfile", "-Command", command],
        ELEVATED_TIMEOUT,
    )
    .ok_or_else(|| {
        RunnerError(String::from(
            "the elevated PowerShell command timed out after 300 seconds",
        ))
    })?;
    if output.status.success() {
        Ok(())
    } else {
        Err(RunnerError(format!(
            "elevated command failed: {}",
            output_detail(&output)
        )))
    }
}

/// Runs an elevated Linux shell script through the desktop privilege helper.
pub(super) fn run_linux_elevated(script: &str) -> Result<(), RunnerError> {
    let helper = proc::elevation_helper();
    let output = proc::run_bounded_output(helper, &["sh", "-c", script], ELEVATED_TIMEOUT)
        .ok_or_else(|| RunnerError(format!("{helper} did not answer within 300 seconds")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(RunnerError(format!(
            "command failed: {}",
            output_detail(&output)
        )))
    }
}

/// Reads a file as UTF-8 text, returning `None` when it is absent or unreadable.
pub(super) fn read_text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Reads a trimmed integer from a sysfs or procfs file.
pub(super) fn read_u64(path: &Path) -> Option<u64> {
    read_text(path)?.trim().parse::<u64>().ok()
}

/// Parses the kernel's boolean module-parameter spelling (`Y`/`N`/`1`/`0`).
pub(crate) fn parse_ignore_msrs(text: &str) -> Option<bool> {
    match text.trim() {
        "Y" | "y" | "1" => Some(true),
        "N" | "n" | "0" => Some(false),
        _ => None,
    }
}

/// Whether `bytes` match the recorded fingerprint, falling back to `expected`
/// when the record predates fingerprinting.
pub(super) fn recorded_bytes_match(
    record: &HostMutationRecord,
    bytes: &[u8],
    expected: &str,
) -> bool {
    match record.fingerprint.as_deref() {
        Some(fingerprint) => content_fingerprint(bytes) == fingerprint,
        None => bytes == expected.as_bytes(),
    }
}

/// Verifies a file-backed target before revert deletes or rewrites it.
///
/// Returns `Ok(true)` when the file is absent (idempotent success) or matches
/// the record, `Ok(false)` when there is no record and the file holds foreign
/// content (rollback must leave it alone), and an error when a recorded file
/// changed since apply.
pub(crate) fn recorded_file_allows_revert(
    path: &Path,
    record: Option<&HostMutationRecord>,
    expected: &str,
) -> Result<bool, RunnerError> {
    match std::fs::read(path) {
        Ok(bytes) => match record {
            Some(record) => {
                if recorded_bytes_match(record, &bytes, expected) {
                    Ok(true)
                } else {
                    Err(RunnerError(format!(
                        "stale: {} changed since it was recorded",
                        path.display()
                    )))
                }
            }
            None => Ok(bytes == expected.as_bytes()),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(RunnerError(format!(
            "cannot read {}: {error}",
            path.display()
        ))),
    }
}
