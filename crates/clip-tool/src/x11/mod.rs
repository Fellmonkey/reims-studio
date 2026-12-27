//! X11 backend (Linux only): selection owner loop for writes, a
//! `ConvertSelection` client for reads/listings. See the crate docs
//! for the daemonize/readiness protocol and the INCR limits.
//!
//! `conn` and `read` need `x11rb` and are Linux-only; `daemon` also
//! holds the pure ready-file nonce helpers, so the module is compiled
//! for tests on other platforms too (see `daemon`).

#[cfg(target_os = "linux")]
mod conn;
mod daemon;
#[cfg(target_os = "linux")]
mod read;
#[cfg(any(target_os = "linux", test))]
mod read_state;

#[cfg(target_os = "linux")]
use crate::args::{Mode, ParsedArgs};
#[cfg(target_os = "linux")]
use crate::wayland::is_daemon_child;

/// Whether an X server `$DISPLAY` names accepts a connection; the native
/// backend is then preferred even under Wayland (XWayland bridges the
/// selection without mapping a focus-stealing helper window).
#[cfg(target_os = "linux")]
pub(crate) fn reachable() -> bool {
    conn::reachable()
}

/// Entry point for the X11 backend; maps the result to exit codes.
#[cfg(target_os = "linux")]
pub(crate) fn run(parsed: &ParsedArgs) -> i32 {
    let result = match parsed.mode {
        Mode::Write => {
            if is_daemon_child() {
                daemon::serve(parsed)
            } else {
                daemon::write_as_parent(parsed)
            }
        }
        Mode::Read | Mode::ListTargets => read::read_selection(parsed),
        Mode::Help | Mode::Version => Ok(()),
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("reims-clip-tool: {error}");
            1
        }
    }
}
