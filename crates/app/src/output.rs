//! Formatting helpers for captured child-process output (D4), plus the two
//! process/file leaf helpers every host-probing module shares (D2): hiding
//! the console of GUI-spawned children and parsing one-line host files.
//! Keeping them here makes `output` the leaf both `host_facts` and
//! `host_setup` may depend on without depending on each other.

use std::path::Path;
use std::process::{Command, Output};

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

/// Trimmed stderr, or the exit status when the command printed nothing.
pub(crate) fn detail(output: &Output) -> String {
    let text = stderr(output);
    if text.is_empty() {
        format!("exit status {}", output.status)
    } else {
        text
    }
}
