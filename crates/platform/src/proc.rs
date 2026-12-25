//! Bounded external-tool helpers shared by the Linux probes (clipboard
//! tools, monitor enumeration) and, for PATH lookup, the app's host setup.
//!
//! Every probe that shells out goes through [`run_bounded`] so a wedged
//! tool (a hung `xrandr`, a dead compositor) can never stall the Doctor
//! worker forever: on expiry the child is killed and reaped and the
//! caller keeps its no-tool fallback answer.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// First executable named in `names` found on `PATH`, checking each name
/// in order (name-major: `names[0]` anywhere on `PATH` beats `names[1]`
/// at its first directory). `None` when `PATH` is unset/empty or no name
/// hits — callers then keep their no-tool fallback without spawning.
///
/// On Unix a hit must be a regular file with an execute bit; elsewhere
/// any regular file counts (Windows executable resolution by extension
/// is left to the OS loader, matching the previous `which` helper).
pub fn find_executable(names: &[&str]) -> Option<PathBuf> {
    find_executable_in(names, std::env::var_os("PATH").as_deref())
}

/// [`find_executable`] over an explicit `PATH` value: the pure core, so the
/// name-major lookup is tested against stub directories without mutating
/// the process-global environment (which would race every parallel test
/// that reads `PATH`).
fn find_executable_in(names: &[&str], path_var: Option<&OsStr>) -> Option<PathBuf> {
    let dirs: Vec<PathBuf> = std::env::split_paths(path_var?).collect();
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
/// bit on Unix, mere existence as a file elsewhere. Delegates to
/// [`reims_core::fsutil::is_executable_file`], the one spelling every
/// host-side tool-resolution probe shares; this path stays for the
/// crate-internal callers that already use it.
pub fn is_executable_file(path: &Path) -> bool {
    reims_core::fsutil::is_executable_file(path)
}

/// Locks `mutex`, recovering the inner value from a poisoned lock.
///
/// The mutexes this serves (desired-state cells, channel slots, the
/// guest-window saved-state tables) guard plain data whose invariants
/// a panicking holder cannot break beyond reuse, so recovering the
/// inner value is the honest answer everywhere it is shared — the
/// one spelling replacing the per-module copies.
pub(crate) fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Claims a process-wide slot for the lifetime of the guard: `None` when
/// another owner already holds it.
///
/// Some Win32 hooks (the keyboard hooks here) are process-wide callbacks
/// with no instance parameter, so the state they read is global by
/// necessity: exactly one owner at a time keeps a second service instance
/// from overwriting the first's state (and the older `Drop` from disarming
/// the newer hook). Dropping the guard releases the slot for the next
/// owner.
#[cfg(any(windows, test))]
pub(crate) struct SingleInstance(&'static std::sync::atomic::AtomicBool);

#[cfg(any(windows, test))]
impl SingleInstance {
    /// Takes `slot` if it is free; the slot stays held until the guard's
    /// `Drop`.
    pub(crate) fn acquire(slot: &'static std::sync::atomic::AtomicBool) -> Option<Self> {
        use std::sync::atomic::Ordering;

        (!slot.swap(true, Ordering::AcqRel)).then_some(Self(slot))
    }
}

#[cfg(any(windows, test))]
impl Drop for SingleInstance {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// Single-quotes `value` for PowerShell: embedded single quotes are
/// doubled, the one escape a single-quoted PowerShell string has.
/// The one spelling every PowerShell-quoting caller shares (autostart
/// shortcut creation, the update installer script).
#[must_use]
pub fn powershell_single_quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// The desktop elevation helper name: `pkexec` when one is on `PATH`,
/// else `sudo` (the graphical-prompt preference every elevated Linux
/// caller shares, instead of each open-coding the fallback).
#[must_use]
pub fn elevation_helper() -> &'static str {
    if find_executable(&["pkexec"]).is_some() {
        "pkexec"
    } else {
        "sudo"
    }
}

/// Runs `program args...` capturing stdout/stderr, bounded by `timeout`:
/// on expiry the child is killed and reaped and `None` is returned. Pipe
/// reads run on helper threads reporting through channels, so a child
/// filling a pipe buffer cannot deadlock the poll loop (the unbounded
/// `Command::output` this replaces could hang forever on a wedged tool).
/// Spawn failure and timeout both answer `None`; callers then keep their
/// honest-unknown default.
pub fn run_bounded_output(
    program: &str,
    args: &[&str],
    timeout: std::time::Duration,
) -> Option<std::process::Output> {
    let mut command = std::process::Command::new(program);
    command.args(args);
    run_bounded_output_command(&mut command, timeout).ok()
}

/// [`run_bounded_output`] for a program named by path (a bundled tool
/// binary, a resolved helper path): same bound and pipe discipline,
/// with native `OsStr` arguments so non-UTF-8 paths reach the tool
/// byte-for-byte.
pub fn run_bounded_output_path(
    program: &Path,
    args: &[impl AsRef<OsStr>],
    timeout: std::time::Duration,
) -> Option<std::process::Output> {
    let mut command = std::process::Command::new(program);
    for arg in args {
        command.arg(arg);
    }
    run_bounded_output_command(&mut command, timeout).ok()
}

/// [`run_bounded_output_path`] with explicit environment adjustments:
/// `sets` are applied on top of the inherited environment, `removes`
/// name variables to unset (a caller that must not inherit e.g. a
/// loader filter).
pub fn run_bounded_output_env(
    program: &Path,
    args: &[impl AsRef<OsStr>],
    sets: &[(impl AsRef<OsStr>, impl AsRef<OsStr>)],
    removes: &[impl AsRef<OsStr>],
    timeout: std::time::Duration,
) -> Option<std::process::Output> {
    let mut command = std::process::Command::new(program);
    for arg in args {
        command.arg(arg);
    }
    for (key, value) in sets {
        command.env(key, value);
    }
    for key in removes {
        command.env_remove(key);
    }
    run_bounded_output_command(&mut command, timeout).ok()
}

/// One bounded tool invocation's failure, keeping apart the two outcomes
/// the `Option` runners fold together: a tool that could not start and
/// one that had to be killed at its deadline.
#[derive(Debug)]
pub enum BoundedToolError {
    /// The tool could not be started (missing binary, permission, or a
    /// pipe that could not be set up). Displays as the underlying I/O
    /// error, the text the unbounded `Command::output` callers already
    /// showed.
    Spawn {
        /// Tool that failed to start.
        tool: PathBuf,
        /// Underlying I/O failure.
        source: std::io::Error,
    },
    /// The tool overran its deadline and was killed and reaped.
    Timeout {
        /// Tool that was killed.
        tool: PathBuf,
        /// Deadline it overran.
        timeout: std::time::Duration,
    },
}

impl BoundedToolError {
    /// The tool this failure belongs to.
    #[must_use]
    pub fn tool(&self) -> &Path {
        match self {
            Self::Spawn { tool, .. } | Self::Timeout { tool, .. } => tool,
        }
    }
}

impl std::fmt::Display for BoundedToolError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // Bare I/O text: every caller's surrounding message already
            // names the tool it tried to run.
            Self::Spawn { source, .. } => write!(formatter, "{source}"),
            Self::Timeout { tool, timeout } => {
                write!(formatter, "{} timed out after {timeout:?}", tool.display())
            }
        }
    }
}

