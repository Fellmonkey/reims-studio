//! Shared-folder roots, the mount tick and the HTTP share sync
//! (phase 2d): the shell agent's `~/ReimsShare[-id]` symlink layout,
//! the wedged-mount probe/flip machine and the manifest-diff sync
//! fallback, ported line-by-line from `guest-agent/clip-agent.sh`
//! (the source of truth). State formats are byte-identical to the
//! shell forms so the sh/Rust switch stays reversible mid-flight:
//! `mount-mode-<id>` (`webdav`|`sync`, no newline), the
//! `sync-<id>.state` TSV (`b64rel<TAB>local_mtime<TAB>local_size
//! <TAB>remote_mtime<TAB>remote_size`), `mount-probe-<id>.count`,
//! `mount-attempt-<id>` and the per-source `<name>.count.sync` /
//! `.count.mount` counter files.
//!
//! The hardlink-lock + mkdir-mutex + trash protocol (~400 lines of
//! shell) collapses to `flock` (or the platform byte-range lock) on
//! the same lock files (`sync.lock` / `mount.lock`): one agent runs
//! at a time during the transition and the lock dies with its
//! holder, so there are no stale-lock takeovers to reason about.
//! Lock files are never deleted — unlinking a locked path would let
//! a second opener lock a fresh inode underneath the holder.
//! Subprocesses the mount machine needs (`mount` listing, `ls`
//! probe, `mount_webdav` with its fd-3 credential descriptor,
//! `umount`/`diskutil`) all go through the crate's bounded runner
//! (the shell `run_bounded` shape) behind the [`MountBackend`]
//! seam, so tests drive the whole tick against a fake and never
//! touch a real mount.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::staged::base64_decode_line;
use super::{bump_counter_in, read_number_file, read_state_text};
use crate::bridge::{BridgeClient, percent_encode_path};

// The bounded subprocess runner and the POSIX cksum helpers
// live here (moved out of agent.rs for the workspace
// source-files line cap); agent.rs re-exports the cksum
// helpers and calls the runner for its report probes.

/// The outcome of one bounded subprocess run (the shell
/// `run_bounded` shapes mapped to Rust: `timed_out` is its rc 124,
/// `code` the child's own exit code, `None` when it was killed by a
/// signal or never started).
pub(crate) struct BoundedRun {
    pub(crate) code: Option<i32>,
    pub(crate) timed_out: bool,
    pub(crate) stdout: Vec<u8>,
    /// Whether the stdin payload (when the runner was given one) was
    /// written completely; always true for the payload-free runners.
    pub(crate) stdin_written: bool,
}

impl BoundedRun {
    /// True only for a clean exit 0 inside the budget with any stdin
    /// payload fully written.
    pub(crate) fn success(&self) -> bool {
        !self.timed_out && self.code == Some(0) && self.stdin_written
    }
}

/// Grace between the timeout's SIGTERM and the SIGKILL (the shell
/// `run_bounded` sleep-1 between TERM and KILL).
const BOUNDED_KILL_GRACE: Duration = Duration::from_secs(1);
/// Poll cadence while a bounded child runs.
const BOUNDED_POLL: Duration = Duration::from_millis(25);

/// Terminates a child the `run_bounded` way: SIGTERM first (unix),
/// a one-second grace to exit on its own, then SIGKILL. Best
/// effort throughout — the caller always waits/reaps afterwards.
#[cfg_attr(
    unix,
    expect(
        unsafe_code,
        reason = "signalling our own spawned child for the TERM grace step"
    )
)]
pub(super) fn terminate_child_grace(child: &mut Child) {
    #[cfg(unix)]
    {
        // SAFETY: `kill` with a valid pid and SIGTERM (15) is a
        // plain signal send; the pid comes from the live `Child`,
        // which has not been reaped yet, so the pid cannot have been
        // recycled to an unrelated process since the spawn.
        #[expect(
            unsafe_code,
            reason = "signalling our own spawned child for the TERM grace step"
        )]
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        let pid = i32::try_from(child.id()).unwrap_or(-1);
        if pid > 0 {
            unsafe {
                kill(pid, 15);
            }
        }
    }
    let deadline = Instant::now() + BOUNDED_KILL_GRACE;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) => {
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(BOUNDED_POLL);
            }
        }
    }
    let _ = child.kill();
}

/// Waits for an already-spawned child under the shell `run_bounded`
/// budget: poll until `timeout`, then TERM + 1 s grace + KILL and
/// reap, reporting `timed_out` (the shell's rc 124). When
/// `capture_stdout` is set the child's piped stdout is drained on a
/// reader thread (so a chatty child cannot deadlock on a full pipe)
/// and returned; otherwise stdout was nulled at spawn.
pub(super) fn wait_bounded_child(
    child: &mut Child,
    timeout: Duration,
    capture_stdout: bool,
) -> BoundedRun {
    let mut stdout_reader = None;
    if capture_stdout && let Some(mut pipe) = child.stdout.take() {
        stdout_reader = Some(std::thread::spawn(move || {
            use std::io::Read as _;
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            bytes
        }));
    }
    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if started.elapsed() >= timeout {
                    timed_out = true;
                    terminate_child_grace(child);
                    break child.wait().ok();
                }
                std::thread::sleep(BOUNDED_POLL);
            }
            Err(_) => break None,
        }
    };
    if timed_out {
        let _ = child.wait();
    }
    let stdout = match stdout_reader {
        Some(handle) => handle.join().unwrap_or_default(),
        None => Vec::new(),
    };
    BoundedRun {
        code: if timed_out {
            None
        } else {
            status.and_then(|status| status.code())
        },
        timed_out,
        stdout,
        stdin_written: true,
    }
}

/// Runs one command under the shell `run_bounded` budget (staged
/// keystroke style): spawn with stdin/stderr nulled, poll, then
/// TERM + grace + KILL on timeout. A missing binary reads as a
/// failed run (`code: None`), never a panic — every caller treats
/// that like the shell's non-zero captures.
pub(super) fn run_bounded(
    program: &str,
    args: &[&OsStr],
    timeout: Duration,
    capture_stdout: bool,
) -> BoundedRun {
    let spawned = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(if capture_stdout {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .spawn();
    match spawned {
        Ok(mut child) => wait_bounded_child(&mut child, timeout, capture_stdout),
        Err(_) => BoundedRun {
            code: None,
            timed_out: false,
            stdout: Vec::new(),
            stdin_written: true,
        },
    }
}

/// Runs one command under the same budget as [`run_bounded`], feeding
/// `stdin_payload` (when given) on a writer thread and capturing
/// stdout on a reader thread, both reporting through channels the
/// caller drains with `recv_timeout` bounded by the deadline
/// (mirroring platform's `run_bounded` pipe pattern): a descendant
/// that keeps the stdout pipe open after the child exits cannot
/// stall the caller past `timeout` — the earlier poll-loop runners
/// read stdout only after exit and could deadlock exactly there.
/// On expiry the TERM→1 s-grace→KILL ladder of
/// [`terminate_child_grace`] runs (`timed_out`, `code: None`); a
/// spawn failure reads as a plain failed run, never a panic. The
/// detached reader/writer threads end when their pipes close (at
/// the latest when the grandchild holding them exits).
pub(crate) fn run_bounded_with_stdin(
    program: &str,
    args: &[&OsStr],
    stdin_payload: Option<&[u8]>,
    timeout: Duration,
) -> BoundedRun {
    use std::io::{Read as _, Write as _};
    use std::sync::mpsc::channel;

    let spawned = Command::new(program)
        .args(args)
        .stdin(if stdin_payload.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(_) => {
            return BoundedRun {
                code: None,
                timed_out: false,
                stdout: Vec::new(),
                stdin_written: stdin_payload.is_none(),
            };
        }
    };
    let deadline = Instant::now() + timeout;
    let (stdin_tx, stdin_rx) = channel::<bool>();
    match stdin_payload {
        Some(bytes) => {
            let Some(mut stdin) = child.stdin.take() else {
                terminate_child_grace(&mut child);
                let _ = child.wait();
                return BoundedRun {
                    code: None,
                    timed_out: false,
                    stdout: Vec::new(),
                    stdin_written: false,
                };
            };
            let bytes = bytes.to_vec();
            std::thread::spawn(move || {
                let _ = stdin_tx.send(stdin.write_all(&bytes).is_ok());
            });
        }
        None => {
            let _ = stdin_tx.send(true);
        }
    }
    let (stdout_tx, stdout_rx) = channel::<Vec<u8>>();
    let Some(mut stdout_pipe) = child.stdout.take() else {
        terminate_child_grace(&mut child);
        let _ = child.wait();
        return BoundedRun {
            code: None,
            timed_out: false,
            stdout: Vec::new(),
            stdin_written: false,
        };
    };
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut bytes);
        let _ = stdout_tx.send(bytes);
    });
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    terminate_child_grace(&mut child);
                    break child.wait().ok();
                }
                std::thread::sleep(BOUNDED_POLL);
            }
            Err(_) => break None,
        }
    };
    if timed_out {
        let _ = child.wait();
        return BoundedRun {
            code: None,
            timed_out: true,
            stdout: Vec::new(),
            stdin_written: stdin_rx.try_recv().unwrap_or(false),
        };
    }
    let stdout = match stdout_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(bytes) => bytes,
        Err(_) => {
            // The child exited inside the budget but a descendant
            // still holds the stdout pipe open past the deadline:
            // report the timeout instead of blocking on the reader.
            return BoundedRun {
                code: None,
                timed_out: true,
                stdout: Vec::new(),
                stdin_written: stdin_rx.try_recv().unwrap_or(false),
            };
        }
    };
    let stdin_written = stdin_rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .unwrap_or(false);
    BoundedRun {
        code: status.and_then(|status| status.code()),
        timed_out: false,
        stdout,
        stdin_written,
    }
}

