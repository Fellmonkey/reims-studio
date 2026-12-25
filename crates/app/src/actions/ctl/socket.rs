//! QMP socket paths, mirroring `reims-ctl`'s own placement: the socket a
//! start makes for a VM (in its directory where it fits, else in the
//! runtime directory under a hashed name) and the older in-directory
//! socket. Moved verbatim out of `ctl.rs`; the
//! `crate::actions::ctl::{qmp_socket_path, qmp_socket_for_dir}` paths
//! callers use are preserved by re-exports there.

use std::path::{Path, PathBuf};

use super::ctl_vm_dir;

/// The QMP socket name inside a VM's directory when older `reims-ctl`
/// builds put it there.
pub(super) const OWN_QMP_SOCKET: &str = "qmp.sock";

/// The longest path a Unix socket takes on this host, as `reims-ctl`
/// bounds it before letting QEMU listen: the shared
/// [`reims_core::units::MAX_UNIX_SOCKET_PATH`] bound every socket
/// placement in the workspace uses.
const SOCKET_PATH_MAX: usize = reims_core::units::MAX_UNIX_SOCKET_PATH;

/// 16 hex digits of the FNV-1a hash of `bytes`: `reims-ctl`'s socket name
/// in the runtime directory.
pub(super) fn hashed_socket_name(bytes: &[u8]) -> String {
    format!("{:016x}.qmp", reims_core::units::fnv1a(bytes))
}

/// The user id for the runtime directory fallback, without a libc
/// dependency: the loginuid on Linux, 0 elsewhere (the XDG runtime
/// directory is set on any normal Linux login, so the fallback path is
/// only a best effort there).
#[cfg(not(windows))]
fn user_id() -> u32 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(raw) = std::fs::read_to_string("/proc/self/loginuid") {
            return parse_user_id(Some(&raw));
        }
    }
    0
}

/// Parses a loginuid value; unreadable or unparseable text is uid 0.
#[cfg(not(windows))]
#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "only Linux reads the loginuid; the shared parser stays testable on every Unix host"
    )
)]
pub(super) fn parse_user_id(raw: Option<&str>) -> u32 {
    raw.and_then(|raw| raw.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

/// `reims-ctl`'s runtime directory on this host, mirroring its `paths`.
fn qmp_runtime_dir() -> PathBuf {
    #[cfg(windows)]
    {
        // `reims-ctl\run` in `%LOCALAPPDATA%`, never `%TEMP%` (a temp
        // cleaner can delete a running VM's socket there). A profile whose
        // local data path is not ASCII keeps the ASCII temp fallback, as in
        // `reims-ctl`: QEMU and Winsock would spell the socket differently.
        let short = qmp_short_runtime_dir();
        let Some(local) = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
        else {
            return short;
        };
        let ascii = |path: &Path| path.as_os_str().as_encoded_bytes().is_ascii();
        if ascii(&short) && !ascii(&local) {
            short
        } else {
            local.join("reims-ctl").join("run")
        }
    }
    #[cfg(not(windows))]
    {
        qmp_runtime_dir_in(
            std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
            std::env::var_os("TMPDIR").as_deref(),
            user_id(),
        )
    }
}

/// [`qmp_runtime_dir`] from explicit environment values, so tests never
/// depend on the developer's environment.
#[cfg(not(windows))]
pub(super) fn qmp_runtime_dir_in(
    xdg_runtime_dir: Option<&std::ffi::OsStr>,
    tmpdir: Option<&std::ffi::OsStr>,
    uid: u32,
) -> PathBuf {
    let tmp = tmpdir
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    // `xdg_runtime_dir` falls back to `tmp` exactly when the value is
    // absent or relative; only then does the uid suffix apply.
    let base = crate::fsutil::xdg_runtime_dir(xdg_runtime_dir, &tmp);
    if base == tmp && !xdg_runtime_dir.is_some_and(|value| Path::new(value).is_absolute()) {
        return tmp.join(format!("reims-ctl-{uid}"));
    }
    base.join("reims-ctl")
}

/// The short runtime directory for a socket path that leaves the runtime
/// directory no room, and where a `reims-ctl` before 2026-12-24 kept every
/// VM's socket on Windows.
fn qmp_short_runtime_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::temp_dir().join("reims-ctl")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(format!("/tmp/reims-ctl-{}", user_id()))
    }
}

/// The QMP socket a `reims-ctl` start makes for the VM in `dir`, mirroring
/// `Vm::qmp_socket_made`: on Windows always outside the VM's directory in
/// the runtime directory, named by the FNV-1a hash of the canonical
/// directory (a Unix socket there is a reparse point some filesystems
/// cannot hold); elsewhere the socket in the directory where its path
/// fits, else in the runtime directory.
pub(super) fn qmp_socket_made(dir: &Path, name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let _ = name;
        let spelled = crate::fsutil::canonical_or_self(dir);
        let hashed = hashed_socket_name(spelled.as_os_str().as_encoded_bytes());
        let in_runtime = qmp_runtime_dir().join(&hashed);
        if in_runtime.as_os_str().len() <= SOCKET_PATH_MAX {
            in_runtime
        } else {
            qmp_short_runtime_dir().join(hashed)
        }
    }
    #[cfg(not(windows))]
    {
        qmp_socket_made_at(dir, name, &qmp_runtime_dir(), &qmp_short_runtime_dir())
    }
}

/// The non-Windows socket choice with explicit runtime directories, so the
/// long-path branches are testable without touching the environment.
#[cfg(not(windows))]
pub(super) fn qmp_socket_made_at(dir: &Path, name: &str, runtime: &Path, short: &Path) -> PathBuf {
    let own = dir.join(OWN_QMP_SOCKET);
    if own.as_os_str().len() < 100 {
        return own;
    }
    let named = runtime.join(format!("{name}.qmp"));
    if named.as_os_str().len() <= SOCKET_PATH_MAX {
        return named;
    }
    let hashed = hashed_socket_name(name.as_bytes());
    let in_runtime = runtime.join(&hashed);
    if in_runtime.as_os_str().len() <= SOCKET_PATH_MAX {
        in_runtime
    } else {
        short.join(hashed)
    }
}

/// The QMP socket of the VM in `dir`: the one that is there, outside the
/// VM's directory where a current `reims-ctl` start makes it (or in the
/// `%TEMP%` runtime directory an earlier one used on Windows), else
/// `qmp.sock` in the directory where only that one is there (a VM an older
/// `reims-ctl` started, still running after an update).
pub(crate) fn qmp_socket_for_dir(dir: &Path, name: &str) -> PathBuf {
    let made = qmp_socket_made(dir, name);
    if std::fs::symlink_metadata(&made).is_ok() {
        return made;
    }
    #[cfg(windows)]
    {
        let _ = name;
        let spelled = crate::fsutil::canonical_or_self(dir);
        let hashed = hashed_socket_name(spelled.as_os_str().as_encoded_bytes());
        let earlier = qmp_short_runtime_dir().join(hashed);
        if earlier != made && std::fs::symlink_metadata(&earlier).is_ok() {
            return earlier;
        }
    }
    let _ = name;
    let own = dir.join(OWN_QMP_SOCKET);
    if made != own && std::fs::symlink_metadata(&own).is_ok() {
        own
    } else {
        made
    }
}

/// The QMP socket of `name`'s QEMU under the portable `root`.
pub(crate) fn qmp_socket_path(root: &Path, name: &str) -> PathBuf {
    qmp_socket_for_dir(&ctl_vm_dir(root, name), name)
}
