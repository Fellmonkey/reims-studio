//! Formatting helpers for captured child-process output (D4).

use std::process::Output;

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