/// The POSIX `cksum` CRC of `bytes` (poly `0x04C11DB7`, table driven,
/// byte length folded in low byte first, final complement) — the
/// exact algorithm of the system `cksum` the shell agent hashes
/// signatures with, so the signature and image-hash state files stay
/// byte-identical across the sh/Rust switch (golden-tested against
/// the real `cksum` in `posix_cksum_matches_the_system_tool`).
#[must_use]
pub fn posix_cksum(bytes: &[u8]) -> u32 {
    let mut table = [0_u32; 256];
    for (index, slot) in table.iter_mut().enumerate() {
        let mut crc = u32::try_from(index).unwrap_or(0) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04C1_1DB7
            } else {
                crc << 1
            };
        }
        *slot = crc;
    }
    let mut crc: u32 = 0;
    for &byte in bytes {
        let slot = usize::try_from((crc >> 24) ^ u32::from(byte)).unwrap_or(0);
        crc = (crc << 8) ^ table[slot];
    }
    let mut length = bytes.len();
    while length > 0 {
        let low = u32::try_from(length & 0xFF).unwrap_or(0);
        let slot = usize::try_from((crc >> 24) ^ low).unwrap_or(0);
        crc = (crc << 8) ^ table[slot];
        length >>= 8;
    }
    !crc
}

/// The shell `file_checksum` of an in-memory payload:
/// `"<cksum>-<byte count>"`.
#[must_use]
pub fn file_checksum_bytes(bytes: &[u8]) -> String {
    format!("{}-{}", posix_cksum(bytes), bytes.len())
}

/// The shell `cksum` signature line of a text input:
/// `"<cksum> <byte count>"` (the guest-files signature form).
#[must_use]
pub fn cksum_signature(input: &str) -> String {
    format!("{} {}", posix_cksum(input.as_bytes()), input.len())
}

/// `mount.attempt` retry gate (the shell 300 s between mount
/// attempts while the bridge is unreachable).
const MOUNT_RETRY_SECS: u64 = 300;
/// Bounded budget of one `mount_webdav` attempt (the shell
/// `run_bounded 20`).
const MOUNT_WEBDAV_TIMEOUT: Duration = Duration::from_secs(20);
/// Bounded budget of the live probe (`run_bounded 5 ls`).
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Bounded budget of the `mount` listing itself.
const LISTING_TIMEOUT: Duration = Duration::from_secs(5);
/// Bounded budget of one force-unmount attempt.
const UNMOUNT_TIMEOUT: Duration = Duration::from_secs(10);
/// Bounded budget of one share-sync DAV file transfer (the shell
/// `bridge_upload_file`/`bridge_download_long` 120 s `--max-time`).
const DAV_TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);
/// Stable-PUT attempts per upload (the shell upload loop bound).
const UPLOAD_TRIES: usize = 3;

/// Counter source of the background sync worker (the shell
/// `counter_src="sync"`).
const SYNC_SRC: &str = "sync";
/// Counter source of the mount tick's drain passes (the shell
/// `counter_src="mount"` in the mount subshell).
const MOUNT_SRC: &str = "mount";

#[cfg(unix)]
#[expect(
    unsafe_code,
    reason = "the dup2/flock declarations are the fd-3 and lock primitives themselves"
)]
unsafe extern "C" {
    /// `dup2(2)`: installs the credential descriptor on fd 3 in the
    /// `mount_webdav` child (the shell's `exec 3<>` inheritance).
    fn dup2(old_fd: i32, new_fd: i32) -> i32;
    /// `flock(2)`: the whole-process mutual exclusion primitive
    /// (LOCK_EX = 2, LOCK_NB = 4, LOCK_UN = 8).
    fn flock(fd: i32, operation: i32) -> i32;
}

#[cfg(unix)]
const LOCK_EX_NB: i32 = 2 | 4;
#[cfg(unix)]
const LOCK_UN: i32 = 8;

/// A held file lock: the lock lives in the open descriptor, so it
/// dies with the holder (process exit included) and no stale-lock
/// cleanup exists. The lock file itself is deliberately never
/// unlinked (see the module docs).
pub struct FileLockGuard {
    file: File,
    #[cfg(not(any(unix, windows)))]
    path: PathBuf,
}

impl std::fmt::Debug for FileLockGuard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FileLockGuard")
            .field("file", &self.file)
            .finish_non_exhaustive()
    }
}