impl std::error::Error for BoundedToolError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn { source, .. } => Some(source),
            Self::Timeout { .. } => None,
        }
    }
}

/// Runs a fully configured `command`, capturing stdout/stderr, bounded by
/// `timeout`: on expiry the child is killed and reaped and
/// [`BoundedToolError::Timeout`] names the tool and the deadline. Unlike
/// the `Option` runners nothing is folded into an empty answer: a spawn
/// failure keeps its I/O error too. The command's program, arguments,
/// environment and working directory are kept; its own stdin/stdout/stderr
/// settings are replaced by the runner's pipes (stdin is null, both output
/// streams are captured).
///
/// # Errors
///
/// Returns [`BoundedToolError::Spawn`] when the tool cannot be started (or
/// its pipes cannot be set up) and [`BoundedToolError::Timeout`] when the
/// deadline expires first.
pub fn run_bounded_output_command(
    command: &mut std::process::Command,
    timeout: std::time::Duration,
) -> Result<std::process::Output, BoundedToolError> {
    let tool = PathBuf::from(command.get_program().to_os_string());
    let (run, _stdin_written) =
        run_bounded_inner(command, None, true, true, timeout).map_err(|failure| match failure {
            BoundedFailure::Spawn(source) => BoundedToolError::Spawn { tool, source },
            BoundedFailure::Timeout => BoundedToolError::Timeout { tool, timeout },
        })?;
    Ok(std::process::Output {
        status: run.status,
        stdout: run.stdout,
        stderr: run.stderr,
    })
}

