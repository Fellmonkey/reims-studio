//! Formatting helpers for captured child-process output (D4), plus the two
//! process/file leaf helpers every host-probing module shares (D2): hiding
//! the console of GUI-spawned children and parsing one-line host files.
//! Keeping them here makes `output` the leaf both `host_facts` and
//! `host_setup` may depend on without depending on each other.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Hides the console for child processes started from a GUI application.
pub(crate) fn no_console_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(not(windows))]
    // The parameter only matters for the Windows console flag above.
    let _ = command;
}

/// Reads a one-line host file and parses its trimmed contents.
///
/// Missing files and unparseable values both mean "this fact is unknown", so
/// callers keep their own default instead of failing the probe.
pub(crate) fn read_trim_parse<T: std::str::FromStr>(path: impl AsRef<Path>) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    text.trim().parse().ok()
}

fn text(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(bytes)
}

/// stdout followed by stderr, untrimmed; tools split messages between them.
pub(crate) fn combined(output: &Output) -> String {
    format!("{}{}", text(&output.stdout), text(&output.stderr))
}

/// Trimmed stdout of a successful command.
pub(crate) fn stdout(output: &Output) -> String {
    text(&output.stdout).trim().to_owned()
}

/// Trimmed stderr.
pub(crate) fn stderr(output: &Output) -> String {
    text(&output.stderr).trim().to_owned()
}

/// Per-probe budget for host-fact commands: a healthy probe answers in
/// milliseconds-to-seconds, so 10 s only fires on a wedged tool; the
/// caller then keeps its honest-unknown default.
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Runs `program args...` capturing stdout/stderr, bounded by `timeout`:
/// on expiry the child is killed and reaped and `None` is returned.
/// Pipe reads run on helper threads reporting through channels, so a
/// child filling a pipe buffer cannot deadlock the poll loop (the
/// unbounded `Command::output` this replaces could hang forever on a
/// wedged `xrandr` or PowerShell).
pub(crate) fn run_bounded(program: &str, args: &[&str], timeout: Duration) -> Option<Output> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_console_window(&mut command);
    let mut child = command.spawn().ok()?;
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    let mut stdout_pipe = child.stdout.take()?;
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut bytes);
        let _ = stdout_tx.send(bytes);
    });
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    let mut stderr_pipe = child.stderr.take()?;
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut bytes);
        let _ = stderr_tx.send(bytes);
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    let stdout = stdout_rx.recv_timeout(remaining).ok()?;
    let stderr = stderr_rx.recv_timeout(remaining).ok()?;
    Some(Output {
        status,
        stdout,
        stderr,
    })
}

/// Trimmed stdout of a successful bounded run; `None` on spawn failure,
/// timeout, or nonzero exit — the probe-unknown answer.
pub(crate) fn run_trimmed(program: &str, args: &[&str]) -> Option<String> {
    let output = run_bounded(program, args, PROBE_TIMEOUT)?;
    output.status.success().then(|| stdout(&output))
}

/// Trimmed stderr, or the exit status when the command printed nothing.
pub(crate) fn detail(output: &Output) -> String {
    let text = stderr(output);
    if text.is_empty() {
        format!("exit status {}", output.status)
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::{combined, detail, run_bounded, run_trimmed, stderr, stdout};
    use std::process::Output;
    use std::time::Duration;

    fn fake_output(stdout: &[u8], stderr: &[u8]) -> Output {
        // A real exit status needs a child; borrow this test binary's own
        // `--list` run would be heavy here, so build the status from a
        // trivially spawned `true`-equivalent via the current exe.
        let status = std::process::Command::new(std::env::current_exe().expect("current exe"))
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("spawn status probe");
        Output {
            status,
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
        }
    }

    #[test]
    fn stdout_trims_and_combined_keeps_both_streams_untrimmed() {
        let output = fake_output(b"  hello\n", b"  warn\n");
        assert_eq!(stdout(&output), "hello");
        assert_eq!(stderr(&output), "warn");
        assert_eq!(combined(&output), "  hello\n  warn\n");
        assert_eq!(detail(&output), "warn");
    }

    #[test]
    fn detail_falls_back_to_exit_status_when_stderr_is_empty() {
        let output = fake_output(b"out", b"");
        assert!(detail(&output).starts_with("exit status"), "{output:?}");
    }

    #[test]
    fn run_bounded_reports_a_missing_program_as_none() {
        assert!(
            run_bounded(
                "reims-studio-nonexistent-probe-program",
                &[],
                Duration::from_secs(5)
            )
            .is_none()
        );
        assert!(run_trimmed("reims-studio-nonexistent-probe-program", &[]).is_none());
    }
}