impl Drop for FileLockGuard {
    #[expect(
        unsafe_code,
        reason = "releasing the Windows byte-range lock needs the raw handle; unix close/flock-unlock is plain syscalls on our own fd"
    )]
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd as _;
            // SAFETY: `self.file` is the descriptor this guard opened
            // in `try_acquire_file_lock`; it stays open until this
            // `Drop` returns (the fields drop afterwards), and
            // `LOCK_UN` on our own fd releases exactly the lock
            // taken there.
            unsafe {
                flock(self.file.as_raw_fd(), LOCK_UN);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle as _;
            let mut overlapped = Overlapped::zeroed();
            // SAFETY: the handle comes from this guard's own `File`,
            // which outlives the call (`Drop::drop` runs before the
            // fields drop); `overlapped` is a zeroed stack value
            // whose pointer is used only for this synchronous call
            // on our own handle.
            unsafe {
                UnlockFileEx(
                    self.file.as_raw_handle(),
                    0,
                    u32::MAX,
                    u32::MAX,
                    &mut overlapped,
                );
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Tries to take the exclusive lock on `path` (creating the file if
/// needed) without blocking: `None` when another holder has it —
/// the shell loser's silent skip, minus the trash/mutex dance.
/// The lock file is created in place and never removed.
#[must_use]
#[expect(
    unsafe_code,
    reason = "flock/LockFileEx on our own freshly opened descriptor is the lock primitive itself"
)]
pub fn try_acquire_file_lock(path: &Path) -> Option<FileLockGuard> {
    #[cfg(not(any(unix, windows)))]
    {
        // Last-resort platforms: exclusive-create is the lock and
        // the guard removes the file on release.
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .ok()?;
        return Some(FileLockGuard {
            file,
            path: path.to_path_buf(),
        });
    }
    #[cfg(any(unix, windows))]
    {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            // The lock file's contents are never read; opening must
            // not truncate a file another holder may have open.
            .truncate(false)
            .open(path)
            .ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd as _;
            // SAFETY: `file` was just opened by this function and
            // stays alive for the call; `LOCK_EX_NB` takes our own
            // non-blocking exclusive lock on that descriptor.
            if unsafe { flock(file.as_raw_fd(), LOCK_EX_NB) } != 0 {
                return None;
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle as _;
            let mut overlapped = Overlapped::zeroed();
            // SAFETY: `file` was just opened by this function and
            // stays alive for the call; the zeroed `overlapped` is
            // passed by pointer only for this synchronous
            // `LockFileEx` on our own handle.
            let locked = unsafe {
                LockFileEx(
                    file.as_raw_handle(),
                    2 | 1, // LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY
                    0,
                    u32::MAX,
                    u32::MAX,
                    &mut overlapped,
                )
            };
            if locked == 0 {
                return None;
            }
        }
        Some(FileLockGuard { file })
    }
}

#[cfg(windows)]
#[repr(C)]
struct Overlapped {
    offset: u64,
    offset_high: u64,
    event: usize,
}

#[cfg(windows)]
impl Overlapped {
    fn zeroed() -> Self {
        Self {
            offset: 0,
            offset_high: 0,
            event: 0,
        }
    }
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "the LockFileEx declarations are the byte-range lock primitive itself"
)]
unsafe extern "system" {
    fn LockFileEx(
        handle: *mut std::ffi::c_void,
        flags: u32,
        reserved: u32,
        lock_length_low: u32,
        lock_length_high: u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn UnlockFileEx(
        handle: *mut std::ffi::c_void,
        reserved: u32,
        lock_length_low: u32,
        lock_length_high: u32,
        overlapped: *mut Overlapped,
    ) -> i32;
}

/// True when a `mount` listing shows a filesystem mounted on `path`
/// (the shell `is_mounted`: a literal `on <path> (` substring — the
/// trailing ` (` keeps a sibling mount such as `<path>-extra` from
/// matching `path`). The one predicate behind both the
/// [`MountBackend::is_mounted`] default and the network report's
/// mounted-roots scan.
pub(super) fn listing_shows_mounted(listing: &str, path: &Path) -> bool {
    listing.contains(&format!("on {} (", path.display()))
}

/// Builds the fd-3 credential blob of the shell `mount_webdav_fd3`
/// attempt: five length-prefixed fields (`reims`, the bridge token,
/// then three empties for the proxy user/password and the TLS blob).
/// `None` when the token is 256 bytes or longer — `mount_webdav`
/// rejects fields of 256 bytes or more, so the attempt refuses
/// before any file is staged. Platform-free (the fd-3 inheritance
/// itself is the unix-only part in `mount_webdav_bounded`).
pub(super) fn cred_bytes(token: &str) -> Option<Vec<u8>> {
    if token.len() >= 256 {
        return None;
    }
    let mut blob = Vec::new();
    for field in ["reims", token, "", "", ""] {
        blob.extend_from_slice(&RealMountBackend::cred_field(field));
    }
    Some(blob)
}

/// The mount-machine subprocess seam (the shell's `mount` listing
/// and `run_bounded` spawns): production runs the real macOS tools
/// ([`RealMountBackend`]); tests inject a fake so no test ever
/// touches a real mount.
pub trait MountBackend: Send + Sync {
    /// The `mount` listing text (empty when the tool is missing or
    /// timed out — the shell's `2>/dev/null` capture shape).
    fn listing(&self) -> String;

    /// True when a directory listing of the mount node completes
    /// inside the probe budget (the shell `probe_mount_live`:
    /// `run_bounded 5 ls` — a wedged webdavfs hangs `ls` forever
    /// instead of erroring, so the timeout *is* the signal).
    fn probe_live(&self, node: &Path) -> bool;

    /// Mounts the bridge DAV path for `root_id` on `node` with the
    /// token presented on a credential descriptor (fd 3): true
    /// only when the bounded attempt exits 0.
    fn mount_webdav(&self, root_id: &str, node: &Path) -> bool;

    /// Force-unmounts `node`: `umount -f`, falling back to
    /// `diskutil unmount force` exactly like the shell.
    fn unmount_force(&self, node: &Path);

    /// True when the listing shows a filesystem mounted on `path`
    /// (the shell `is_mounted`: a literal `on <path> (` match).
    fn is_mounted(&self, path: &Path) -> bool {
        listing_shows_mounted(&self.listing(), path)
    }
}

/// The production backend: the real macOS `mount` / `ls` /
/// `mount_webdav` / `umount` binaries through the crate's bounded
/// runner. Constructed from the agent config (bridge URL, token,
/// state dir for the credential temp file).
pub struct RealMountBackend {
    base_url: String,
    token: String,
    state_dir: PathBuf,
}

impl RealMountBackend {
    /// Builds the backend for bridge `base_url`
    /// (`http://authority`) with the bearer `token` presented as
    /// the descriptor password, staging the credential temp file
    /// under `state_dir`.
    #[must_use]
    pub fn new(
        base_url: impl Into<String>,
        token: impl Into<String>,
        state_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            token: token.into(),
            state_dir: state_dir.into(),
        }
    }

    /// One credential-descriptor field (the shell `cred_field`):
    /// a big-endian u32 byte length plus the raw bytes.
    /// `mount_webdav -a` reads five fields (the user, the password,
    /// the proxy user, the proxy password and the TLS blob) and
    /// rejects fields of 256 bytes or more.
    fn cred_field(value: &str) -> Vec<u8> {
        let mut field = Vec::with_capacity(4 + value.len());
        field.extend_from_slice(&(u32::try_from(value.len()).unwrap_or(u32::MAX)).to_be_bytes());
        field.extend_from_slice(value.as_bytes());
        field
    }

    /// The fd-3 `mount_webdav` attempt (the shell
    /// `mount_webdav_fd3`): the credential descriptor file is
    /// unlinked while still open, so no pathname to the secret
    /// exists after the mount starts, and the bounded 20 s wait
    /// kills a connect-retry hang against a dead bridge instead of
    /// stalling the relay.
    #[cfg_attr(
        unix,
        expect(
            unsafe_code,
            reason = "pre_exec dup2 installs our own credential fd as the child's fd 3 before exec; nothing else runs in between"
        )
    )]
    fn mount_webdav_bounded(&self, root_id: &str, node: &Path) -> bool {
        let Some(cred_bytes) = cred_bytes(&self.token) else {
            return false;
        };
        static CRED_COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = CRED_COUNTER.fetch_add(1, Ordering::Relaxed);
        let cred_path = self
            .state_dir
            .join(format!("dav-cred.{}-{seq}", std::process::id()));
        if fs::write(&cred_path, &cred_bytes).is_err() {
            return false;
        }
        let mount_url = format!("{}{}", self.base_url, root_dav_path(root_id));
        let mut command = Command::new("mount_webdav");
        command
            .args(["-S", "-a", "3", "-o", "nobrowse"])
            .arg(&mount_url)
            .arg(node)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // The descriptor stays open in this process for the whole
        // attempt (inherited as the child's fd 3 on unix) and is
        // closed on return, timeout or not.
        let cred_keep: Option<File>;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd as _;
            use std::os::unix::process::CommandExt as _;
            match OpenOptions::new().read(true).write(true).open(&cred_path) {
                Ok(file) => {
                    let _ = fs::remove_file(&cred_path);
                    let fd = file.as_raw_fd();
                    // SAFETY: `pre_exec` runs in the forked child
                    // before exec; `dup2` onto fd 3 is async-signal
                    // safe and `fd` is our own open descriptor.
                    unsafe {
                        command.pre_exec(move || {
                            if dup2(fd, 3) < 0 {
                                Err(std::io::Error::last_os_error())
                            } else {
                                Ok(())
                            }
                        });
                    }
                    cred_keep = Some(file);
                }
                Err(_) => {
                    let _ = fs::remove_file(&cred_path);
                    return false;
                }
            }
        }
        #[cfg(not(unix))]
        {
            // No fd-3 inheritance off unix (the binary is macOS-only
            // anyway); the attempt still spawns bounded and fails
            // on its own terms.
            cred_keep = None;
        }
        let result = match command.spawn() {
            Ok(mut child) => {
                let run: BoundedRun = wait_bounded_child(&mut child, MOUNT_WEBDAV_TIMEOUT, false);
                run.success()
            }
            Err(_) => false,
        };
        drop(cred_keep);
        let _ = fs::remove_file(&cred_path);
        result
    }
}

impl MountBackend for RealMountBackend {
    fn listing(&self) -> String {
        let run = run_bounded("mount", &[], LISTING_TIMEOUT, true);
        String::from_utf8_lossy(&run.stdout).into_owned()
    }

    fn probe_live(&self, node: &Path) -> bool {
        run_bounded("ls", &[node.as_os_str()], PROBE_TIMEOUT, false).success()
    }

    fn mount_webdav(&self, root_id: &str, node: &Path) -> bool {
        self.mount_webdav_bounded(root_id, node)
    }

    fn unmount_force(&self, node: &Path) {
        let node_os: &OsStr = node.as_os_str();
        let umount = run_bounded(
            "umount",
            &[OsStr::new("-f"), node_os],
            UNMOUNT_TIMEOUT,
            false,
        );
        if !umount.success() {
            let _ = run_bounded(
                "diskutil",
                &[OsStr::new("unmount"), OsStr::new("force"), node_os],
                UNMOUNT_TIMEOUT,
                false,
            );
        }
    }
}

/// True when a manifest relative path must never be joined onto the
/// sync directory: absolute paths, backslashes, a `..` component
/// (the whole path, a `../` prefix, a `/..` suffix or a `/../`
/// infix), or any control character including DEL (the shell
/// `case` + `tr` checks in `sync_one_root`). Paths like `a/./b`,
/// `a..b` or `.hidden/x` stay inside and pass, exactly as before.
fn rel_escapes(rel: &str) -> bool {
    rel.starts_with('/')
        || rel.contains('\\')
        || rel == ".."
        || rel.starts_with("../")
        || rel.ends_with("/..")
        || rel.contains("/../")
        || rel
            .chars()
            .any(|character| character < ' ' || character == '\u{7f}')
}

/// True when `id` is a usable named-root id: non-empty, not `.` or
/// `..`, only `[A-Za-z0-9._-]` (the shell `valid_root_id`; the id
/// `share` is the default root, handled by callers separately).
fn valid_root_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// The canonical path the user sees: `~/ReimsShare` for the default
/// root, `~/ReimsShare-<id>` for a named folder.
fn root_link_path(home: &Path, id: &str) -> PathBuf {
    if id == "share" {
        home.join("ReimsShare")
    } else {
        home.join(format!("ReimsShare-{id}"))
    }
}

/// The mount node a kernel WebDAV mount attaches to:
/// `<state>/mount-node[-<id>]`.
fn root_node_path(state_dir: &Path, id: &str) -> PathBuf {
    if id == "share" {
        state_dir.join("mount-node")
    } else {
        state_dir.join(format!("mount-node-{id}"))
    }
}

/// The plain HTTP-sync backing directory: `<state>/share-sync[-<id>]`.
fn root_sync_path(state_dir: &Path, id: &str) -> PathBuf {
    if id == "share" {
        state_dir.join("share-sync")
    } else {
        state_dir.join(format!("share-sync-{id}"))
    }
}

/// The bridge DAV base for a root: `/dav` (legacy default) or
/// `/davf/<id>`.
fn root_dav_path(id: &str) -> String {
    if id == "share" {
        String::from("/dav")
    } else {
        format!("/davf/{id}")
    }
}

/// One root's persisted mount mode: the `mount-mode-<id>` file
/// content, `webdav` (the canonical link targets the kernel mount)
/// or `sync` (the HTTP-sync backing dir). Anything else in the
/// file — including a missing file — reads as the sync fallback,
/// exactly like the shell `root_mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootMode {
    Webdav,
    Sync,
}

impl RootMode {
    /// The persisted spelling (`mount-mode-<id>` content, no newline).
    fn as_str(self) -> &'static str {
        match self {
            Self::Webdav => "webdav",
            Self::Sync => "sync",
        }
    }
}

/// Creates a directory symlink `link -> target` (both backings are
/// directories): unix `symlink`, windows `symlink_dir`.
fn make_dir_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(target, link)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "symlinks unsupported on this platform",
        ))
    }
}

/// Removes a symlink (never the directory it points at): file-
/// removal first, directory-removal as the windows fallback.
fn remove_symlink(link: &Path) -> bool {
    fs::remove_file(link).is_ok() || fs::remove_dir(link).is_ok()
}