/// One bounded invocation's status and captured streams (the unified
/// inner runner); the stdin-write verdict travels beside it so it can
/// be left out of this struct where no caller reads it.
struct BoundedRun {
    /// Process exit status.
    status: std::process::ExitStatus,
    /// Captured stdout bytes (empty when stdout was discarded).
    stdout: Vec<u8>,
    /// Captured stderr bytes (empty when stderr was discarded).
    stderr: Vec<u8>,
}

/// Why the bounded child runner produced no result.
enum BoundedFailure {
    /// The child could not be spawned, or a requested pipe was absent.
    Spawn(std::io::Error),
    /// The deadline expired; the child was killed and reaped.
    Timeout,
}

/// Collects one captured stream from its reader thread within
/// `remaining`: an expired deadline is a timeout, a reader that ended
/// without reporting is a setup failure.
fn drain_pipe(
    receiver: std::sync::mpsc::Receiver<Vec<u8>>,
    remaining: std::time::Duration,
) -> Result<Vec<u8>, BoundedFailure> {
    match receiver.recv_timeout(remaining) {
        Ok(bytes) => Ok(bytes),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(BoundedFailure::Timeout),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(BoundedFailure::Spawn(
            std::io::Error::other("pipe reader ended without reporting"),
        )),
    }
}

/// The one bounded runner every probe funnels through: spawn (with
/// `CREATE_NO_WINDOW` on Windows), optional stdin payload on a writer
/// thread, optional stdout/stderr capture on reader threads, and a
/// `try_wait` poll loop — all against a single deadline computed
/// before spawn, so the whole invocation (spawn, stdin write, pipe
/// reads, wait) is bounded by `timeout`. On expiry (or a pipe/thread
/// setup failure, or a failed post-exit pipe drain) the child is
/// killed and reaped and the failure says which. Pipe work runs on
/// helper threads reporting through channels, so a child or descendant
/// keeping a pipe open after exit cannot stall the caller past the
/// deadline. `capture_stdout`/`capture_stderr` select whether each
/// stream is drained (discarded streams go to `Stdio::null()`, so a
/// daemonized tool holding the pipe cannot delay the caller either,
/// and a stderr-filling child cannot deadlock against a full pipe
/// the caller never reads).
fn run_bounded_inner(
    command: &mut std::process::Command,
    stdin_payload: Option<&[u8]>,
    capture_stdout: bool,
    capture_stderr: bool,
    timeout: std::time::Duration,
) -> Result<(BoundedRun, bool), BoundedFailure> {
    use std::io::{Read, Write};
    use std::process::Stdio;
    use std::time::Instant;

    let deadline = Instant::now() + timeout;
    // Strip the clip-tool daemonize vars so a leaked launcher env
    // cannot turn a spawned helper into an undying daemon (the helper
    // sets them only on its own serving child; its nonce protocol is
    // defense in depth on top of this strip).
    command
        .env_remove("REIMS_CLIP_TOOL_DAEMON")
        .env_remove("REIMS_CLIP_TOOL_READY")
        .stdin(if stdin_payload.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(if capture_stdout {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(if capture_stderr {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn().map_err(BoundedFailure::Spawn)?;
    let (writer_tx, writer_rx) = std::sync::mpsc::channel();
    match stdin_payload {
        Some(bytes) => {
            let Some(mut stdin) = child.stdin.take() else {
                let _ = child.kill();
                let _ = child.wait();
                return Err(BoundedFailure::Spawn(std::io::Error::other(
                    "stdin pipe missing after spawn",
                )));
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
    let stdout_rx = if capture_stdout {
        let Some(mut stdout_pipe) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(BoundedFailure::Spawn(std::io::Error::other(
                "stdout pipe missing after spawn",
            )));
        };
        let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stdout_pipe.read_to_end(&mut bytes);
            let _ = stdout_tx.send(bytes);
        });
        Some(stdout_rx)
    } else {
        None
    };
    let stderr_rx = if capture_stderr {
        let Some(mut stderr_pipe) = child.stderr.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(BoundedFailure::Spawn(std::io::Error::other(
                "stderr pipe missing after spawn",
            )));
        };
        let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stderr_pipe.read_to_end(&mut bytes);
            let _ = stderr_tx.send(bytes);
        });
        Some(stderr_rx)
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
                    return Err(BoundedFailure::Timeout);
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(source) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(BoundedFailure::Spawn(source));
            }
        }
    };
    // Post-exit drains share the same absolute deadline: a descendant
    // holding a pipe open past it fails the invocation (the caller keeps
    // its fallback), while the stdin verdict degrades to `false` exactly
    // like the previous non-Windows runner.
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let stdout = match stdout_rx {
        Some(receiver) => drain_pipe(receiver, remaining())?,
        None => Vec::new(),
    };
    let stderr = match stderr_rx {
        Some(receiver) => drain_pipe(receiver, remaining())?,
        None => Vec::new(),
    };
    let stdin_written = writer_rx.recv_timeout(remaining()).unwrap_or(false);
    Ok((
        BoundedRun {
            status,
            stdout,
            stderr,
        },
        stdin_written,
    ))
}

