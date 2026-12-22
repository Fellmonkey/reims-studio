//! Phase 2e: the frontmost identity report, the wingeom helper
//! lifecycle (per-generation FIFO + reader), overlayd supervision
//! and signal-driven graceful shutdown — the last phase-2 pieces,
//! ported from `clip-agent.sh` (`report_frontmost`,
//! `maybe_start_wingeom`, `maybe_start_overlay`,
//! `cleanup_on_signal`) and split out of `agent.rs` for the
//! workspace source-files line cap. This module owns every spawn
//! of the resident helpers; it is on the architecture allowlist
//! deliberately.
//!
//! The helper binaries are the operator-installed ones in the
//! state dir (`wingeom` / `overlayd` beside the agent state, as in
//! the shell agent): absent or non-executable means the feature is
//! silently skipped, exactly like the shell's `[ -x ... ]` gates.
//! The guest is macOS-only, so the FIFO/`ps`/`kill -0` lifecycle
//! is `cfg(unix)`; off unix the starters are no-ops (the identity
//! report still runs, which is what the non-macOS tests exercise).
//!
//! `mkfifo` goes through the external `mkfifo` command (the same
//! tool the shell agent calls) rather than a libc `extern`:
//! `std` has no FIFO creation, and the libc signature's mode type
//! differs per OS (u16 on Darwin, u32 on Linux), so the subprocess
//! keeps this module free of unsafe FFI for one short spawn per
//! helper generation.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

use super::*;

#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// `O_NONBLOCK` for the FIFO open (0x0004 on macOS/BSD, 0x0800 on
/// Linux): the guest is macOS-only, but the reader also builds on Linux.
#[cfg(unix)]
const O_NONBLOCK: i32 = if cfg!(target_os = "macos") {
    0x0004
} else {
    0x0800
};

/// Borrowed supervisor state for the resident helpers: the owned
/// child processes (the authoritative liveness signal), the wingeom
/// reader thread, and the wingeom generation counter the shell
/// starter derives FIFO names from.
#[derive(Default)]
pub(super) struct HelperState {
    /// The owned `wingeom` helper child, when spawned by this agent.
    wingeom_child: Option<std::process::Child>,
    /// The FIFO reader thread forwarding wingeom lines (unix only:
    /// there is no FIFO off unix).
    #[cfg(unix)]
    wingeom_reader: Option<JoinHandle<()>>,
    /// Per-generation FIFO counter (the shell `wingeom_gen_counter`).
    #[cfg(unix)]
    wingeom_gen: u64,
    /// Shutdown flag the wingeom FIFO reader checks, so cleanup can stop
    /// it promptly instead of hanging on a wedged read (unix only).
    #[cfg(unix)]
    wingeom_reader_quit: Arc<AtomicBool>,
    /// The owned `overlayd` helper child, when spawned by this agent.
    overlay_child: Option<std::process::Child>,
}

/// Terminates and reaps the child in `slot`, returning whether one
/// was present (the shell trap's kill-then-wait per job).
fn reap_child(slot: &mut Option<std::process::Child>) -> bool {
    match slot.take() {
        Some(mut child) => {
            super::share::terminate_child_grace(&mut child);
            let _ = child.wait();
            true
        }
        None => false,
    }
}

/// Reads a pidfile the shell way: the file's digits only (one
/// trailing CR/LF pair tolerated), else `None` (the shell's
/// `''|*[!0-9]*` case on the captured contents). Delegates the
/// digits parse to the canonical `config::parse_digits_option`,
/// narrowed to the `u32` pid range here (overflow above `u32`
/// reads as absent, like the shell's non-numeric cases).
#[cfg(unix)]
fn read_pidfile(path: &Path) -> Option<u32> {
    let text = fs::read_to_string(path).ok()?;
    u32::try_from(parse_digits_option(&text)?).ok()
}

/// Writes a pidfile best-effort in the shell form: digits, no
/// newline (the starter's `printf '%s' "$pid" > pidfile`).
#[cfg(unix)]
fn write_pidfile(path: &Path, pid: u32) {
    let _ = fs::write(path, pid.to_string());
}