/// Standard-alphabet base64 with padding (the shell `base64`
/// output the manifest and the state TSV carry).
fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = u32::from(chunk[0]);
        let second = u32::from(*chunk.get(1).unwrap_or(&0));
        let third = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (first << 16) | (second << 8) | third;
        encoded.push(char::from(
            ALPHABET[usize::try_from((triple >> 18) & 63).unwrap_or(0)],
        ));
        encoded.push(char::from(
            ALPHABET[usize::try_from((triple >> 12) & 63).unwrap_or(0)],
        ));
        encoded.push(if chunk.len() > 1 {
            char::from(ALPHABET[usize::try_from((triple >> 6) & 63).unwrap_or(0)])
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            char::from(ALPHABET[usize::try_from(triple & 63).unwrap_or(0)])
        } else {
            '='
        });
    }
    encoded
}

/// Decodes one manifest base64 relative path the way the shell's
/// `base64 -d` consumer does: any failure reads as empty (the
/// caller bumps `sync_errors` and skips the entry).
fn base64_decode_rel(rel_b64: &str) -> Option<String> {
    let bytes = base64_decode_line(rel_b64.as_bytes())?;
    String::from_utf8(bytes).ok()
}

/// One local file's change-detection tuple (`<mtime> <size>
/// <inode>` in the shell; the inode rides along in-memory only and
/// never reaches the persisted state fields).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LocalStat {
    mtime: u64,
    size: u64,
    inode: u64,
}

/// The decision-time stat of `path`, or `None` when missing (the
/// shell `local_stat`).
fn local_stat(path: &Path) -> Option<LocalStat> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |elapsed| elapsed.as_secs());
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt as _;
        metadata.ino()
    };
    #[cfg(windows)]
    // `file_index()` is still unstable upstream; the inode only
    // discriminates pre/post stats in-memory, so windows compares
    // mtime+size alone (a same-size/same-mtime replace between the
    // two stats is then invisible — the same window the persisted
    // fields always had).
    let inode = 0;
    #[cfg(not(any(unix, windows)))]
    let inode = 0;
    Some(LocalStat {
        mtime,
        size: metadata.len(),
        inode,
    })
}

/// One parsed `sync-<id>.state` line (fields kept as the shell's
/// strings from the TSV; the raw line rides along for verbatim
/// preservation on retry paths).
#[derive(Debug, Clone)]
struct StateLine {
    raw: String,
    local_mtime: String,
    local_size: String,
    remote_mtime: String,
    remote_size: String,
}

/// The first state line for `rel_b64` (the shell's
/// `grep "^<rel_b64><TAB>" | head -1`), if any.
fn find_state_line(state_contents: &str, rel_b64: &str) -> Option<StateLine> {
    let prefix = format!("{rel_b64}\t");
    for line in state_contents.lines() {
        if let Some(rest) = line.strip_prefix(&prefix) {
            let mut fields = rest.split('\t');
            let next = |fields: &mut std::str::Split<'_, char>| {
                fields.next().unwrap_or_default().to_owned()
            };
            return Some(StateLine {
                raw: line.to_owned(),
                local_mtime: next(&mut fields),
                local_size: next(&mut fields),
                remote_mtime: next(&mut fields),
                remote_size: next(&mut fields),
            });
        }
    }
    None
}

/// Appends one state line to the newstate accumulator in the exact
/// persisted shape (`b64rel<TAB>local_mtime<TAB>local_size<TAB>
/// remote_mtime<TAB>remote_size`).
fn append_state_line(
    newstate: &mut Vec<String>,
    rel_b64: &str,
    local: &LocalStat,
    remote_mtime: &str,
    remote_size: &str,
) {
    newstate.push(format!(
        "{rel_b64}\t{}\t{}\t{}\t{}",
        local.mtime, local.size, remote_mtime, remote_size
    ));
}

/// The pass-1 decision of `sync_one_root` for one remote manifest
/// entry: download it, upload the local copy, delete the remote
/// copy (the local deletion is the intent), or skip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncAction {
    Download,
    Upload,
    DeleteRemote,
    Skip,
}

/// Decides pass 1 from the presence/change flags computed against
/// the persisted state line (with no state line both changed flags
/// arrive as `true`, the caller's defaults): a missing local file
/// deletes the remote copy only when the state proves we synced it
/// and it has not changed remotely since, else it downloads; both
/// changed downloads (host wins) with the conflict flag set exactly
/// when a state line exists — counted only when the overwriting
/// download actually lands, so a failed download preserving the
/// state line cannot re-bump every pass; remote-only downloads,
/// local-only uploads, neither skips.
fn decide_sync_action(
    local_present: bool,
    has_state: bool,
    remote_changed: bool,
    local_changed: bool,
) -> (SyncAction, bool) {
    if !local_present {
        return if has_state && !remote_changed {
            (SyncAction::DeleteRemote, false)
        } else {
            (SyncAction::Download, false)
        };
    }
    if remote_changed && local_changed {
        return (SyncAction::Download, has_state);
    }
    if remote_changed {
        return (SyncAction::Download, false);
    }
    if local_changed {
        return (SyncAction::Upload, false);
    }
    (SyncAction::Skip, false)
}

/// The owned runtime the two background share workers (mount tick
/// and HTTP sync) share: everything they need cloned out of the
/// agent so they can run on spawned tasks while the 1 s tick keeps
/// pacing the clipboard loop (the shell's background subshells).
#[derive(Clone)]
struct ShareRuntime {
    config: super::AgentConfig,
    client: BridgeClient,
    backend: Arc<dyn MountBackend>,
}

impl ShareRuntime {
    fn from_agent(agent: &super::Agent) -> Self {
        Self {
            config: agent.config.clone(),
            client: agent.client.clone(),
            backend: Arc::clone(&agent.mount_backend),
        }
    }

    fn state_path(&self, name: &str) -> PathBuf {
        self.config.state_dir().join(name)
    }

    /// The persisted mode of a root (`mount-mode-<id>`: `webdav`
    /// or `sync`; anything else — including a missing file — reads
    /// as the sync fallback, exactly like the shell `root_mode`).
    fn root_mode(&self, id: &str) -> RootMode {
        match read_state_text(&self.state_path(&format!("mount-mode-{id}"))).as_str() {
            "webdav" => RootMode::Webdav,
            _ => RootMode::Sync,
        }
    }

    /// Persists a root's mode (no trailing newline, like the shell
    /// `printf`).
    fn set_root_mode(&self, id: &str, mode: RootMode) {
        let _ = fs::write(self.state_path(&format!("mount-mode-{id}")), mode.as_str());
    }