/// One bounded tool invocation's outcome.
///
/// Compiled off Windows in production and everywhere under `test`, so
/// the stdin/stderr contract is exercised by tests on both hosts.
#[cfg(any(not(windows), test))]
#[cfg_attr(
    not(any(windows, target_os = "linux", test)),
    expect(
        dead_code,
        reason = "only the Linux probes and tests read captured stdout/stdin; other Unix hosts only check the status"
    )
)]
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
#[cfg(any(not(windows), test))]
pub(crate) fn run_bounded(
    tool: &Path,
    args: &[&str],
    payload: Option<&[u8]>,
    capture_stdout: bool,
    timeout: std::time::Duration,
) -> Option<ToolRun> {
    // The shared inner runner with this contract's option shape:
    // stdin payload piped (or null), stdout captured on request,
    // stderr discarded.
    let mut command = std::process::Command::new(tool);
    command.args(args);
    let (run, stdin_written) =
        run_bounded_inner(&mut command, payload, capture_stdout, false, timeout).ok()?;
    Some(ToolRun {
        status: run.status,
        stdout: run.stdout,
        stdin_written,
    })
}

/// Captures `tool args...` stdout on Linux, bounded by `timeout`;
/// `Some(bytes)` only on a successful exit.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn run_read_bounded(
    tool: &Path,
    args: &[&str],
    timeout: std::time::Duration,
) -> Option<Vec<u8>> {
    let run = run_bounded(tool, args, None, true, timeout)?;
    run.status.success().then_some(run.stdout)
}

#[cfg(test)]
mod tests {
    use super::{
        BoundedToolError, is_executable_file, run_bounded, run_bounded_output_command,
        run_read_bounded,
    };
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    /// A stub directory under the shared temp dir, unique to `tag` so
    /// parallel tests never share files (the clipboard tests' pattern;
    /// this crate has no `tempfile` dev-dependency).
    fn stub_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("reims-proc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("stub dir");
        dir
    }

    /// Drops a stub directory; best effort because a still-running
    /// (killed but not yet reaped by the OS) shim may hold a handle
    /// briefly on Windows.
    fn drop_stub_dir(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    fn write_stub(dir: &std::path::Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, b"stub").expect("stub file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("stub executable");
        }
        path
    }