/// True when `path` is an executable regular file (the shell's
/// `[ -x ... ]` gate on the helper binaries).
#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// The `kill -0` liveness probe (the shell's `kill -0 "$pid"`).
#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    #[expect(
        unsafe_code,
        reason = "kill(pid, 0) signalling liveness probe mirrors the shell kill -0 check"
    )]
    // SAFETY: matches the libc `int kill(pid_t, int)` prototype; called
    // only with a positive pid and signal 0 (or 15 for our own child).
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 is a pure existence probe on a pid we read
    // from our own pidfile or child handle; nothing is delivered.
    #[expect(
        unsafe_code,
        reason = "kill(pid, 0) signalling liveness probe mirrors the shell kill -0 check"
    )]
    unsafe {
        kill(pid, 0) == 0
    }
}

/// The `ps -ww -p <pid> -o command=` output for `pid`, trimmed
/// (the shell's command capture: command substitution drops the
/// trailing newline).
#[cfg(unix)]
fn ps_command(pid: u32) -> Option<String> {
    let pid_text = pid.to_string();
    let args: Vec<&OsStr> = ["-ww", "-p", pid_text.as_str(), "-o", "command="]
        .into_iter()
        .map(OsStr::new)
        .collect();
    let run = super::share::run_bounded("ps", &args, Duration::from_secs(5), true);
    run.success()
        .then(|| String::from_utf8_lossy(&run.stdout).trim().to_owned())
}

/// The shell's helper-alive probe by pidfile: numeric pid, alive
/// under `kill -0`, and the exact `ps` command match against the
/// helper binary path (a recycled pid running something else does
/// not count).
#[cfg(unix)]
fn pidfile_helper_alive(pidfile: &Path, bin: &Path) -> bool {
    let Some(pid) = read_pidfile(pidfile) else {
        return false;
    };
    process_alive(pid) && ps_command(pid).is_some_and(|command| ps_command_matches(&command, bin))
}

/// Creates a FIFO at `path` through the external `mkfifo` tool
/// (see the module doc for why not a libc call). False when the
/// tool is missing or refuses — the shell starter then returns
/// silently without spawning anything.
#[cfg(unix)]
fn mkfifo(path: &Path) -> bool {
    let args = [OsStr::new(path)];
    super::share::run_bounded("mkfifo", &args, Duration::from_secs(5), false).success()
}

/// The one-forward-per-second gate of the wingeom reader (the
/// shell reader's `wg_last_forward` epoch-second check: a line is
/// forwarded only when at least a second has passed since the
/// previous forward; intermediate lines are dropped/coalesced).
/// Platform-free on purpose (only the reader thread consuming it
/// is unix-only), so the gate is unit-tested on every host.
#[derive(Debug, Default)]
struct ForwardThrottle {
    last_forward: Option<Instant>,
}

impl ForwardThrottle {
    #[cfg_attr(
        not(any(unix, test)),
        expect(
            dead_code,
            reason = "only the unix wingeom reader consumes the throttle in production; the platform-free gate is unit-tested on every host"
        )
    )]
    fn allow(&mut self, now: Instant) -> bool {
        if self
            .last_forward
            .is_some_and(|last| now.duration_since(last) < Duration::from_secs(1))
        {
            return false;
        }
        self.last_forward = Some(now);
        true
    }
}