    /// Atomically repoints the canonical symlink at `target`:
    /// build a fresh symlink beside the link and `rename` it over
    /// (rename replaces a symlink-to-directory itself, unlike the
    /// BSD `mv` trap the shell documents). Refuses when the link
    /// path is a real file/directory (the legacy-layout guard).
    /// Windows may need the remove-then-rename fallback when its
    /// rename refuses to replace a directory symlink.
    fn link_root(&self, id: &str, target: &Path) -> bool {
        let link = root_link_path(self.config.home_dir(), id);
        if let Ok(metadata) = fs::symlink_metadata(&link)
            && !metadata.file_type().is_symlink()
        {
            return false;
        }
        if let Some(parent) = link.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = fs::create_dir_all(parent);
        }
        static LINK_COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = LINK_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".reims-link-tmp-{}-{seq}", std::process::id());
        let tmp = link
            .parent()
            .map_or_else(|| PathBuf::from(&tmp_name), |parent| parent.join(&tmp_name));
        let _ = remove_symlink(&tmp);
        if make_dir_symlink(target, &tmp).is_err() {
            return false;
        }
        if fs::rename(&tmp, &link).is_ok() {
            return true;
        }
        // Windows fallback: clear the old link, then rename.
        if remove_symlink(&link) && fs::rename(&tmp, &link).is_ok() {
            return true;
        }
        let _ = remove_symlink(&tmp);
        false
    }

    /// `backend.is_mounted` on a blocking thread (the tick runtime
    /// is current-thread; a wedged `mount` listing must never stall
    /// the clipboard loop, exactly why the shell runs this in a
    /// background subshell).
    async fn backend_is_mounted(&self, path: &Path) -> bool {
        let backend = Arc::clone(&self.backend);
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || backend.is_mounted(&path))
            .await
            .unwrap_or(false)
    }

    async fn backend_probe_live(&self, node: &Path) -> bool {
        let backend = Arc::clone(&self.backend);
        let node = node.to_path_buf();
        tokio::task::spawn_blocking(move || backend.probe_live(&node))
            .await
            .unwrap_or(false)
    }

    async fn backend_mount_webdav(&self, id: &str, node: &Path) -> bool {
        let backend = Arc::clone(&self.backend);
        let id = id.to_owned();
        let node = node.to_path_buf();
        tokio::task::spawn_blocking(move || backend.mount_webdav(&id, &node))
            .await
            .unwrap_or(false)
    }

    async fn backend_unmount_force(&self, node: &Path) {
        let backend = Arc::clone(&self.backend);
        let node = node.to_path_buf();
        let _ = tokio::task::spawn_blocking(move || backend.unmount_force(&node)).await;
    }

    /// Creates the backing dirs, migrates a legacy real directory
    /// at the link path into the sync dir, and points the canonical
    /// link per mode (the shell `ensure_root_layout`). Returns
    /// false — without removing the legacy dir or flipping the
    /// link — when a migration conflicts or fails; callers then
    /// skip this root for the tick instead of running split-brain.
    async fn ensure_root_layout(&self, id: &str) -> bool {
        let state_dir = self.config.state_dir().to_path_buf();
        let node = root_node_path(&state_dir, id);
        let sync_dir = root_sync_path(&state_dir, id);
        let link = root_link_path(self.config.home_dir(), id);
        let _ = fs::create_dir_all(&node);
        let _ = fs::create_dir_all(&sync_dir);
        let link_is_real_dir = fs::symlink_metadata(&link)
            .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink());
        if link_is_real_dir {
            if self.backend_is_mounted(&link).await {
                // Legacy layout still mounted at the canonical
                // path: leave it be; the flip happens after the
                // mount goes away.
                return true;
            }
            // Merge only missing top-level entries into the sync
            // dir (moving CONTENTS, so nothing nests a level
            // deep). Any entry present on both sides conflicts:
            // abort before moving anything.
            let Ok(entries) = fs::read_dir(&link) else {
                return false;
            };
            let mut migrating: Vec<(String, PathBuf)> = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if fs::symlink_metadata(sync_dir.join(&name)).is_ok() {
                    return false;
                }
                migrating.push((name, entry.path()));
            }
            for (name, entry_path) in &migrating {
                if fs::rename(entry_path, sync_dir.join(name)).is_err()
                    && !(fs::copy(entry_path, sync_dir.join(name)).is_ok()
                        && remove_path_recursive(entry_path))
                {
                    return false;
                }
            }
            let still_populated = fs::read_dir(&link).is_ok_and(|mut rest| rest.next().is_some());
            if still_populated {
                return false;
            }
            if fs::remove_dir(&link).is_err() {
                return false;
            }
        }
        let link_is_symlink_or_missing = fs::symlink_metadata(&link)
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
            || fs::symlink_metadata(&link).is_err();
        if link_is_symlink_or_missing {
            let target = if self.root_mode(id) == RootMode::Webdav {
                &node
            } else {
                &sync_dir
            };
            if !self.link_root(id, target) {
                return false;
            }
        }
        if id == "share" {
            let desktop = self.config.home_dir().join("Desktop");
            if desktop.is_dir() {
                let desktop_link = desktop.join("ReimsShare");
                if fs::symlink_metadata(&desktop_link).is_err() {
                    let _ = make_dir_symlink(&link, &desktop_link);
                }
            }
        }
        true
    }

    /// Fetches the named-folder list from the bridge into
    /// `.reims-folders.fetched` (unique temp + atomic rename, so
    /// concurrent fetchers never expose a truncated list) and
    /// reads the ids back. `None` on fetch failure: the list is
    /// NEVER read through the canonical link (it may point at a
    /// wedged mount), and callers skip named roots + the sweep
    /// this tick rather than acting on a stale list.
    async fn fetch_folders(&self) -> Option<Vec<String>> {
        let bytes = self.client.fetch_folders_list().await.ok()?;
        static FOLDERS_COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = FOLDERS_COUNTER.fetch_add(1, Ordering::Relaxed);
        let fetched = self.state_path(".reims-folders.fetched");
        let tmp = self.state_path(&format!(
            ".reims-folders.fetched.tmp-{}-{seq}",
            std::process::id()
        ));
        if fs::write(&tmp, &bytes).is_err() || fs::rename(&tmp, &fetched).is_err() {
            let _ = fs::remove_file(&tmp);
            return None;
        }
        Some(
            String::from_utf8_lossy(&bytes)
                .lines()
                .map(ToOwned::to_owned)
                .collect(),
        )
    }

    /// One stable-only upload (the shell `sync_upload_and_append`):
    /// the local file is statted BEFORE each PUT and re-statted
    /// after; a mismatch retries (bounded, 3 tries) until a PUT
    /// lands with stable pre/post stats, and `sync_uploaded` bumps
    /// only for that stable PUT — never for an intervening unstable
    /// one whose bytes a mid-edit file may not match. On any
    /// non-stable outcome the previous state line is preserved
    /// verbatim (or nothing appended when there was none).
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the shell sync_upload_and_append positional contract"
    )]
    async fn sync_upload_and_append(
        &self,
        newstate: &mut Vec<String>,
        rel_b64: &str,
        local_path: &Path,
        dav_base: &str,
        enc_rel: &str,
        prev_line: Option<&StateLine>,
        counter_src: &str,
    ) {
        let state_dir = self.config.state_dir();
        let bump = |name: &str| bump_counter_in(state_dir, name, counter_src);
        let preserve_prev = |newstate: &mut Vec<String>| {
            if let Some(prev) = prev_line {
                newstate.push(prev.raw.clone());
            }
        };
        let url_path = format!("{dav_base}/{enc_rel}");
        let mut stable_stat: Option<LocalStat> = None;
        let mut tries = 0;
        while tries < UPLOAD_TRIES {
            tries += 1;
            let pre_stat = local_stat(local_path);
            if self
                .client
                .put_file_streaming(&url_path, local_path, DAV_TRANSFER_TIMEOUT)
                .await
                .is_err()
            {
                bump("sync_errors");
                preserve_prev(newstate);
                return;
            }
            match local_stat(local_path) {
                None => {
                    // Vanished after a successful PUT: delete the
                    // just-uploaded remote copy instead of
                    // preserving state (preserving would let the
                    // next pass resurrect the deleted file).
                    if self.client.dav_delete(&url_path).await.is_ok() {
                        bump("sync_deleted");
                    } else {
                        bump("sync_errors");
                    }
                    return;
                }
                Some(post_stat) if Some(post_stat) == pre_stat => {
                    stable_stat = Some(post_stat);
                    break;
                }
                Some(_) => {
                    // Changed between pre/post stats: loop and
                    // re-PUT the current bytes. The unstable PUT
                    // is never counted as uploaded.
                }
            }
        }
        let Some(post_stat) = stable_stat else {
            // Never stabilized within the retry budget: preserve
            // the previous state line so the next pass re-evaluates
            // both sides from the last confirmed state.
            preserve_prev(newstate);
            return;
        };
        bump("sync_uploaded");
        match self.client.dav_remote_mtime(&url_path).await {
            Ok(Some(remote_mtime)) => {
                append_state_line(
                    newstate,
                    rel_b64,
                    &post_stat,
                    &remote_mtime.to_string(),
                    &post_stat.size.to_string(),
                );
            }
            // Sharp edge, accepted (the shell comment): without a
            // confirmed remote mtime the preserved line carries
            // stale remote fields, so the next pass may read our
            // own upload as a remote change. Inventing state the
            // bridge never confirmed would be worse; the edge
            // stays exactly here, as in the shell.
            _ => preserve_prev(newstate),
        }
    }

    /// One root's HTTP sync pass (the shell `sync_one_root`):
    /// fetch the manifest, diff every remote entry against the
    /// persisted state (download / upload / delete-remote / skip,
    /// host wins a both-changed conflict), then handle local-only
    /// files (new here → upload; deleted remotely upstream →
    /// delete locally when unchanged). The new state publishes by
    /// temp + rename at the end, like the shell.
    async fn sync_one_root(&self, id: &str, counter_src: &str) {
        let state_dir = self.config.state_dir().to_path_buf();
        let sync_local = root_sync_path(&state_dir, id);
        if fs::create_dir_all(&sync_local).is_err() {
            return;
        }
        let bump = |name: &str| bump_counter_in(&state_dir, name, counter_src);
        let dav_base = root_dav_path(id);
        let manifest_path = self.state_path(&format!("sync-{id}.manifest"));
        let state_path = self.state_path(&format!("sync-{id}.state"));
        let newstate_path = self.state_path(&format!("sync-{id}.state.tmp"));
        let download_tmp = self.state_path(&format!("sync-download-{id}.tmp"));
        let Ok(manifest_bytes) = self.client.fetch_dav_manifest(id).await else {
            return;
        };
        if fs::write(&manifest_path, &manifest_bytes).is_err() {
            return;
        }
        let manifest = String::from_utf8_lossy(&manifest_bytes).into_owned();
        let old_state = fs::read_to_string(&state_path).unwrap_or_default();
        let mut newstate: Vec<String> = Vec::new();

        // Pass 1: every remote entry decides download/upload/
        // delete/skip.
        for line in manifest.lines() {
            if line.is_empty() {
                continue;
            }
            let mut fields = line.split('\t');
            let rel_b64 = fields.next().unwrap_or_default();
            if rel_b64.is_empty() {
                continue;
            }
            let remote_size = fields.next().unwrap_or_default();
            let remote_mtime = fields.next().unwrap_or_default();
            let state_line = find_state_line(&old_state, rel_b64);
            let preserve_state = |newstate: &mut Vec<String>| {
                if let Some(state) = &state_line {
                    newstate.push(state.raw.clone());
                }
            };
            let Some(rel) = base64_decode_rel(rel_b64).filter(|rel| !rel.is_empty()) else {
                bump("sync_errors");
                continue;
            };
            // Manifest rels must stay inside the sync dir (see
            // `rel_escapes` for the exact rejection class).
            if rel_escapes(&rel) {
                bump("sync_errors");
                preserve_state(&mut newstate);
                continue;
            }
            let local_path = sync_local.join(&rel);
            if local_path.is_dir() {
                // Never mv a download into an existing directory.
                bump("sync_errors");
                preserve_state(&mut newstate);
                continue;
            }
            let enc_rel = percent_encode_path(&rel);
            let local_stats = local_stat(&local_path);
            let mut remote_changed = true;
            let mut local_changed = true;
            if let Some(state) = &state_line {
                remote_changed =
                    remote_mtime != state.remote_mtime || remote_size != state.remote_size;
                if let Some(stats) = local_stats
                    && stats.mtime.to_string() == state.local_mtime
                    && stats.size.to_string() == state.local_size
                {
                    local_changed = false;
                }
            }
            let (action, conflict) = decide_sync_action(
                local_stats.is_some(),
                state_line.is_some(),
                remote_changed,
                local_changed,
            );
            match action {
                SyncAction::Download => {
                    if let Some(parent) = local_path.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    let url_path = format!("{dav_base}/{enc_rel}");
                    let downloaded = self
                        .client
                        .download_dav_to_file(&url_path, &download_tmp)
                        .await
                        .is_ok();
                    if !downloaded {
                        bump("sync_errors");
                        let _ = fs::remove_file(&download_tmp);
                        preserve_state(&mut newstate);
                    } else if local_stat(&local_path) != local_stats {
                        // Edit-during-download: the destination
                        // changed under the transfer — discard the
                        // temp, keep the previous state line, and
                        // let the next pass re-evaluate.
                        let _ = fs::remove_file(&download_tmp);
                        preserve_state(&mut newstate);
                    } else if move_replace(&download_tmp, &local_path) {
                        bump("sync_downloaded");
                        if conflict {
                            bump("sync_conflicts");
                        }
                        if let Some(post_stats) = local_stat(&local_path) {
                            append_state_line(
                                &mut newstate,
                                rel_b64,
                                &post_stats,
                                remote_mtime,
                                remote_size,
                            );
                        }
                    } else {
                        bump("sync_errors");
                        let _ = fs::remove_file(&download_tmp);
                        preserve_state(&mut newstate);
                    }
                }
                SyncAction::Upload => {
                    self.sync_upload_and_append(
                        &mut newstate,
                        rel_b64,
                        &local_path,
                        &dav_base,
                        &enc_rel,
                        state_line.as_ref(),
                        counter_src,
                    )
                    .await;
                }
                SyncAction::DeleteRemote => {
                    let url_path = format!("{dav_base}/{enc_rel}");
                    if self.client.dav_delete(&url_path).await.is_ok() {
                        bump("sync_uploaded");
                        bump("sync_deleted");
                    } else {
                        bump("sync_errors");
                        preserve_state(&mut newstate);
                    }
                }
                SyncAction::Skip => {
                    if let Some(stats) = local_stats {
                        append_state_line(
                            &mut newstate,
                            rel_b64,
                            &stats,
                            remote_mtime,
                            remote_size,
                        );
                    }
                }
            }
        }

        // Pass 2: local-only files (new here, or deleted remotely
        // upstream and unchanged since the last sync).
        let mut local_files: Vec<(String, PathBuf)> = Vec::new();
        collect_local_files(&sync_local, &sync_local, &mut local_files);
        local_files.sort_by(|left, right| left.0.cmp(&right.0));
        for (rel, local_path) in &local_files {
            if rel.ends_with(".part") {
                continue;
            }
            let rel_b64 = base64_encode(rel.as_bytes());
            let in_manifest = manifest
                .lines()
                .any(|line| line.starts_with(&format!("{rel_b64}\t")));
            if in_manifest {
                continue;
            }
            let state_line = find_state_line(&old_state, &rel_b64);
            if let Some(state) = &state_line
                && let Some(stats) = local_stat(local_path)
                && stats.mtime.to_string() == state.local_mtime
                && stats.size.to_string() == state.local_size
            {
                let _ = fs::remove_file(local_path);
                bump("sync_deleted");
                continue;
            }
            let enc_rel = percent_encode_path(rel);
            self.sync_upload_and_append(
                &mut newstate,
                &rel_b64,
                local_path,
                &dav_base,
                &enc_rel,
                state_line.as_ref(),
                counter_src,
            )
            .await;
        }

        let mut published = String::new();
        for line in &newstate {
            published.push_str(line);
            published.push('\n');
        }
        if fs::write(&newstate_path, &published).is_ok() {
            let _ = fs::rename(&newstate_path, &state_path);
        }
    }

    /// Syncs one root when it is in fallback mode (the shell
    /// `sync_root_if_fallback`): a live-mounted root needs no pass,
    /// and a root whose layout migration failed is skipped.
    async fn sync_root_if_fallback(&self, id: &str, counter_src: &str) {
        if !self.ensure_root_layout(id).await {
            return;
        }
        if self.root_mode(id) == RootMode::Webdav {
            return;
        }
        self.sync_one_root(id, counter_src).await;
    }

    /// The whole background sync pass (the shell
    /// `sync_share_roots`, run under the sync lock by the caller):
    /// the default share first, then named roots from the fetched
    /// list. A failed folders fetch skips named roots this pass;
    /// the default share still syncs.
    async fn sync_share_roots_locked(&self, counter_src: &str) {
        self.sync_root_if_fallback("share", counter_src).await;
        if let Some(folder_ids) = self.fetch_folders().await {
            for folder_id in &folder_ids {
                if !valid_root_id(folder_id) || folder_id == "share" {
                    continue;
                }
                self.sync_root_if_fallback(folder_id, counter_src).await;
            }
        }
    }

    /// Takes the sync lock and runs the background sync pass
    /// (`counter_src="sync"`): false when another holder (the
    /// mount tick's drain, a previous worker) has it — the loser
    /// skips silently, exactly like the shell.
    async fn run_sync_worker(&self) -> bool {
        let _ = fs::create_dir_all(self.config.state_dir());
        let Some(_lock) = try_acquire_file_lock(&self.state_path("sync.lock")) else {
            return false;
        };
        self.sync_share_roots_locked(SYNC_SRC).await;
        true
    }

    /// One root's mount maintenance (the shell `mount_tick_root`):
    /// live mount with a responsive listing stays webdav; an
    /// unhealthy one gets two strikes then a force-unmount and a
    /// flip to the sync dir; a missing mount retries
    /// `mount_webdav` at most every five minutes and, on success,
    /// drains the sync dir under the sync lock before flipping
    /// back so edits made during the fallback upload first.
    async fn mount_tick_root(&self, id: &str) {
        let state_dir = self.config.state_dir().to_path_buf();
        let node = root_node_path(&state_dir, id);
        let sync_dir = root_sync_path(&state_dir, id);
        let fail_file = self.state_path(&format!("mount-probe-{id}.count"));
        let attempt_file = self.state_path(&format!("mount-attempt-{id}"));
        let _ = fs::create_dir_all(&node);
        let _ = fs::create_dir_all(&sync_dir);

        if self.backend_is_mounted(&node).await {
            if self.backend_probe_live(&node).await {
                let _ = fs::write(&fail_file, "0");
                if self.root_mode(id) != RootMode::Webdav {
                    // Fresh mount: drain before flipping. Under
                    // the shared sync lock, held across set-mode +
                    // link: if the background pass is draining
                    // this root now, stay in sync mode and retry
                    // next tick.
                    let Some(_lock) = try_acquire_file_lock(&self.state_path("sync.lock")) else {
                        return;
                    };
                    self.sync_one_root(id, MOUNT_SRC).await;
                    self.set_root_mode(id, RootMode::Webdav);
                    let _ = self.link_root(id, &node);
                    return;
                }
                let _ = self.link_root(id, &node);
                return;
            }
            let fails = read_number_file(&fail_file, 0).saturating_add(1);
            let _ = fs::write(&fail_file, fails.to_string());
            // Two strikes and the mount is wedged by
            // definition (a listing that hangs twice at 5 s is not
            // "slow under load"): tear it down even when the bridge
            // is reachable again.
            if fails >= 2 {
                self.backend_unmount_force(&node).await;
                if !self.backend_is_mounted(&node).await {
                    let _ = fs::write(&fail_file, "0");
                    let _ = fs::write(&attempt_file, super::epoch_secs().to_string());
                    self.set_root_mode(id, RootMode::Sync);
                    let _ = self.link_root(id, &sync_dir);
                }
            }
            return;
        }

        // Not mounted: at most one attempt per five minutes so a
        // bridge outage does not spin mount attempts; the sync dir
        // serves the canonical link meanwhile.
        let mount_now = super::epoch_secs();
        let mut mount_last = read_number_file(&attempt_file, 0);
        // Clamp implausible stamps (future or absurdly long) to
        // "never tried".
        if mount_last.to_string().len() > 12 || mount_last > mount_now {
            mount_last = 0;
        }
        if mount_last != 0 && mount_now.saturating_sub(mount_last) < MOUNT_RETRY_SECS {
            if self.root_mode(id) != RootMode::Sync {
                self.set_root_mode(id, RootMode::Sync);
            }
            let _ = self.link_root(id, &sync_dir);
            return;
        }
        let _ = fs::write(&attempt_file, mount_now.to_string());
        if self.backend_mount_webdav(id, &node).await {
            // Drain under the shared lock before flipping; if the
            // background pass holds it, the mounted branch above
            // drains next tick instead.
            if let Some(_lock) = try_acquire_file_lock(&self.state_path("sync.lock")) {
                self.sync_one_root(id, MOUNT_SRC).await;
                self.set_root_mode(id, RootMode::Webdav);
                let _ = fs::write(&fail_file, "0");
                let _ = self.link_root(id, &node);
            }
        } else {
            self.set_root_mode(id, RootMode::Sync);
            let _ = self.link_root(id, &sync_dir);
        }
    }

    /// Unmounts and unlinks roots whose id disappeared from
    /// `.reims-folders` (the shell `sweep_removed_roots`): sync
    /// dirs and sync state are KEPT (a re-added id becomes
    /// reachable again with its fallback copy intact). Runs under
    /// the sync lock; a still-mounted node keeps its mode/probe
    /// files and link so the next tick retries.
    async fn sweep_removed_roots(&self, folder_ids: &[String]) {
        let Some(_lock) = try_acquire_file_lock(&self.state_path("sync.lock")) else {
            return;
        };
        let mut removed: Vec<(String, PathBuf)> = Vec::new();
        if let Ok(entries) = fs::read_dir(self.config.state_dir()) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(removed_id) = name.strip_prefix("mount-node-").map(str::to_owned) else {
                    continue;
                };
                if entry.path().is_dir() {
                    removed.push((removed_id, entry.path()));
                }
            }
        }
        for (removed_id, node_dir) in &removed {
            if !valid_root_id(removed_id) || removed_id == "share" {
                continue;
            }
            if folder_ids.iter().any(|id| id == removed_id) {
                continue;
            }
            if self.backend_is_mounted(node_dir).await {
                self.backend_unmount_force(node_dir).await;
            }
            if self.backend_is_mounted(node_dir).await {
                continue;
            }
            let removed_link = root_link_path(self.config.home_dir(), removed_id);
            if fs::symlink_metadata(&removed_link).is_ok_and(|m| m.file_type().is_symlink()) {
                let _ = remove_symlink(&removed_link);
            }
            let _ = fs::remove_dir(node_dir);
            for stale in [
                format!("mount-mode-{removed_id}"),
                format!("mount-probe-{removed_id}.count"),
                format!("mount-attempt-{removed_id}"),
            ] {
                let _ = fs::remove_file(self.state_path(&stale));
            }
        }
    }

    /// The whole mount pass (the shell `mount_tick_roots`, run
    /// under the mount lock by the caller): default root first,
    /// then every named root from a successful folders fetch, then
    /// the removed-roots sweep.
    async fn mount_tick_roots(&self) {
        if self.ensure_root_layout("share").await {
            self.mount_tick_root("share").await;
        }
        if let Some(folder_ids) = self.fetch_folders().await {
            for folder_id in &folder_ids {
                if !valid_root_id(folder_id) || folder_id == "share" {
                    continue;
                }
                if self.ensure_root_layout(folder_id).await {
                    self.mount_tick_root(folder_id).await;
                }
            }
            self.sweep_removed_roots(&folder_ids).await;
        }
    }

    /// Takes the mount lock and runs one mount pass: false when
    /// another holder has it (the shell loser's silent skip).
    async fn run_mount_tick_worker(&self) -> bool {
        let _ = fs::create_dir_all(self.config.state_dir());
        let Some(_lock) = try_acquire_file_lock(&self.state_path("mount.lock")) else {
            return false;
        };
        self.mount_tick_roots().await;
        true
    }
}

