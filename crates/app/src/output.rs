//! Formatting helpers for captured child-process output (D4), plus the two
//! process/file leaf helpers every host-probing module shares (D2): hiding
//! the console of GUI-spawned children and parsing one-line host files.
//! Keeping them here makes `output` the leaf both `host_facts` and
//! `host_setup` may depend on without depending on each other.

use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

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
    reims_platform::run_bounded_output(program, args, timeout)
}

/// Trimmed stdout of a successful bounded run; `None` on spawn failure,
/// timeout, or nonzero exit — the probe-unknown answer.
pub(crate) fn run_trimmed(program: &str, args: &[&str]) -> Option<String> {
    let output = run_bounded(program, args, PROBE_TIMEOUT)?;
    output.status.success().then(|| stdout(&output))
}

/// Outer budget for a `gdbus call` probe: `gdbus` itself gets an inner
/// `--timeout 2`, and this 3 s bound kills and reaps it if that answer
/// never arrives; the caller then keeps its probe-unknown fallback.
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "only the Linux gdbus probes use it")
)]
pub(crate) const GDBUS_TIMEOUT: Duration = Duration::from_secs(3);

/// Arguments for the shared session-bus probe shape:
/// `gdbus call --timeout 2 --session --dest <dest> --object-path
/// <object_path> --method <method> <extra_args...>`.
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "only the Linux gdbus probes call it, tested everywhere"
    )
)]
pub(crate) fn gdbus_call_args(
    dest: &str,
    object_path: &str,
    method: &str,
    extra_args: &[&str],
) -> Vec<String> {
    let mut args = vec![
        "call".to_owned(),
        "--timeout".to_owned(),
        "2".to_owned(),
        "--session".to_owned(),
        "--dest".to_owned(),
        dest.to_owned(),
        "--object-path".to_owned(),
        object_path.to_owned(),
        "--method".to_owned(),
        method.to_owned(),
    ];
    args.extend(extra_args.iter().copied().map(str::to_owned));
    args
}

/// Runs one bounded session-bus `gdbus call` probe via [`run_bounded`]
/// with [`GDBUS_TIMEOUT`], returning the lossy (untrimmed) stdout on a
/// successful exit — `None` on spawn failure, timeout, or nonzero exit,
/// the probe-unknown answer the portal and tray-watcher callers already
/// fall back from.
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "only the Linux gdbus probes call it")
)]
pub(crate) fn run_gdbus(
    dest: &str,
    object_path: &str,
    method: &str,
    extra_args: &[&str],
) -> Option<String> {
    let args = gdbus_call_args(dest, object_path, method, extra_args);
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run_bounded("gdbus", &arg_refs, GDBUS_TIMEOUT)?;
    output
        .status
        .success()
        .then(|| text(&output.stdout).into_owned())
}

/// Trimmed `text`, or `exit status <status>` when the text is empty
/// after trimming — the failure-detail shape every caller that already
/// holds raw captured text (not an [`Output`]) spells identically.
pub(crate) fn detail_text(text: &str, status: &std::process::ExitStatus) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        format!("exit status {status}")
    } else {
        trimmed.to_owned()
    }
}

/// Trimmed stderr, or the exit status when the command printed nothing.
pub(crate) fn detail(output: &Output) -> String {
    detail_text(&text(&output.stderr), &output.status)
}

#[cfg(test)]
mod tests {
    use super::{
        GDBUS_TIMEOUT, combined, detail, detail_text, gdbus_call_args, run_bounded, run_trimmed,
        stderr, stdout,
    };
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
        // `detail_text` is the same shape over raw captured text.
        assert_eq!(detail_text("  boom\n", &output.status), "boom");
        assert_eq!(
            detail_text("  \n", &output.status),
            format!("exit status {}", output.status)
        );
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

    #[test]
    fn gdbus_call_args_build_the_shared_session_call_shape() {
        // Outer bound sits just past gdbus's inner `--timeout 2`.
        assert_eq!(GDBUS_TIMEOUT, Duration::from_secs(3));

        // Portal appearance probe (appearance.rs).
        assert_eq!(
            gdbus_call_args(
                "org.freedesktop.portal.Desktop",
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Settings.Read",
                &["org.freedesktop.appearance", "color-scheme"],
            ),
            [
                "call",
                "--timeout",
                "2",
                "--session",
                "--dest",
                "org.freedesktop.portal.Desktop",
                "--object-path",
                "/org/freedesktop/portal/desktop",
                "--method",
                "org.freedesktop.portal.Settings.Read",
                "org.freedesktop.appearance",
                "color-scheme",
            ]
        );

        // Tray watcher probe (tray.rs).
        assert_eq!(
            gdbus_call_args(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus.NameHasOwner",
                &["org.kde.StatusNotifierWatcher"],
            ),
            [
                "call",
                "--timeout",
                "2",
                "--session",
                "--dest",
                "org.freedesktop.DBus",
                "--object-path",
                "/org/freedesktop/DBus",
                "--method",
                "org.freedesktop.DBus.NameHasOwner",
                "org.kde.StatusNotifierWatcher",
            ]
        );

        // No extra arguments: just the ten setup tokens.
        assert_eq!(
            gdbus_call_args(
                "org.example.Dest",
                "/org/example",
                "org.example.Method",
                &[]
            ),
            [
                "call",
                "--timeout",
                "2",
                "--session",
                "--dest",
                "org.example.Dest",
                "--object-path",
                "/org/example",
                "--method",
                "org.example.Method",
            ]
        );
    }
}
