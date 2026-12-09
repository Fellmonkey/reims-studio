//! Bounded external-tool helpers shared by the Linux probes (clipboard
//! tools, monitor enumeration) and, for PATH lookup, the app's host setup.
//!
//! Every probe that shells out goes through [`run_bounded`] so a wedged
//! tool (a hung `xrandr`, a dead compositor) can never stall the Doctor
//! worker forever: on expiry the child is killed and reaped and the
//! caller keeps its no-tool fallback answer.

use std::path::{Path, PathBuf};

/// First executable named in `names` found on `PATH`, checking each name
/// in order (name-major: `names[0]` anywhere on `PATH` beats `names[1]`
/// at its first directory). `None` when `PATH` is unset/empty or no name
/// hits — callers then keep their no-tool fallback without spawning.
///
/// On Unix a hit must be a regular file with an execute bit; elsewhere
/// any regular file counts (Windows executable resolution by extension
/// is left to the OS loader, matching the previous `which` helper).
pub fn find_executable(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
    for name in names {
        for dir in &dirs {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Whether `path` is a regular file that could be executed: any execute
/// bit on Unix, mere existence as a file elsewhere.
pub fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// One bounded tool invocation's outcome (Linux probes).
#[cfg(target_os = "linux")]
pub(crate) struct ToolRun {
    /// Process exit status.
    pub(crate) status: std::process::ExitStatus,
    /// Captured stdout bytes (empty when stdout was discarded).
    pub(crate) stdout: Vec<u8>,
    /// Whether the stdin payload (when any) was written completely.
    pub(crate) stdin_written: bool,
}

/// Runs `tool` with `args`, optionally feeding `payload` on stdin.
///
/// The whole invocation (spawn, stdin write, stdout read, wait) is
/// bounded by `timeout`: on expiry the child is killed and reaped and
/// `None` is returned. Pipe work runs on helper threads and reports
/// through channels, so even a descendant that keeps a pipe open after
/// the child exits cannot stall the caller past the deadline.
/// `capture_stdout` selects whether stdout is drained into the result
/// (writes discard it, so a daemonized tool holding the pipe cannot
/// delay them).
#[cfg(target_os = "linux")]
pub(crate) fn run_bounded(
    tool: &Path,
    args: &[&str],
    payload: Option<&[u8]>,
    capture_stdout: bool,
    timeout: std::time::Duration,
) -> Option<ToolRun> {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    use std::time::Instant;

    let deadline = Instant::now() + timeout;
    let mut child = Command::new(tool)
        .args(args)
        .stdin(if payload.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(if capture_stdout {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let (writer_tx, writer_rx) = std::sync::mpsc::channel();
    match payload {
        Some(bytes) => {
            let Some(mut stdin) = child.stdin.take() else {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            };
            let payload = bytes.to_vec();
            std::thread::spawn(move || {
                let _ = writer_tx.send(stdin.write_all(&payload).is_ok());
            });
        }
        None => {
            let _ = writer_tx.send(true);
        }
    }
    let reader_rx = if capture_stdout {
        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        };
        let (reader_tx, reader_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stdout.read_to_end(&mut bytes);
            let _ = reader_tx.send(bytes);
        });
        Some(reader_rx)
    } else {
        None
    };
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let stdout = match reader_rx {
        Some(reader_rx) => reader_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .ok()?,
        None => Vec::new(),
    };
    let stdin_written = writer_rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .unwrap_or(false);
    Some(ToolRun {
        status,
        stdout,
        stdin_written,
    })
}

/// Captures `tool args...` stdout on Linux, bounded by `timeout`;
/// `Some(bytes)` only on a successful exit.
#[cfg(target_os = "linux")]
pub(crate) fn run_read_bounded(
    tool: &Path,
    args: &[&str],
    timeout: std::time::Duration,
) -> Option<Vec<u8>> {
    let run = run_bounded(tool, args, None, true, timeout)?;
    run.status.success().then_some(run.stdout)
}