/// Moves `src` onto `dest`, replacing an existing dest file when
/// the running platform's rename refuses to (windows): the caller
/// has already verified the destination did not change under the
/// transfer, so the remove is the shell `mv`'s own overwrite.
fn move_replace(src: &Path, dest: &Path) -> bool {
    if fs::rename(src, dest).is_ok() {
        return true;
    }
    if fs::remove_file(dest).is_ok() {
        return fs::rename(src, dest).is_ok();
    }
    false
}

/// Removes a file or a directory tree (the legacy-migration copy
/// fallback's cleanup).
fn remove_path_recursive(path: &Path) -> bool {
    if path.is_dir() && !path.is_symlink() {
        fs::remove_dir_all(path).is_ok()
    } else {
        fs::remove_file(path).is_ok()
    }
}

/// Collects every regular file below `dir` as `(slash-joined
/// relative path, full path)` without following symlinks (the
/// shell `find -type f` walk).
fn collect_local_files(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_local_files(&path, base, out);
        } else if file_type.is_file()
            && let Ok(relative) = path.strip_prefix(base)
        {
            let rel = relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if !rel.is_empty() {
                out.push((rel, path));
            }
        }
    }
}

impl super::Agent {
    /// Overrides the mount backend (the test seam for the mount
    /// listing, live probe and `mount_webdav` spawn: tests inject
    /// a fake so no test touches a real mount). The production
    /// default is [`RealMountBackend`].
    #[must_use]
    pub fn with_mount_backend(mut self, backend: Arc<dyn MountBackend>) -> Self {
        self.mount_backend = backend;
        self
    }

