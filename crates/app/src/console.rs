//! Windows console handling for the headless launcher modes.
//!
//! The GUI binary uses the Windows GUI subsystem so Explorer does not open a
//! terminal window. The `--check`, `--e2e` and `--help` modes still need a
//! console: when started from a shell with inherited pipes no action is needed,
//! otherwise we attach to the parent console or allocate one.

// SAFETY scope: console attachment runs once, on the main thread, before the
// first standard I/O call of a headless mode.
#![allow(unsafe_code, reason = "attach a console before the first stdio use")]

/// Whether a `GetStdHandle` result means "no standard handle".
///
/// `GetStdHandle` returns `NULL` when there is no standard handle at all
/// (the GUI-subsystem launch case) and `INVALID_HANDLE_VALUE` on some
/// failures; both must count as missing, or the attach/allocate below is
/// skipped and the first `println!` panics. Takes the handle as `isize`
/// (`NULL` is `0`, `INVALID_HANDLE_VALUE` is `-1`) so the rule is a pure
/// predicate the tests can table-check on every host.
#[cfg_attr(
    not(any(windows, test)),
    expect(
        dead_code,
        reason = "only the Windows console attach uses it in production; compiled everywhere so tests cover it"
    )
)]
fn handle_is_missing(handle: isize) -> bool {
    handle == 0 || handle == -1
}

/// Makes standard output and error visible to a headless CLI invocation.
#[cfg(windows)]
pub fn attach_for_cli() {
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AllocConsole, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };

    unsafe {
        // Inherited pipes (CI, shell redirection, tests) are already valid;
        // a missing handle is either NULL or INVALID_HANDLE_VALUE.
        let stdout = GetStdHandle(STD_OUTPUT_HANDLE);
        if handle_is_missing(stdout as isize) && AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            // Nothing can be printed if allocation fails; the exit code still
            // reports the check result.
            let _ = AllocConsole();
        }
    }
}

/// No-op on non-Windows hosts, where the terminal is always available.
#[cfg(not(windows))]
pub fn attach_for_cli() {}

#[cfg(test)]
mod tests {
    use super::handle_is_missing;

    /// `GetStdHandle` spells "no handle" two ways depending on the failure:
    /// NULL (no standard handle) and INVALID_HANDLE_VALUE (-1). Both must be
    /// treated as missing; a real handle is not.
    #[test]
    fn a_missing_std_handle_covers_null_and_invalid_handle_value() {
        for handle in [0_isize, -1] {
            assert!(handle_is_missing(handle), "{handle} is a missing handle");
        }
        for handle in [1_isize, 4, 12, 0x1234] {
            assert!(
                !handle_is_missing(handle),
                "{handle} is a real handle and must not trigger attach/allocate"
            );
        }
    }
}
