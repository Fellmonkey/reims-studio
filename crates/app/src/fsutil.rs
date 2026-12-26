//! Atomic replacement for user-visible configuration files.
//!
//! Writing in place can leave a truncated file after a crash or power loss.
//! A sibling temporary file plus `rename` makes the update all-or-nothing.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::{AppError, AppResult};

/// Poll cadence while waiting for a contended [`FileLock`].
const LOCK_POLL: Duration = Duration::from_millis(20);

/// An exclusive advisory lock on one file, held until dropped.
///
/// The lock is the OS's (`flock`/`LockFileEx` through std), so it excludes
/// other threads, other processes and other open file descriptions, and the
/// OS releases it when the holder exits however it exits. The lock file
/// itself is never deleted: removing a locked path lets a third process lock
/// a fresh inode while the old holder still owns the old one.
pub(crate) struct FileLock {
    file: std::fs::File,
}

impl FileLock {
    /// Tries once, without waiting: `Ok(None)` when another holder has the
    /// lock, the IO error when the lock file itself cannot be opened.
    pub(crate) fn try_acquire(path: &Path) -> std::io::Result<Option<Self>> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            // The lock file's bytes are irrelevant; never truncate a file
            // another holder may have open.
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { file })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => Err(error),
        }
    }

    /// Waits up to `wait` for the lock, polling; `Ok(None)` on timeout.
    pub(crate) fn acquire(path: &Path, wait: Duration) -> std::io::Result<Option<Self>> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some(lock) = Self::try_acquire(path)? {
                return Ok(Some(lock));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(LOCK_POLL);
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        // Closing the file releases the lock anyway; unlocking first keeps
        // the release explicit and the held field read.
        let _ = self.file.unlock();
    }
}

/// Serializes `value` as TOML and replaces `path` atomically.
///
/// # Errors
///
/// Returns the serialization or atomic-write failure.
pub(crate) fn write_toml<T: serde::Serialize>(path: &Path, value: &T) -> AppResult<()> {
    let text = toml::to_string(value)?;
    write_atomic(path, text.as_bytes()).map_err(AppError::io)
}

/// Replaces `path` with `contents`, leaving the old file intact on failure.
///
/// The implementation is core's (`reims_core::fsutil::write_atomic`),
/// shared with the platform crate; this wrapper keeps the app-local
/// call sites unchanged.
pub(crate) fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    reims_core::fsutil::write_atomic(path, contents)
}

/// Replaces `path` with `contents` atomically and owner-only (`0600` on
/// Unix): for bearer tokens and other credentials under the portable root.
pub(crate) fn write_atomic_private(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    reims_core::fsutil::write_atomic_private(path, contents)
}

/// `path` with `.{suffix}` appended: `disk.qcow2` + `compact.tmp` is
/// `disk.qcow2.compact.tmp`.
pub(crate) fn sibling_path(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}.{}", path.to_string_lossy(), suffix))
}

/// Writes `contents` to the staged sibling of `path` ([`sibling_path`] with
/// suffix `tmp`) and syncs it, returning the staged path without renaming it
/// into place.
///
/// Unlike [`write_atomic`] (whose temporary is `.{name}.tmp` and which renames
/// immediately), the staged name and the rename moment stay with the caller:
/// suspend's crash recovery looks for exactly `suspend.json.tmp` beside the
/// state file and publishes the pair state-first, so the metadata rename must
/// wait until the state rename has happened. The `sync_all` (which the old
/// hand-rolled staging writes lacked) only strengthens that durability; the
/// rename order itself is the caller's and is unchanged.
///
/// # Errors
///
/// Returns the create, write, or sync failure of the staged file.
pub(crate) fn stage_bytes(path: &Path, contents: &[u8]) -> std::io::Result<PathBuf> {
    let staged = sibling_path(path, "tmp");
    {
        let mut file = std::fs::File::create(&staged)?;
        file.write_all(contents)?;
        file.sync_all()?;
    }
    Ok(staged)
}