    /// Runs one mount pass synchronously (the mount-tick worker's
    /// body without the spawn): false when the mount lock is held
    /// elsewhere. Tests and the cadence spawn share this door.
    pub async fn run_mount_tick_once(&self) -> bool {
        ShareRuntime::from_agent(self).run_mount_tick_worker().await
    }

    /// Runs one background sync pass synchronously: false when the
    /// sync lock is held elsewhere (the worker then skips its tick
    /// silently, like the shell loser).
    pub async fn run_sync_worker_once(&self) -> bool {
        ShareRuntime::from_agent(self).run_sync_worker().await
    }

    /// Mount maintenance on its slow cadence (the shell
    /// `maybe_start_mount_tick`): probes and drains run on a
    /// spawned task under the mount lock so a wedged mount can
    /// never stall the 1 s clipboard loop.
    pub(super) fn maybe_start_mount_tick(&self) {
        let runtime = ShareRuntime::from_agent(self);
        tokio::spawn(async move {
            runtime.run_mount_tick_worker().await;
        });
    }

    /// The share-sync cadence (the shell background sync subshell):
    /// spawned under the sync lock with `counter_src="sync"`; a
    /// contended loser exits without touching anything.
    pub(super) fn sync_share_roots(&self) {
        let runtime = ShareRuntime::from_agent(self);
        tokio::spawn(async move {
            runtime.run_sync_worker().await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_runtime(dir: &Path) -> (ShareRuntime, PathBuf) {
        let home = dir.join("home");
        let state = home.join("state");
        fs::create_dir_all(&state).expect("state dir");
        let config = super::super::AgentConfig::new("127.0.0.1:9", "secret", state.clone())
            .with_home_dir(home.clone());
        let runtime = ShareRuntime {
            config,
            client: BridgeClient::new("127.0.0.1:9", "secret"),
            backend: Arc::new(RealMountBackend::new(
                "http://127.0.0.1:9",
                "secret",
                &state,
            )),
        };
        (runtime, home)
    }

    #[test]
    fn cred_field_is_big_endian_length_plus_bytes() {
        // Golden bytes of the shell cred_field for the mount user.
        assert_eq!(
            RealMountBackend::cred_field("reims"),
            vec![0, 0, 0, 5, b'r', b'e', b'i', b'm', b's']
        );
        assert_eq!(RealMountBackend::cred_field(""), vec![0, 0, 0, 0]);
        let multibyte = RealMountBackend::cred_field("é");
        // Length counts BYTES (printf '%s' | wc -c), not chars.
        assert_eq!(multibyte, vec![0, 0, 0, 2, 0xC3, 0xA9]);
    }

    #[test]
    fn base64_encode_matches_the_shell_spelling() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(base64_encode(b"sub/note.txt"), "c3ViL25vdGUudHh0");
    }

    #[test]
    fn valid_root_id_matches_the_shell_class() {
        assert!(valid_root_id("extra"));
        assert!(valid_root_id("a.b_c-1"));
        assert!(!valid_root_id(""));
        assert!(!valid_root_id("."));
        assert!(!valid_root_id(".."));
        assert!(!valid_root_id("a/b"));
        assert!(!valid_root_id("a b"));
        assert!(!valid_root_id("привет"));
    }

    #[test]
    fn root_paths_match_the_shell_layout() {
        let home = Path::new("/home/guest");
        let state = Path::new("/home/guest/.local/share/reims");
        assert_eq!(
            root_link_path(home, "share"),
            Path::new("/home/guest/ReimsShare")
        );
        assert_eq!(
            root_link_path(home, "extra"),
            Path::new("/home/guest/ReimsShare-extra")
        );
        assert_eq!(root_node_path(state, "share"), state.join("mount-node"));
        assert_eq!(
            root_node_path(state, "extra"),
            state.join("mount-node-extra")
        );
        assert_eq!(root_sync_path(state, "share"), state.join("share-sync"));
        assert_eq!(
            root_sync_path(state, "extra"),
            state.join("share-sync-extra")
        );
        assert_eq!(root_dav_path("share"), "/dav");
        assert_eq!(root_dav_path("extra"), "/davf/extra");
    }

    #[test]
    fn root_mode_defaults_to_sync_and_persists_without_newline() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (runtime, _home) = test_runtime(dir.path());
        assert_eq!(runtime.root_mode("share"), RootMode::Sync, "missing file");
        runtime.set_root_mode("share", RootMode::Webdav);
        assert_eq!(runtime.root_mode("share"), RootMode::Webdav);
        assert_eq!(
            fs::read_to_string(runtime.state_path("mount-mode-share")).expect("mode file"),
            "webdav",
            "no trailing newline, like the shell printf"
        );
        runtime.set_root_mode("share", RootMode::Sync);
        assert_eq!(
            fs::read_to_string(runtime.state_path("mount-mode-share")).expect("mode file"),
            "sync"
        );
        fs::write(runtime.state_path("mount-mode-share"), "bogus").expect("seed");
        assert_eq!(runtime.root_mode("share"), RootMode::Sync, "unknown value");
        fs::write(runtime.state_path("mount-mode-share"), "webdav\n").expect("seed");
        assert_eq!(
            runtime.root_mode("share"),
            RootMode::Webdav,
            "trailing newline tolerated like $(cat)"
        );
    }

    #[test]
    fn listing_shows_mounted_matches_only_the_exact_mountpoint() {
        let listing = "\
            /dev/disk1s1 on / (apfs, sealed, local, journaled)\n\
            //reims@10.0.2.2/dav on /Users/guest/.local/share/reims/mount-node (webdav, nodev, nosuid)\n\
            //reims@10.0.2.2/davf/x on /Users/guest/My Share (webdav, nodev)\n";
        assert!(listing_shows_mounted(
            listing,
            Path::new("/Users/guest/.local/share/reims/mount-node")
        ));
        assert!(
            listing_shows_mounted(listing, Path::new("/Users/guest/My Share")),
            "a mountpoint with a space still matches literally"
        );
        // A sibling sharing the path as a prefix is not this mount:
        // the required ` (` after the path keeps it out.
        assert!(!listing_shows_mounted(
            listing,
            Path::new("/Users/guest/.local/share/reims/mount-nod")
        ));
        assert!(!listing_shows_mounted(
            listing,
            Path::new("/Users/guest/.local/share/reims/mount-node-extra")
        ));
        assert!(!listing_shows_mounted(
            listing,
            Path::new("/Users/guest/Share")
        ));
        assert!(!listing_shows_mounted("", Path::new("/")));
    }

    #[test]
    fn cred_bytes_builds_the_golden_fd3_blob_and_refuses_long_tokens() {
        let mut expected = Vec::new();
        expected.extend_from_slice(&[0, 0, 0, 5, b'r', b'e', b'i', b'm', b's']);
        expected.extend_from_slice(&[0, 0, 0, 6, b's', b'e', b'c', b'r', b'e', b't']);
        expected.extend_from_slice(&[0, 0, 0, 0]);
        expected.extend_from_slice(&[0, 0, 0, 0]);
        expected.extend_from_slice(&[0, 0, 0, 0]);
        assert_eq!(cred_bytes("secret"), Some(expected));
        assert!(cred_bytes(&"t".repeat(255)).is_some(), "255 bytes fits");
        assert_eq!(cred_bytes(&"t".repeat(256)), None, "256+ refuses");
    }

    #[test]
    fn rel_escapes_pins_the_manifest_rejection_class() {
        for bad in [
            "/abs/path",
            "a\\b",
            "..",
            "../up",
            "a/..",
            "a/../b",
            "a\tb",
            "a\u{1f}b",
            "a\u{7f}b",
            "\u{0}name",
        ] {
            assert!(rel_escapes(bad), "reject {bad:?}");
        }
        for good in [
            "a/b.txt",
            "a..b",
            ".hidden/x",
            "a/./b",
            "sub dir/отчёт.pdf",
            "x",
        ] {
            assert!(!rel_escapes(good), "allow {good:?}");
        }
    }

    #[test]
    fn decide_sync_action_covers_the_presence_change_table() {
        use SyncAction::{DeleteRemote, Download, Skip, Upload};
        // (local_present, has_state, remote_changed, local_changed)
        // -> (action, conflict). With no state line the caller
        // defaults both changed flags to true.
        let cases = [
            // Missing locally.
            ((false, false, false, false), (Download, false)),
            ((false, false, false, true), (Download, false)),
            ((false, false, true, false), (Download, false)),
            ((false, false, true, true), (Download, false)),
            ((false, true, false, false), (DeleteRemote, false)),
            ((false, true, false, true), (DeleteRemote, false)),
            ((false, true, true, false), (Download, false)),
            ((false, true, true, true), (Download, false)),
            // Present locally.
            ((true, false, false, false), (Skip, false)),
            ((true, false, false, true), (Upload, false)),
            ((true, false, true, false), (Download, false)),
            ((true, false, true, true), (Download, false)),
            ((true, true, false, false), (Skip, false)),
            ((true, true, false, true), (Upload, false)),
            ((true, true, true, false), (Download, false)),
            ((true, true, true, true), (Download, true)),
        ];
        for ((present, state, remote, local), expected) in cases {
            assert_eq!(
                decide_sync_action(present, state, remote, local),
                expected,
                "present={present} state={state} remote_changed={remote} local_changed={local}"
            );
        }
    }

    #[test]
    fn run_bounded_with_stdin_missing_binary_reads_as_failed_run() {
        let run = run_bounded_with_stdin(
            "reims-guest-agent-nonexistent-binary",
            &[],
            Some(b"payload"),
            Duration::from_secs(1),
        );
        assert!(!run.timed_out);
        assert_eq!(run.code, None);
        assert!(run.stdout.is_empty());
        assert!(
            !run.stdin_written,
            "nothing could be fed to a missing binary"
        );
        assert!(!run.success());
    }

    #[cfg(unix)]
    fn write_stub_script(dir: &Path, name: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join(name);
        fs::write(&path, script).expect("write stub script");
        let mut permissions = fs::metadata(&path).expect("stub stat").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).expect("stub chmod");
        path
    }