    /// Writes an executable shim through the shared testkit helper:
    /// `.cmd` on Windows, a `0o755` script elsewhere.
    fn write_shim(dir: &Path, name: &str, windows_body: &str, unix_body: &str) -> PathBuf {
        reims_testkit::write_executable(dir, name, windows_body, unix_body)
    }

    #[test]
    fn is_executable_file_accepts_a_real_file_only() {
        let dir = stub_dir("exec-file");
        let stub = write_stub(&dir, "tool-stub");
        assert!(is_executable_file(&stub), "a stub file must count");
        assert!(!is_executable_file(&dir), "a directory must not count");
        assert!(
            !is_executable_file(&dir.join("no-such-file")),
            "a missing path must not count"
        );
        #[cfg(unix)]
        {
            // Without any execute bit the same file stops counting.
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o644))
                .expect("strip exec bit");
            assert!(
                !is_executable_file(&stub),
                "a non-executable file must not count"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The name-major PATH lookup over an injected PATH value: no test
    /// mutates the process environment, so parallel tests reading `PATH`
    /// can never observe a stub one.
    #[test]
    fn find_executable_searches_name_major_over_path() {
        use super::find_executable_in;

        // `beta` sits in the FIRST PATH entry, `alpha` only in the second:
        // name-major order means `alpha` (names[0]) still wins when both
        // are asked for.
        let first_dir = stub_dir("path-first");
        let second_dir = stub_dir("path-second");
        let beta = write_stub(&first_dir, "beta");
        let alpha = write_stub(&second_dir, "alpha");
        let path_var =
            std::env::join_paths([first_dir.clone(), second_dir.clone()]).expect("join PATH");

        assert_eq!(
            find_executable_in(&["alpha", "beta"], Some(&path_var)),
            Some(alpha),
            "names[0] anywhere beats names[1] first"
        );
        assert_eq!(find_executable_in(&["beta"], Some(&path_var)), Some(beta));
        assert_eq!(
            find_executable_in(&["reims-proc-no-such-tool"], Some(&path_var)),
            None
        );
        // No PATH value at all: nothing to search, no spawn.
        assert_eq!(find_executable_in(&["alpha"], None), None);
        let _ = std::fs::remove_dir_all(&first_dir);
        let _ = std::fs::remove_dir_all(&second_dir);
    }

    /// The process-wide hook slot has exactly one owner; dropping the guard
    /// hands it to the next one.
    #[test]
    fn the_single_instance_guard_admits_one_owner_and_releases_on_drop() {
        use super::SingleInstance;

        static SLOT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let first = SingleInstance::acquire(&SLOT).expect("first owner");
        assert!(
            SingleInstance::acquire(&SLOT).is_none(),
            "a second owner must be refused, not overwrite the first"
        );
        drop(first);
        let next = SingleInstance::acquire(&SLOT).expect("slot released");
        drop(next);
    }

    #[test]
    fn powershell_single_quoted_doubles_embedded_quotes() {
        use super::powershell_single_quoted;
        assert_eq!(powershell_single_quoted("a'b"), "'a''b'");
        assert_eq!(powershell_single_quoted("plain"), "'plain'");
        assert_eq!(powershell_single_quoted(""), "''");
    }

    #[test]
    fn elevation_helper_names_a_known_helper() {
        use super::elevation_helper;
        assert!(
            matches!(elevation_helper(), "pkexec" | "sudo"),
            "{}",
            elevation_helper()
        );
    }

    /// The stdin contract, now compiled on both hosts: the payload
    /// reaches the child, stdout carries the child's answer, and the
    /// writer verdict reports the completed write.
    #[test]
    fn run_bounded_feeds_stdin_and_captures_stdout() {
        let dir = stub_dir("stdin-echo");
        let shim = write_shim(
            &dir,
            "echo-stdin",
            "@echo off\r\nmore\r\necho marker\r\n",
            "#!/bin/sh\ncat\necho marker\n",
        );
        let run = run_bounded(
            &shim,
            &[],
            Some(b"hello stdin\n"),
            true,
            Duration::from_secs(30),
        )
        .expect("the shim runs");
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert!(run.status.success(), "the shim exits 0: {stdout}");
        assert!(run.stdin_written, "the whole payload was written");
        assert!(stdout.contains("hello stdin"), "stdin was echoed: {stdout}");
        assert!(
            stdout.contains("marker"),
            "the shim ran to the end: {stdout}"
        );
        drop_stub_dir(&dir);
    }

    /// A non-zero exit still yields the run (callers decide), while the
    /// success-only `run_read_bounded` wrapper drops its stdout.
    #[test]
    fn run_bounded_reports_a_nonzero_exit_and_run_read_bounded_rejects_it() {
        let dir = stub_dir("nonzero");
        let shim = write_shim(
            &dir,
            "fail",
            "@echo off\r\necho partial\r\nexit /b 3\r\n",
            "#!/bin/sh\necho partial\nexit 3\n",
        );
        let run =
            run_bounded(&shim, &[], None, true, Duration::from_secs(30)).expect("the shim runs");
        assert_eq!(run.status.code(), Some(3));
        assert!(
            run.stdin_written,
            "no stdin payload counts as a completed write"
        );
        assert!(
            String::from_utf8_lossy(&run.stdout).contains("partial"),
            "stdout is captured even on failure"
        );
        assert_eq!(
            run_read_bounded(&shim, &[], Duration::from_secs(30)),
            None,
            "a non-zero exit must not surface as a read"
        );
        drop_stub_dir(&dir);
    }

    /// `run_bounded` never captures stderr: a noisy child cannot leak
    /// its diagnostics into the stdout the probes parse.
    #[test]
    fn run_bounded_discards_stderr() {
        let dir = stub_dir("stderr");
        let shim = write_shim(
            &dir,
            "noisy",
            "@echo off\r\necho noise 1>&2\r\necho done\r\n",
            "#!/bin/sh\necho noise >&2\necho done\n",
        );
        let run =
            run_bounded(&shim, &[], None, true, Duration::from_secs(30)).expect("the shim runs");
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert!(stdout.contains("done"), "{stdout}");
        assert!(
            !stdout.contains("noise"),
            "stderr must not be captured: {stdout}"
        );
        drop_stub_dir(&dir);
    }

    /// A wedged tool (or one that never reads its stdin) is killed at
    /// the deadline and answers `None`; the call cannot outlive it by
    /// more than the kill/reap.
    #[test]
    fn run_bounded_kills_a_wedged_tool_at_the_timeout() {
        let dir = stub_dir("timeout");
        let shim = write_shim(
            &dir,
            "slow",
            "@echo off\r\nping -n 11 127.0.0.1 >nul\r\n",
            "#!/bin/sh\nsleep 10\n",
        );
        let started = Instant::now();
        let run = run_bounded(&shim, &[], None, false, Duration::from_millis(200));
        assert!(run.is_none(), "a wedged tool must hit the timeout");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the deadline bounds the call, took {:?}",
            started.elapsed()
        );
        drop_stub_dir(&dir);
    }