/// `path` canonicalized when it exists, else `path` itself: spelling
/// variants of an existing folder (relative vs absolute, symlinks) fold
/// to one path, while a not-yet-created folder keeps its given spelling.
pub(crate) fn canonical_or_self(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// An absolute `XDG_RUNTIME_DIR` value as a path, else `fallback` (the
/// temp directory at the call sites). A relative or empty value is
/// ignored, so a stray variable cannot scatter sockets into the working
/// directory.
#[cfg_attr(
    all(windows, not(test)),
    expect(
        dead_code,
        reason = "only non-Windows socket paths use it in production; tests cover it on Windows"
    )
)]
pub(crate) fn xdg_runtime_dir(value: Option<&std::ffi::OsStr>, fallback: &Path) -> PathBuf {
    value
        .filter(|value| Path::new(value).is_absolute())
        .map(PathBuf::from)
        .unwrap_or_else(|| fallback.to_path_buf())
}

/// Whether `dir` looks like a portable root: a sibling `settings.toml`, or
/// an `engines/` or `vms/` directory. `settings.toml` alone is the strongest
/// signal (the wizard writes it on first run); `engines/` and `vms/` cover a
/// fresh download before the wizard runs, where the executable and those
/// directories were extracted together.
pub(crate) fn is_portable_root(dir: &Path) -> bool {
    dir.join("settings.toml").is_file() || dir.join("engines").is_dir() || dir.join("vms").is_dir()
}

/// Absolute path of the running AppImage when launched through the AppImage
/// runtime (`APPIMAGE`), else `None`. An empty value is ignored. The mounted
/// executable itself lives under `/tmp/.mount_*` and changes on every launch,
/// so anything that must survive a restart (autostart entries, self-update
/// targets) has to use this path instead of `current_exe`.
pub(crate) fn appimage_path() -> Option<PathBuf> {
    appimage_path_from(std::env::var_os("APPIMAGE").as_deref())
}

/// Pure form of [`appimage_path`] over one environment value.
fn appimage_path_from(value: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    value.filter(|value| !value.is_empty()).map(PathBuf::from)
}

/// The executable path external integrations should launch: the AppImage
/// file when running from one, else the wrapper path supplied through
/// [`crate::constants::LAUNCH_TARGET_ENV`] (the Nix FHS wrapper), else the
/// current executable.
pub(crate) fn launch_target() -> std::io::Result<PathBuf> {
    let wrapper = std::env::var_os(crate::constants::LAUNCH_TARGET_ENV);
    launch_target_from(appimage_path(), wrapper.as_deref(), std::env::current_exe)
}

/// Resolution order of [`launch_target`], with the wrapper override as one
/// environment value; an empty override is ignored.
fn launch_target_from(
    appimage: Option<PathBuf>,
    wrapper: Option<&std::ffi::OsStr>,
    current_exe: impl FnOnce() -> std::io::Result<PathBuf>,
) -> std::io::Result<PathBuf> {
    if let Some(appimage) = appimage {
        return Ok(appimage);
    }
    if let Some(wrapper) = wrapper.filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(wrapper));
    }
    current_exe()
}

/// The portable root, resolved in order: `$REIMS_PORTABLE_DIR` when set (see
/// [`crate::constants::PORTABLE_DIR_ENV`], kept verbatim even when relative),
/// else the executable's directory when it [`is_portable_root`], else the
/// current directory. The executable-relative step matters for menu launches
/// (a `.desktop` entry without `Path=` starts in `$HOME`, and the portable
/// folder sits beside the executable, not in the working directory). Only
/// the executable's own directory is probed, never its ancestors, so
/// `cargo run` (executable under `target/debug/`) and tests are unaffected.
/// A failed `current_exe()` skips straight to the current directory.
pub(crate) fn portable_root() -> PathBuf {
    let env = std::env::var_os(crate::constants::PORTABLE_DIR_ENV);
    let exe = std::env::current_exe().ok();
    let exe_dir = exe.as_deref().and_then(Path::parent);
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    portable_root_from(env.as_deref(), exe_dir, &cwd)
}

