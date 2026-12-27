//! Wayland delegation: translate an invocation to the equivalent
//! `wl-copy`/`wl-paste` call and `exec` it. Used only when no X server is
//! reachable (pure Wayland): with XWayland the native X11 backend runs instead.

use std::path::PathBuf;

use crate::args::{Mode, ParsedArgs};

/// The wl tool + args equivalent to `parsed`, for Wayland delegation:
/// `wl-copy` for writes, `wl-paste` for reads/listings, `--primary`
/// when the PRIMARY selection was requested. `None` for
/// help/version and for selections wl-clipboard has no flag for
/// (anything but CLIPBOARD/PRIMARY) — those fall through to X11.
pub(crate) fn wayland_delegation(parsed: &ParsedArgs) -> Option<(&'static str, Vec<String>)> {
    let primary: &[&str] = if parsed.selection == "PRIMARY" {
        &["--primary"]
    } else if parsed.selection == "CLIPBOARD" {
        &[]
    } else {
        return None;
    };
    let mut args: Vec<String> = primary.iter().map(|flag| (*flag).to_string()).collect();
    match parsed.mode {
        Mode::Write => {
            args.push("--type".to_string());
            args.push(parsed.mime.clone());
            Some(("wl-copy", args))
        }
        Mode::Read => {
            args.push("-t".to_string());
            args.push(parsed.mime.clone());
            Some(("wl-paste", args))
        }
        Mode::ListTargets => {
            args.push("--list-types".to_string());
            Some(("wl-paste", args))
        }
        Mode::Help | Mode::Version => None,
    }
}

/// Whether `path` is a regular file that could be executed: any
/// execute bit on Unix, mere existence as a file elsewhere. Mirrors
/// `reims-platform`'s `proc::is_executable_file` (kept local: this
/// crate takes no workspace-internal dependencies).
fn is_executable_file(path: &std::path::Path) -> bool {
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

/// First executable `name` on the process `PATH`.
pub(crate) fn find_on_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Whether this process is the spawned serving child.
pub(crate) fn is_daemon_child() -> bool {
    std::env::var_os(crate::DAEMON_ENV).is_some_and(|value| value == "1")
}

/// Runs the wl tool `path` with `args`, replacing this process where
/// the platform allows (`exec` on Unix — wl-copy keeps its own
/// daemonization, stdin/stdout inherited). Only returns on failure
/// to exec; callers then fall through to the X11 path.
#[cfg(unix)]
pub(crate) fn exec_wayland_tool(
    path: &std::path::Path,
    args: &[String],
) -> Result<i32, std::io::Error> {
    use std::os::unix::process::CommandExt;
    let error = std::process::Command::new(path).args(args).exec();
    Err(error)
}

/// Non-Unix fallback for [`exec_wayland_tool`]: spawn, inherit
/// stdin/stdout/stderr, wait, propagate the exit code.
#[cfg(not(unix))]
pub(crate) fn exec_wayland_tool(
    path: &std::path::Path,
    args: &[String],
) -> Result<i32, std::io::Error> {
    let mut child = std::process::Command::new(path).args(args).spawn()?;
    let status = child.wait()?;
    Ok(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::wayland_delegation;
    use crate::args::{Mode, ParsedArgs};

    fn parsed(mode: Mode, selection: &str, mime: &str) -> ParsedArgs {
        ParsedArgs {
            mode,
            selection: selection.to_string(),
            mime: mime.to_string(),
        }
    }

    #[test]
    fn wayland_delegation_translates_xclip_spellings_to_wl_spellings() {
        let write = parsed(Mode::Write, "CLIPBOARD", "text/uri-list");
        assert_eq!(
            wayland_delegation(&write),
            Some((
                "wl-copy",
                vec!["--type".to_string(), "text/uri-list".to_string()]
            ))
        );
        let read = parsed(Mode::Read, "CLIPBOARD", "image/png");
        assert_eq!(
            wayland_delegation(&read),
            Some(("wl-paste", vec!["-t".to_string(), "image/png".to_string()]))
        );
        let list = parsed(Mode::ListTargets, "CLIPBOARD", "TARGETS");
        assert_eq!(
            wayland_delegation(&list),
            Some(("wl-paste", vec!["--list-types".to_string()]))
        );
        let primary = parsed(Mode::Read, "PRIMARY", "text/plain");
        assert_eq!(
            wayland_delegation(&primary),
            Some((
                "wl-paste",
                vec![
                    "--primary".to_string(),
                    "-t".to_string(),
                    "text/plain".to_string()
                ]
            ))
        );
    }

    #[test]
    fn wayland_delegation_declines_other_selections_and_meta_modes() {
        let secondary = parsed(Mode::Write, "SECONDARY", "text/plain");
        assert_eq!(wayland_delegation(&secondary), None);
        assert_eq!(
            wayland_delegation(&parsed(Mode::Help, "CLIPBOARD", "")),
            None
        );
    }
}