/// Reads `fifo` line by line on its own thread (the shell reader
/// subshell's shape): lines starting with `{` are forwarded to
/// `POST /active-window` through a detached spawn, throttled to
/// one per second; every other line is dropped. The thread ends when
/// cleanup sets the quit flag (bounded join), not on a writer's EOF:
/// it holds a write end itself so the FIFO never reads as closed.
#[cfg(unix)]
fn run_wingeom_reader(
    fifo: &Path,
    client: BridgeClient,
    handle: tokio::runtime::Handle,
    quit: Arc<AtomicBool>,
) {
    use std::io::Read;
    // Open read-write and non-blocking: a read-only non-blocking FIFO reports
    // EOF until the first writer appears, so the reader could exit before
    // `start_wingeom` opened the write end - and that open then blocked
    // forever. Holding a write end ourselves keeps the pipe alive; the
    // `quit` flag and the bounded join in cleanup end the thread.
    use std::os::unix::fs::OpenOptionsExt;
    let Ok(mut file) = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(O_NONBLOCK)
        .open(fifo)
    else {
        return;
    };
    let mut pending: Vec<u8> = Vec::new();
    let mut scratch = [0_u8; 4096];
    let mut throttle = ForwardThrottle::default();
    loop {
        if quit.load(Ordering::Relaxed) {
            break;
        }
        match file.read(&mut scratch) {
            Ok(0) => {
                // No writer right now (or a closed one): keep the reader
                // alive for the next generation instead of exiting.
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            Ok(n) => pending.extend_from_slice(&scratch[..n]),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(_) => break,
        }
        // Split complete lines out of the accumulated bytes; a line may
        // straddle reads, so the scan runs on the whole pending buffer.
        while let Some(pos) = pending.iter().position(|&byte| byte == b'\n') {
            let raw = pending.drain(..=pos).collect::<Vec<u8>>();
            let mut line = String::from_utf8_lossy(&raw).into_owned();
            line.pop(); // trailing '\n'
            let line = line.trim_end_matches('\r');
            if line.starts_with('{') && throttle.allow(Instant::now()) {
                let client = client.clone();
                let body = line.to_owned();
                handle.spawn(async move {
                    let _ = client.post_active_window(&body).await;
                });
            }
        }
    }
}

/// Formats the frontmost identity report body (the shell
/// `report_frontmost` object): bundle and name JSON-escaped, pid a
/// bare number with non-numeric/negative readings sanitized to 0.
pub(super) fn format_identity_report(app: &crate::FrontmostApp) -> String {
    let pid = if app.pid < 0 { 0 } else { app.pid };
    format!(
        "{{\"bundle\":\"{}\",\"name\":\"{}\",\"pid\":{}}}",
        json_escape(&app.bundle_id),
        json_escape(&app.name),
        pid
    )
}

/// The cloneable graceful-shutdown trigger: signals (installed by
/// [`Agent::run`]) and tests share it, so a test can stop a running
/// agent through the same path a SIGTERM takes, without signalling
/// the test process itself.
#[derive(Clone)]
pub struct ShutdownHandle {
    state: Arc<ShutdownState>,
}

struct ShutdownState {
    requested: AtomicBool,
    notify: Notify,
}

impl Default for ShutdownHandle {
    fn default() -> Self {
        Self {
            state: Arc::new(ShutdownState {
                requested: AtomicBool::new(false),
                notify: Notify::new(),
            }),
        }
    }
}

impl ShutdownHandle {
    /// Requests shutdown: the tick loop stops at its next select
    /// point and [`Agent::cleanup_children`] runs. Idempotent.
    pub fn request(&self) {
        self.state.requested.store(true, Ordering::Relaxed);
        self.state.notify.notify_waiters();
    }

    /// True once shutdown has been requested.
    #[must_use]
    pub fn is_requested(&self) -> bool {
        self.state.requested.load(Ordering::Relaxed)
    }

    /// Resolves when shutdown is requested (already-requested
    /// handles resolve at once).
    pub async fn wait(&self) {
        loop {
            if self.is_requested() {
                return;
            }
            let notified = self.state.notify.notified();
            tokio::pin!(notified);
            // Register before re-checking, so a request landing
            // between the check and the await cannot be lost.
            let _ = notified.as_mut().enable();
            if self.is_requested() {
                return;
            }
            notified.await;
        }
    }
}

impl Agent {
    /// The agent's graceful-shutdown trigger (clone it before
    /// handing the agent to [`Agent::run`]).
    #[must_use]
    pub fn shutdown_handle(&self) -> ShutdownHandle {
        self.shutdown.clone()
    }

    /// Requests graceful shutdown of the tick loop (the same flag
    /// the signal watcher sets on SIGTERM/Ctrl-C).
    pub fn request_shutdown(&self) {
        self.shutdown.request();
    }

    /// True once shutdown has been requested through any trigger.
    pub(super) fn shutdown_requested(&self) -> bool {
        self.shutdown.is_requested()
    }

    /// Spawns the signal watcher: SIGTERM (unix) and Ctrl-C set the
    /// shutdown flag; the tick loop owns the actual cleanup, so a
    /// signal racing a tick touches no agent state. Called once by
    /// [`Agent::run`]; the task is detached and dies with the
    /// runtime.
    pub(super) fn install_signal_watcher(&self) {
        let shutdown = self.shutdown.clone();
        tokio::spawn(async move {
            #[cfg(unix)]
            {
                let mut terminate =
                    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {},
                    _ = async {
                        match terminate.as_mut() {
                            Some(stream) => { stream.recv().await; }
                            None => std::future::pending::<()>().await,
                        }
                    } => {},
                }
                shutdown.request();
            }
            #[cfg(not(unix))]
            {
                let _ = tokio::signal::ctrl_c().await;
                shutdown.request();
            }
        });
    }

    /// Graceful-shutdown cleanup (the shell trap's job list):
    /// terminates and reaps the owned wingeom helper, overlayd and
    /// the FIFO reader thread, in job order, and returns how many
    /// helper children were reaped. No final overlay state is
    /// published (the shell trap writes none), and the mount
    /// credential descriptor needs no close: it is a per-attempt
    /// local in the mount backend, never held across ticks.
    /// Idempotent; also the test seam for the cleanup list.
    pub fn cleanup_children(&mut self) -> u32 {
        let mut reaped = 0;
        if reap_child(&mut self.helpers.wingeom_child) {
            reaped += 1;
        }
        if reap_child(&mut self.helpers.overlay_child) {
            reaped += 1;
        }
        #[cfg(unix)]
        self.reap_wingeom_reader();
        reaped
    }

    /// Stops and reaps the wingeom FIFO reader with a bounded join: the
    /// quit flag is set first, then the handle is joined for up to one
    /// second; a reader still stuck in a read is detached rather than
    /// letting shutdown hang (it exits on its own once the pipes close).
    #[cfg(unix)]
    fn reap_wingeom_reader(&mut self) {
        if let Some(reader) = self.helpers.wingeom_reader.take() {
            self.helpers
                .wingeom_reader_quit
                .store(true, Ordering::Relaxed);
            let deadline = Instant::now() + Duration::from_secs(1);
            while !reader.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if reader.is_finished() {
                let _ = reader.join();
            }
        }
    }

    /// The wingeom binary path in the state dir (the shell
    /// `wingeom_bin`).
    #[cfg(unix)]
    fn wingeom_bin(&self) -> PathBuf {
        self.state_path("wingeom")
    }

    /// The overlayd binary path in the state dir (the shell
    /// `overlay_bin`).
    #[cfg(unix)]
    fn overlay_bin(&self) -> PathBuf {
        self.state_path("overlayd")
    }

    /// True when the wingeom helper/reader pair is running: for a
    /// helper this agent spawned, the owned child handle (reaped
    /// by the probe) plus the reader thread; otherwise the shell's
    /// pidfile + `kill -0` + exact `ps` match plus the reader
    /// pidfile probe, so a helper surviving a previous agent life
    /// is neither duplicated nor trusted blindly.
    #[cfg(unix)]
    pub(super) fn wingeom_alive(&mut self) -> bool {
        enum Probe {
            Running(u32),
            Exited,
            Empty,
        }
        let probe = match &mut self.helpers.wingeom_child {
            Some(child) => match child.try_wait() {
                Ok(None) => Probe::Running(child.id()),
                _ => Probe::Exited,
            },
            None => Probe::Empty,
        };
        match probe {
            Probe::Running(pid) => {
                let reader_running = self
                    .helpers
                    .wingeom_reader
                    .as_ref()
                    .is_some_and(|reader| !reader.is_finished());
                self.pidfile_matches(pid) && reader_running
            }
            Probe::Exited => {
                self.helpers.wingeom_child = None;
                self.pidfile_wingeom_pair_alive()
            }
            Probe::Empty => self.pidfile_wingeom_pair_alive(),
        }
    }

    /// The pidfile half of [`Agent::wingeom_alive`]: the helper
    /// pidfile probe (`kill -0` plus the exact `ps` match), and
    /// the reader pidfile alive under `kill -0` (no `ps` match on
    /// the reader, exactly like the shell).
    #[cfg(unix)]
    fn pidfile_wingeom_pair_alive(&self) -> bool {
        if !pidfile_helper_alive(&self.state_path("wingeom.pid"), &self.wingeom_bin()) {
            return false;
        }
        read_pidfile(&self.state_path("wingeom-reader.pid")).is_some_and(process_alive)
    }

    /// Helper for the owned-child probes: the helper's pidfile
    /// still names `pid`.
    #[cfg(unix)]
    fn pidfile_matches(&self, pid: u32) -> bool {
        read_pidfile(&self.state_path("wingeom.pid")) == Some(pid)
    }

    /// Off unix the wingeom lifecycle does not exist (the guest is
    /// macOS-only), so the identity report is never suppressed.
    #[cfg(not(unix))]
    #[expect(
        clippy::unused_self,
        reason = "off unix the wingeom lifecycle is inert; the identity report always runs"
    )]
    pub(super) fn wingeom_alive(&mut self) -> bool {
        false
    }

    /// True when overlayd is running: for a helper this agent
    /// spawned, the owned child handle plus its pidfile; otherwise
    /// the shell's pidfile + `kill -0` + exact `ps` match.
    #[cfg(unix)]
    pub(super) fn overlay_alive(&mut self) -> bool {
        enum Probe {
            Running(u32),
            Exited,
            Empty,
        }
        let probe = match &mut self.helpers.overlay_child {
            Some(child) => match child.try_wait() {
                Ok(None) => Probe::Running(child.id()),
                _ => Probe::Exited,
            },
            None => Probe::Empty,
        };
        match probe {
            Probe::Running(pid) => read_pidfile(&self.state_path("overlayd.pid")) == Some(pid),
            Probe::Exited => {
                self.helpers.overlay_child = None;
                pidfile_helper_alive(&self.state_path("overlayd.pid"), &self.overlay_bin())
            }
            Probe::Empty => {
                pidfile_helper_alive(&self.state_path("overlayd.pid"), &self.overlay_bin())
            }
        }
    }

    /// Starts the wingeom geometry helper once (the shell
    /// `maybe_start_wingeom`, called on the mount cadence): when
    /// the binary is absent or the pair already runs, a silent
    /// no-op. Otherwise stale FIFOs/pidfiles are swept, a fresh
    /// per-generation FIFO (`wingeom.fifo-<agent>-<agent>-<gen>`,
    /// the shell's `$$-$self_pid` pair — both segments are the
    /// agent pid here) is created, the reader thread is started
    /// (its pidfile is written by this starter holding the agent
    /// pid: the reader is an in-process thread with no child pid,
    /// and the file keeps the shell's shape for the fallback
    /// probe), and the helper is spawned onto the FIFO with
    /// `REIMS_AGENT_PID` set, its pidfile written from the child
    /// pid. Owned remnants of a previous pair are terminated
    /// first (the shell instead relied on the helper dying of
    /// SIGPIPE/EOF once its reader endpoint closed).
    pub fn maybe_start_wingeom(&mut self) {
        #[cfg(unix)]
        self.start_wingeom_unix();
        #[cfg(not(unix))]
        {
            let _ = &self.helpers;
        }
    }

    /// The unix body of [`Agent::maybe_start_wingeom`].
    #[cfg(unix)]
    fn start_wingeom_unix(&mut self) {
        let bin = self.wingeom_bin();
        if !is_executable(&bin) {
            return;
        }
        if self.wingeom_alive() {
            return;
        }
        // Terminate owned remnants of a dead pair (a running
        // helper whose reader died, or an unreaped zombie).
        let _ = reap_child(&mut self.helpers.wingeom_child);
        self.reap_wingeom_reader();
        let state_dir = self.config.state_dir().to_path_buf();
        for name in ["wingeom.fifo", "wingeom.pid", "wingeom-reader.pid"] {
            let _ = fs::remove_file(state_dir.join(name));
        }
        if let Ok(entries) = fs::read_dir(&state_dir) {
            for entry in entries.flatten() {
                if entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("wingeom.fifo-")
                {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        self.helpers.wingeom_gen += 1;
        let agent_pid = std::process::id();
        let fifo = state_dir.join(format!(
            "wingeom.fifo-{agent_pid}-{agent_pid}-{}",
            self.helpers.wingeom_gen
        ));
        if !mkfifo(&fifo) {
            return;
        }
        let Some(handle) = tokio::runtime::Handle::try_current().ok() else {
            let _ = fs::remove_file(&fifo);
            return;
        };
        // A fresh quit handle per generation: the previous reader keeps the
        // old (set) flag and exits, while the new reader starts unset. A
        // shared flag stayed true after the first reap, so the new reader
        // exited immediately and the write-end open below blocked forever.
        self.helpers.wingeom_reader_quit = Arc::new(AtomicBool::new(false));
        let reader = std::thread::spawn({
            let fifo = fifo.clone();
            let client = self.client.clone();
            let quit = Arc::clone(&self.helpers.wingeom_reader_quit);
            move || run_wingeom_reader(&fifo, client, handle, quit)
        });
        self.helpers.wingeom_reader = Some(reader);
        write_pidfile(&state_dir.join("wingeom-reader.pid"), agent_pid);
        // Opening the write end rendezvouses with the reader
        // thread's open; the helper then inherits the descriptor
        // as its stdout (the shell's `> "$wingeom_gen_fifo"`).
        let Ok(write_end) = OpenOptions::new().write(true).open(&fifo) else {
            return;
        };
        let spawned = Command::new(&bin)
            .env("REIMS_AGENT_PID", agent_pid.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::from(write_end))
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(child) => {
                write_pidfile(&state_dir.join("wingeom.pid"), child.id());
                self.helpers.wingeom_child = Some(child);
            }
            Err(_) => {
                let _ = fs::remove_file(state_dir.join("wingeom.pid"));
            }
        }
    }

    /// Starts overlayd once (the shell `maybe_start_overlay`,
    /// called on the mount cadence): ensures `overlay.conf`
    /// defaults first (even when the binary is absent, exactly
    /// like the shell), then silently skips when the binary is
    /// absent or the helper already runs. The spawn gets
    /// `REIMS_AGENT_PID` and its pidfile is written from the child
    /// pid.
    pub fn maybe_start_overlay(&mut self) {
        self.overlay_ensure_conf();
        #[cfg(unix)]
        self.start_overlay_unix();
    }

    /// The unix body of [`Agent::maybe_start_overlay`].
    #[cfg(unix)]
    fn start_overlay_unix(&mut self) {
        let bin = self.overlay_bin();
        if !is_executable(&bin) {
            return;
        }
        if self.overlay_alive() {
            return;
        }
        let _ = reap_child(&mut self.helpers.overlay_child);
        let agent_pid = std::process::id();
        let spawned = Command::new(&bin)
            .env("REIMS_AGENT_PID", agent_pid.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(child) => {
                write_pidfile(&self.state_path("overlayd.pid"), child.id());
                self.helpers.overlay_child = Some(child);
            }
            Err(_) => {
                let _ = fs::remove_file(self.state_path("overlayd.pid"));
            }
        }
    }

    /// Reports the frontmost app identity to `POST /active-window`
    /// (the shell `report_frontmost`, on the every-4th-tick
    /// cadence): skipped while the wingeom pair runs (the two
    /// shapes must never overwrite each other) and when no
    /// frontmost app is reported. The post is the foreground fast
    /// post with errors ignored, as in the shell. True when a
    /// report was attempted.
    pub async fn report_frontmost(&mut self) -> bool {
        if self.wingeom_alive() {
            return false;
        }
        let app = match self.pasteboard.frontmost() {
            Ok(Some(app)) => app,
            _ => return false,
        };
        let body = format_identity_report(&app);
        let _ = self.client.post_active_window(&body).await;
        true
    }
}

impl std::fmt::Debug for ShutdownHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ShutdownHandle")
            .field("requested", &self.is_requested())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::FakePasteboard;

    fn test_agent(dir: &Path) -> Agent {
        Agent::new(
            AgentConfig::new("127.0.0.1:9", "secret", dir.to_path_buf()),
            Box::new(FakePasteboard::new()),
        )
    }

    #[test]
    fn identity_report_format_matches_the_shell_object() {
        let app = crate::FrontmostApp {
            bundle_id: String::from("com.apple.Terminal"),
            name: String::from("Term \"x\" \\y\u{1}"),
            pid: -1,
        };
        assert_eq!(
            format_identity_report(&app),
            r#"{"bundle":"com.apple.Terminal","name":"Term \"x\" \\y","pid":0}"#
        );
        let app = crate::FrontmostApp {
            bundle_id: String::new(),
            name: String::new(),
            pid: 123,
        };
        assert_eq!(
            format_identity_report(&app),
            r#"{"bundle":"","name":"","pid":123}"#
        );
    }

    #[test]
    fn forward_throttle_allows_first_then_once_per_second() {
        let mut throttle = ForwardThrottle::default();
        let start = Instant::now();
        assert!(throttle.allow(start), "first line forwards");
        assert!(!throttle.allow(start), "same instant is coalesced");
        assert!(
            !throttle.allow(start + Duration::from_millis(999)),
            "inside the second is coalesced"
        );
        assert!(
            throttle.allow(start + Duration::from_secs(1)),
            "one second later forwards again"
        );
        assert!(
            !throttle.allow(start + Duration::from_secs(1) + Duration::from_millis(500)),
            "the window restarts at each forward"
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_pidfile_parses_digits_only() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("x.pid");
        assert_eq!(read_pidfile(&path), None, "missing file");
        for (contents, expected) in [
            ("4242", Some(4242)),
            ("4242\n", Some(4242)),
            ("4242\r\n", Some(4242)),
            ("", None),
            ("abc", None),
            ("42x", None),
            ("-3", None),
            ("4 2", None),
        ] {
            fs::write(&path, contents).expect("write pidfile");
            assert_eq!(read_pidfile(&path), expected, "{contents:?}");
        }
        write_pidfile(&path, 77);
        assert_eq!(
            fs::read_to_string(&path).expect("read back"),
            "77",
            "digits, no newline"
        );
    }

    #[test]
    fn cleanup_children_with_no_helpers_reaps_nothing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut agent = test_agent(dir.path());
        assert_eq!(agent.cleanup_children(), 0);
        assert_eq!(agent.cleanup_children(), 0, "cleanup is idempotent");
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_children_terminates_and_reaps_tracked_helpers() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut agent = test_agent(dir.path());
        let sleeper = |slot: &mut Option<std::process::Child>| {
            let child = std::process::Command::new("/bin/sleep")
                .arg("30")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("sleeper spawn");
            let pid = child.id();
            *slot = Some(child);
            pid
        };
        let wingeom_pid = sleeper(&mut agent.helpers.wingeom_child);
        let overlay_pid = sleeper(&mut agent.helpers.overlay_child);
        assert!(process_alive(wingeom_pid), "wingeom sleeper running");
        assert!(process_alive(overlay_pid), "overlay sleeper running");
        assert_eq!(agent.cleanup_children(), 2, "both tracked children reaped");
        assert!(!process_alive(wingeom_pid), "wingeom sleeper gone");
        assert!(!process_alive(overlay_pid), "overlay sleeper gone");
        assert_eq!(agent.cleanup_children(), 0, "second cleanup is a no-op");
    }

    #[cfg(unix)]
    #[test]
    fn pidfile_helper_alive_requires_the_exact_ps_match() {
        // A copied `/bin/sh` under the helper name, spawned
        // arg-free with its stdin held open: its `ps` command is
        // exactly that path (helpers are spawned arg-free), so the
        // probe matches it — and refuses any other binary path.
        // A shell-script helper would read as the interpreter's
        // command line instead, which is why the lifecycle tests'
        // fake scripts rely on the owned-child probe, not this one.
        let dir = tempfile::tempdir().expect("temp dir");
        let bin = dir.path().join("wingeom");
        fs::copy("/bin/sh", &bin).expect("copy sleeper binary");
        let mut child = std::process::Command::new(&bin)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("sleeper spawn");
        let _stdin_held_open = child.stdin.take();
        let pidfile = dir.path().join("wingeom.pid");
        write_pidfile(&pidfile, child.id());
        assert!(
            pidfile_helper_alive(&pidfile, &bin),
            "exact ps command match counts"
        );
        assert!(
            !pidfile_helper_alive(&pidfile, &dir.path().join("other")),
            "a different binary path does not match"
        );
        drop(_stdin_held_open);
        super::super::share::terminate_child_grace(&mut child);
        let _ = child.wait();
        write_pidfile(&pidfile, child.id());
        assert!(
            !pidfile_helper_alive(&pidfile, &bin),
            "a dead pid does not count"
        );
    }
}