/// The resolution order of [`portable_root`], with the environment, the
/// executable directory, and the current directory supplied by the caller.
fn portable_root_from(
    env: Option<&std::ffi::OsStr>,
    exe_dir: Option<&Path>,
    cwd: &Path,
) -> PathBuf {
    if let Some(root) = env {
        return PathBuf::from(root);
    }
    if let Some(dir) = exe_dir
        && is_portable_root(dir)
    {
        return dir.to_path_buf();
    }
    cwd.to_path_buf()
}

#[cfg(test)]
mod tests {
    use crate::fsutil::{
        FileLock, appimage_path_from, canonical_or_self, is_portable_root, launch_target_from,
        portable_root_from, sibling_path, stage_bytes, write_atomic, xdg_runtime_dir,
    };
    use std::path::{Path, PathBuf};

    #[test]
    fn a_file_lock_excludes_a_second_holder_until_dropped() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("nested").join("runtime.lock");
        let first = FileLock::try_acquire(&path)
            .expect("open the lock file")
            .expect("first holder");
        assert!(
            FileLock::try_acquire(&path)
                .expect("open the lock file")
                .is_none(),
            "a second holder is refused while the first is live"
        );
        assert!(
            FileLock::acquire(&path, std::time::Duration::from_millis(50))
                .expect("open the lock file")
                .is_none(),
            "the bounded wait gives up instead of blocking forever"
        );
        drop(first);
        assert!(
            FileLock::try_acquire(&path)
                .expect("open the lock file")
                .is_some(),
            "dropping the holder releases the lock"
        );
    }

    #[test]
    fn replaces_contents_and_leaves_no_temporary_file() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("settings.toml");
        std::fs::write(&path, "old").expect("seed");
        write_atomic(&path, b"new").expect("replace");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "new");
        let leftover: Vec<_> = std::fs::read_dir(directory.path())
            .expect("list")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover.is_empty());
    }

    #[test]
    fn sibling_path_appends_the_suffix_to_the_full_name() {
        assert_eq!(
            sibling_path(Path::new("disk.qcow2"), "compact.tmp"),
            Path::new("disk.qcow2.compact.tmp")
        );
        assert_eq!(
            sibling_path(Path::new("dir/suspend.json"), "tmp"),
            Path::new("dir/suspend.json.tmp")
        );
    }

    #[test]
    fn stage_bytes_writes_the_sibling_tmp_without_publishing() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("suspend.json");
        let staged = stage_bytes(&path, b"meta").expect("stage");
        assert_eq!(staged, sibling_path(&path, "tmp"));
        assert_eq!(std::fs::read(&staged).expect("read staged"), b"meta");
        assert!(!path.exists(), "staging must not publish the destination");
        // A second stage truncates instead of appending.
        stage_bytes(&path, b"x").expect("restage");
        assert_eq!(std::fs::read(&staged).expect("read staged"), b"x");
    }

    #[test]
    fn canonical_or_self_canonicalizes_existing_and_keeps_missing() {
        let directory = tempfile::tempdir().expect("temp dir");
        let existing = directory.path().join("here");
        std::fs::write(&existing, b"x").expect("seed");
        assert_eq!(
            canonical_or_self(&existing),
            std::fs::canonicalize(&existing).expect("canonical")
        );
        let missing = directory.path().join("not-there");
        assert_eq!(canonical_or_self(&missing), missing);
    }

    #[test]
    fn xdg_runtime_dir_requires_an_absolute_value() {
        let fallback = Path::new("/tmp/fallback");
        // The temp dir is absolute on every host (a bare `/run/user/1000`
        // is only rooted, not absolute, on Windows).
        let absolute = std::env::temp_dir();
        assert_eq!(
            xdg_runtime_dir(Some(absolute.as_os_str()), fallback),
            absolute
        );
        for invalid in ["relative/dir", "", ".", "run/user"] {
            assert_eq!(
                xdg_runtime_dir(Some(std::ffi::OsStr::new(invalid)), fallback),
                fallback.to_path_buf(),
                "{invalid:?} must fall back"
            );
        }
        assert_eq!(xdg_runtime_dir(None, fallback), fallback.to_path_buf());
    }

    #[test]
    fn is_portable_root_accepts_any_marker_combination() {
        // Every subset of {settings.toml, engines/, vms/}: only the empty
        // subset is not a portable root.
        for mask in 0u8..8 {
            let directory = tempfile::tempdir().expect("temp dir");
            let root = directory.path();
            if mask & 0b001 != 0 {
                std::fs::write(root.join("settings.toml"), "").expect("settings marker");
            }
            if mask & 0b010 != 0 {
                std::fs::create_dir(root.join("engines")).expect("engines marker");
            }
            if mask & 0b100 != 0 {
                std::fs::create_dir(root.join("vms")).expect("vms marker");
            }
            assert_eq!(
                is_portable_root(root),
                mask != 0,
                "marker mask {mask:#05b} misclassified"
            );
        }
        // A missing directory is not a portable root either.
        assert!(!is_portable_root(Path::new("no-such-portable-root")));
    }

    #[test]
    fn is_portable_root_ignores_markers_of_the_wrong_kind() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        std::fs::create_dir(root.join("settings.toml")).expect("settings dir");
        std::fs::write(root.join("engines"), "").expect("engines file");
        std::fs::write(root.join("vms"), "").expect("vms file");
        assert!(!is_portable_root(root));
    }

    #[test]
    fn portable_root_from_env_wins_then_exe_dir_then_cwd() {
        let cwd = tempfile::tempdir().expect("cwd dir");
        let exe_dir = tempfile::tempdir().expect("exe dir");
        std::fs::write(exe_dir.path().join("settings.toml"), "").expect("seed portable exe dir");
        let bare_exe_dir = tempfile::tempdir().expect("bare exe dir");

        // (a) The env var wins over a portable exe dir, and is kept verbatim
        // even when relative.
        assert_eq!(
            portable_root_from(
                Some(std::ffi::OsStr::new("relative/root")),
                Some(exe_dir.path()),
                cwd.path()
            ),
            Path::new("relative/root")
        );
        // (b) Without the env var, a portable exe dir beats the cwd — the
        // menu-launch case, where the cwd is $HOME.
        assert_eq!(
            portable_root_from(None, Some(exe_dir.path()), cwd.path()),
            exe_dir.path()
        );
        // (c) A bare exe dir (e.g. target/debug under `cargo run`) and a
        // missing exe both fall back to the cwd.
        assert_eq!(
            portable_root_from(None, Some(bare_exe_dir.path()), cwd.path()),
            cwd.path()
        );
        assert_eq!(portable_root_from(None, None, cwd.path()), cwd.path());
    }

    #[test]
    fn appimage_path_ignores_empty_values_and_keeps_the_file_path() {
        assert_eq!(appimage_path_from(None), None);
        assert_eq!(appimage_path_from(Some(std::ffi::OsStr::new(""))), None);
        assert_eq!(
            appimage_path_from(Some(std::ffi::OsStr::new("/home/u/Reims.AppImage"))),
            Some(std::path::PathBuf::from("/home/u/Reims.AppImage"))
        );
    }

    #[test]
    fn launch_target_prefers_the_appimage_then_a_wrapper_path() {
        let fallback = || Ok(PathBuf::from("/proc/self/exe"));
        let appimage = PathBuf::from("/home/u/Reims.AppImage");
        let wrapper = std::ffi::OsStr::new("/nix/store/demo-reims-studio/bin/reims-studio");
        // An AppImage still wins over a wrapper override.
        assert_eq!(
            launch_target_from(Some(appimage.clone()), Some(wrapper), fallback)
                .expect("appimage wins"),
            appimage
        );
        // The Nix FHS wrapper points autostart at itself instead of the
        // inner store binary that current_exe() reports.
        assert_eq!(
            launch_target_from(None, Some(wrapper), fallback).expect("wrapper wins"),
            PathBuf::from(wrapper)
        );
        // Empty overrides are ignored and the current executable is used.
        assert_eq!(
            launch_target_from(None, Some(std::ffi::OsStr::new("")), fallback)
                .expect("empty override falls back"),
            PathBuf::from("/proc/self/exe")
        );
        assert_eq!(
            launch_target_from(None, None, fallback).expect("no override falls back"),
            PathBuf::from("/proc/self/exe")
        );
    }
}