    /// The timeout also bounds a child that ignores a piped stdin.
    #[test]
    fn run_bounded_times_out_a_child_that_ignores_stdin() {
        let dir = stub_dir("timeout-stdin");
        let shim = write_shim(
            &dir,
            "slow-stdin",
            "@echo off\r\nping -n 11 127.0.0.1 >nul\r\n",
            "#!/bin/sh\nsleep 10\n",
        );
        let run = run_bounded(
            &shim,
            &[],
            Some(b"payload"),
            false,
            Duration::from_millis(200),
        );
        assert!(run.is_none(), "the deadline still bounds stdin writers");
        drop_stub_dir(&dir);
    }

    /// `run_read_bounded` answers the captured stdout on success.
    #[test]
    fn run_read_bounded_returns_stdout_on_success() {
        let dir = stub_dir("read");
        let shim = write_shim(
            &dir,
            "print",
            "@echo off\r\necho payload\r\n",
            "#!/bin/sh\necho payload\n",
        );
        let stdout = run_read_bounded(&shim, &[], Duration::from_secs(30))
            .expect("a successful read is captured");
        assert!(
            String::from_utf8_lossy(&stdout).contains("payload"),
            "{}",
            String::from_utf8_lossy(&stdout)
        );
        drop_stub_dir(&dir);
    }