    #[cfg(unix)]
    #[test]
    fn run_bounded_with_stdin_echoes_the_payload_to_stdout() {
        let dir = tempfile::tempdir().expect("temp dir");
        let script = write_stub_script(dir.path(), "echo-stdin", "#!/bin/sh\ncat\n");
        let run = run_bounded_with_stdin(
            script.to_str().expect("script path"),
            &[],
            Some(b"hello stdin"),
            Duration::from_secs(5),
        );
        assert!(
            run.success(),
            "code={:?} timed_out={}",
            run.code,
            run.timed_out
        );
        assert!(run.stdin_written);
        assert_eq!(run.stdout, b"hello stdin");
    }

    #[cfg(unix)]
    #[test]
    fn run_bounded_with_stdin_kills_a_child_past_the_deadline() {
        let dir = tempfile::tempdir().expect("temp dir");
        let script = write_stub_script(dir.path(), "sleeper", "#!/bin/sh\nsleep 30\n");
        let started = Instant::now();
        let run = run_bounded_with_stdin(
            script.to_str().expect("script path"),
            &[],
            None,
            Duration::from_millis(300),
        );
        assert!(run.timed_out, "the sleeper must be killed as timed out");
        assert_eq!(run.code, None);
        assert!(!run.success());
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "TERM grace plus kill must stay bounded: {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_bounded_with_stdin_grandchild_holding_stdout_still_returns() {
        // The child exits at once, but its background grandchild
        // inherits (and holds) the stdout pipe: the reader thread
        // never sees EOF, so the run must come back at the deadline
        // as timed out instead of blocking on the pipe.
        let dir = tempfile::tempdir().expect("temp dir");
        let script = write_stub_script(dir.path(), "spawner", "#!/bin/sh\nsleep 5 &\necho done\n");
        let started = Instant::now();
        let run = run_bounded_with_stdin(
            script.to_str().expect("script path"),
            &[],
            None,
            Duration::from_secs(1),
        );
        let elapsed = started.elapsed();
        assert!(
            run.timed_out,
            "stdout held by the grandchild reads as timed out"
        );
        assert!(!run.success());
        assert!(
            elapsed >= Duration::from_millis(900) && elapsed < Duration::from_secs(4),
            "returns at the deadline, not when the grandchild ends: {elapsed:?}"
        );
    }

    #[test]
    fn state_line_finds_the_first_tab_prefixed_match() {
        let contents = "Zg==\t1\t2\t3\t4\nZm9v\t10\t20\t30\t40\nZm9vYmFy\t5\t5\t5\t5\n";
        let found = find_state_line(contents, "Zm9v").expect("state line");
        assert_eq!(found.local_mtime, "10");
        assert_eq!(found.local_size, "20");
        assert_eq!(found.remote_mtime, "30");
        assert_eq!(found.remote_size, "40");
        assert_eq!(found.raw, "Zm9v\t10\t20\t30\t40");
        assert!(find_state_line(contents, "Zm9").is_none());
        let partial = find_state_line("Zm9vYmFy\t5\t5\t5\t5\n", "Zm9v");
        assert!(partial.is_none(), "prefix without TAB must not match");
    }

    #[test]
    fn append_state_line_writes_the_five_field_tsv() {
        let mut lines = Vec::new();
        append_state_line(
            &mut lines,
            "aGVsbG8=",
            &LocalStat {
                mtime: 111,
                size: 22,
                inode: 333,
            },
            "444",
            "22",
        );
        assert_eq!(lines, ["aGVsbG8=\t111\t22\t444\t22"]);
    }

    #[test]
    fn file_lock_excludes_a_second_acquire_and_releases_on_drop() {
        let dir = tempfile::tempdir().expect("temp dir");
        let lock = dir.path().join("sync.lock");
        let first = try_acquire_file_lock(&lock).expect("first lock");
        assert!(
            try_acquire_file_lock(&lock).is_none(),
            "second acquire fails while held"
        );
        drop(first);
        let second = try_acquire_file_lock(&lock).expect("lock after release");
        drop(second);
        assert!(lock.exists(), "the lock file itself is never deleted");
    }

    #[test]
    fn link_root_flips_the_canonical_symlink_atomically() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (runtime, home) = test_runtime(dir.path());
        let state = runtime.config.state_dir().to_path_buf();
        let node = root_node_path(&state, "share");
        let sync_dir = root_sync_path(&state, "share");
        fs::create_dir_all(&node).expect("node dir");
        fs::create_dir_all(&sync_dir).expect("sync dir");

        assert!(runtime.link_root("share", &sync_dir));
        assert_eq!(
            fs::read_link(home.join("ReimsShare")).expect("link target"),
            sync_dir
        );
        assert!(runtime.link_root("share", &node));
        assert_eq!(
            fs::read_link(home.join("ReimsShare")).expect("link target after flip"),
            node
        );
        // A real directory at the link path is never replaced.
        let extra_link = root_link_path(&home, "extra");
        fs::create_dir_all(&extra_link).expect("real dir at link path");
        assert!(!runtime.link_root("extra", &sync_dir));
        assert!(extra_link.is_dir() && !extra_link.is_symlink());
    }
}