    /// Spawn failure is the same honest `None` as a timeout (callers
    /// keep their fallback answer for both).
    #[test]
    fn run_bounded_answers_none_when_the_tool_is_missing() {
        let missing = std::env::temp_dir().join("reims-proc-no-such-tool-exec");
        assert!(run_bounded(&missing, &[], None, true, Duration::from_secs(1)).is_none());
        assert!(run_read_bounded(&missing, &[], Duration::from_secs(1)).is_none());
    }

    /// The checked runner keeps both captured streams and the exit
    /// status, so routing an `output()` call through it loses nothing
    /// on a healthy child.
    #[test]
    fn run_bounded_output_command_round_trips_stdout_stderr_and_status() {
        let dir = stub_dir("checked-output");
        let shim = write_shim(
            &dir,
            "chatty",
            "@echo off\r\necho out-line\r\necho err-line 1>&2\r\n",
            "#!/bin/sh\necho out-line\necho err-line >&2\n",
        );
        let output = run_bounded_output_command(
            &mut std::process::Command::new(&shim),
            Duration::from_secs(30),
        )
        .expect("the shim runs");
        assert!(output.status.success(), "{:?}", output.status);
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("out-line"),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("err-line"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        drop_stub_dir(&dir);
    }

    /// A wedged child is killed at the deadline and reported as a
    /// timeout naming the tool and the deadline it overran.
    #[test]
    fn run_bounded_output_command_reports_timeout_with_tool_and_deadline() {
        let dir = stub_dir("checked-timeout");
        let shim = write_shim(
            &dir,
            "slow",
            "@echo off\r\nping -n 11 127.0.0.1 >nul\r\n",
            "#!/bin/sh\nsleep 10\n",
        );
        let timeout = Duration::from_millis(200);
        let started = Instant::now();
        let error = run_bounded_output_command(&mut std::process::Command::new(&shim), timeout)
            .expect_err("a wedged tool must hit the timeout");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the deadline bounds the call, took {:?}",
            started.elapsed()
        );
        match error {
            BoundedToolError::Timeout {
                tool,
                timeout: reported,
            } => {
                assert_eq!(tool, shim);
                assert_eq!(reported, timeout);
            }
            other => panic!("expected a timeout, got {other:?}"),
        }
        drop_stub_dir(&dir);
    }

    /// A tool that cannot start keeps its I/O error instead of being
    /// folded into the timeout answer.
    #[test]
    fn run_bounded_output_command_reports_spawn_failure_with_the_tool() {
        let missing = std::env::temp_dir().join("reims-proc-no-such-tool-checked");
        let error = run_bounded_output_command(
            &mut std::process::Command::new(&missing),
            Duration::from_secs(1),
        )
        .expect_err("a missing tool cannot run");
        match error {
            BoundedToolError::Spawn { tool, .. } => assert_eq!(tool, missing),
            other => panic!("expected a spawn failure, got {other:?}"),
        }
    }

    /// The timeout text names the tool and the deadline; the spawn text
    /// stays the bare I/O message callers already showed.
    #[test]
    fn bounded_tool_error_text_names_a_timeout_only() {
        let timeout = BoundedToolError::Timeout {
            tool: PathBuf::from("reims-util"),
            timeout: Duration::from_secs(600),
        };
        let text = timeout.to_string();
        assert!(text.contains("reims-util"), "{text}");
        assert!(text.contains("600s"), "{text}");
        assert_eq!(timeout.tool(), Path::new("reims-util"));

        let spawn = BoundedToolError::Spawn {
            tool: PathBuf::from("qemu-img"),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "not found"),
        };
        assert_eq!(spawn.to_string(), "not found");
        assert_eq!(spawn.tool(), Path::new("qemu-img"));
    }
}
