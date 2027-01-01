//! Resident helper supervision: the frontmost identity report, the
//! wingeom v2 piped helper lifecycle (NDJSON stdout reader + forwarder),
//! overlayd supervision and signal-driven graceful shutdown. Split out of
//! `agent.rs` for the workspace source-files line cap. This module owns
//! every spawn of the resident helpers; it is on the architecture
//! allowlist deliberately.
//!
//! The helper binaries are the operator-installed ones in the
//! state dir (`wingeom` / `overlayd` beside the agent state):
//! absent or non-executable means the feature is silently skipped.
//! The guest is macOS-only, so the pipe/`ps`/`kill -0` lifecycle is
//! `cfg(unix)`; off unix the starters are no-ops (the identity report
//! still runs, which is what the non-macOS tests exercise).
//!
//! `wingeom` runs as `wingeom --v2` with stdin closed and stdout on a
//! pipe read by a reader thread: complete NDJSON lines are classified
//! by [`super::wingeom::WingeomFeed`] and queued in order to a poster
//! task that sends them to `POST /windows`, separate menu bar lines to
//! `POST /menubar` (and legacy summaries to `POST /active-window`). A failed
//! or exited helper is respawned on the agent tick with exponential backoff
//! (1 s doubling up to 30 s, reset once it has stayed up for 10 s).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

use super::*;

#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::thread::JoinHandle;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use super::wingeom::{MenubarPostGate, NdjsonFramer, WindowsPostGate, WingeomFeed};

/// First respawn delay after a wingeom child died or failed to spawn.
#[cfg(unix)]
const WINGEOM_BACKOFF_MIN: Duration = Duration::from_secs(1);
/// Upper bound of the wingeom respawn delay.
#[cfg(unix)]
const WINGEOM_BACKOFF_MAX: Duration = Duration::from_secs(30);
/// Uptime after which a healthy wingeom child resets the respawn backoff.
#[cfg(unix)]
const WINGEOM_STABLE_AFTER: Duration = Duration::from_secs(10);
/// Capacity of the stdout-line queue feeding the sequential poster task.
/// Bounded so a long bridge outage applies backpressure to the helper
/// instead of growing memory without limit.
#[cfg(unix)]
const WINGEOM_QUEUE_CAPACITY: usize = 64;

/// Borrowed supervisor state for the resident helpers: the owned
/// child processes (the authoritative liveness signal), the wingeom
/// stdout reader thread, and the respawn backoff clock.
#[derive(Default)]
pub(super) struct HelperState {
    /// The owned `wingeom` helper child, when spawned by this agent.
    wingeom_child: Option<std::process::Child>,
    /// The wingeom stdout reader thread (unix only: the helper runs
    /// as a piped child there).
    #[cfg(unix)]
    wingeom_reader: Option<JoinHandle<()>>,
    /// Shutdown flag the wingeom reader checks, so cleanup can stop it
    /// promptly even if the pipe read has not unblocked yet (unix only).
    #[cfg(unix)]
    wingeom_reader_quit: Arc<AtomicBool>,
    /// Earliest instant of the next wingeom respawn after an exit or
    /// failed spawn; absent once a spawn succeeds.
    #[cfg(unix)]
    wingeom_retry_at: Option<Instant>,
    /// Current exponential backoff delay (zero before the first failure
    /// and after the child has been stable for long enough).
    #[cfg(unix)]
    wingeom_backoff: Duration,
    /// When the current wingeom child was spawned, for the stability reset.
    #[cfg(unix)]
    wingeom_started_at: Option<Instant>,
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

/// Reads a pidfile: the file's digits only (one trailing CR/LF pair
/// tolerated), else `None`. Delegates the digits parse to the canonical
/// `config::parse_digits_option`, narrowed to the `u32` pid range here
/// (overflow above `u32` reads as absent).
#[cfg(unix)]
fn read_pidfile(path: &Path) -> Option<u32> {
    let text = fs::read_to_string(path).ok()?;
    u32::try_from(parse_digits_option(&text)?).ok()
}

/// Writes a pidfile best-effort: digits, no newline.
#[cfg(unix)]
fn write_pidfile(path: &Path, pid: u32) {
    let _ = fs::write(path, pid.to_string());
}

/// True when `path` is an executable regular file (the gate on the
/// helper binaries).
#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// The `kill -0` liveness probe.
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
/// (the trailing newline is dropped).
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

/// One ordered unit of work for the sequential poster task.
#[cfg(unix)]
enum PostItem {
    /// A v2 NDJSON line for `POST /windows`.
    Windows(String),
    /// A v1 menu bar NDJSON line for `POST /menubar`.
    Menubar(String),
    /// A legacy `POST /active-window` body (v2 summary or old v1 line).
    ActiveWindow(String),
}

/// Reads the helper's piped stdout on its own thread: bytes are framed
/// into complete lines ([`NdjsonFramer`]), classified by [`WingeomFeed`],
/// and the resulting forwards are pushed in order to a poster task on the
/// agent runtime. The poster runs a single sequential request at a time so
/// `POST /windows` lines reach the bridge in `seq` order; the bounded queue
/// applies backpressure to the helper during a bridge outage. The reader
/// exits on EOF (helper died/closed stdout) or when cleanup sets `quit`.
#[cfg(unix)]
fn run_wingeom_reader(
    mut stdout: std::process::ChildStdout,
    client: BridgeClient,
    handle: tokio::runtime::Handle,
    quit: Arc<AtomicBool>,
) {
    use std::io::Read;
    let (sender, mut receiver) = tokio::sync::mpsc::channel::<PostItem>(WINGEOM_QUEUE_CAPACITY);
    handle.spawn(async move {
        let mut gate = WindowsPostGate::new();
        let mut menubar_gate = MenubarPostGate::new();
        while let Some(item) = receiver.recv().await {
            match item {
                PostItem::Windows(line) => {
                    let now = Instant::now();
                    if !gate.allow(now) {
                        continue;
                    }
                    let result = client.post_windows(&line).await;
                    gate.record(now, result.err().and_then(|error| error.status()));
                }
                PostItem::Menubar(line) => {
                    let now = Instant::now();
                    if !menubar_gate.allow(now) {
                        continue;
                    }
                    let result = client.post_menubar(&line).await;
                    menubar_gate.record(now, result.err().and_then(|error| error.status()));
                }
                PostItem::ActiveWindow(body) => {
                    let _ = client.post_active_window(&body).await;
                }
            }
        }
    });
    let mut framer = NdjsonFramer::new();
    let mut feed = WingeomFeed::new();
    let mut buffer = [0_u8; 8192];
    loop {
        if quit.load(Ordering::Relaxed) {
            break;
        }
        let count = match stdout.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        for line in framer.push(&buffer[..count]) {
            let output = feed.process(&line);
            if output.post_windows {
                if sender.blocking_send(PostItem::Windows(line)).is_err() {
                    return;
                }
            } else if output.post_menubar && sender.blocking_send(PostItem::Menubar(line)).is_err()
            {
                return;
            }
            if let Some(summary) = output.active_window
                && sender
                    .blocking_send(PostItem::ActiveWindow(summary))
                    .is_err()
            {
                return;
            }
        }
    }
    // `sender` drops here; the poster drains already queued items and exits.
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

    /// Graceful-shutdown cleanup: terminates and reaps the owned
    /// wingeom helper, overlayd and the wingeom stdout reader thread,
    /// in that order, and returns how many helper children were reaped.
    /// The helper child is stopped first so its stdout pipe closes and
    /// the reader reaches EOF before the bounded join. Idempotent; also
    /// the test seam for the cleanup list.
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

    /// Stops and reaps the wingeom stdout reader with a bounded join: the
    /// quit flag is set first, then the handle is joined for up to one
    /// second; a reader still stuck in a read is detached rather than
    /// letting shutdown hang (it exits on its own once the pipe closes).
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

    /// The overlayd binary path in the state dir.
    #[cfg(unix)]
    fn overlay_bin(&self) -> PathBuf {
        self.state_path("overlayd")
    }

    /// True when the wingeom helper is running: for a helper this agent
    /// spawned, the owned child handle (reaped by the probe) plus the
    /// reader thread; a dead owned child is cleared and arms the respawn
    /// backoff. With no owned child, the pidfile probe (`kill -0` plus an
    /// exact `ps` match) and the reader pidfile check whether a helper
    /// from a previous agent life is still alive.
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
                let alive = self.pidfile_matches(pid) && reader_running;
                if alive
                    && self
                        .helpers
                        .wingeom_started_at
                        .is_some_and(|started| started.elapsed() >= WINGEOM_STABLE_AFTER)
                {
                    self.helpers.wingeom_backoff = Duration::ZERO;
                }
                alive
            }
            Probe::Exited => {
                self.helpers.wingeom_child = None;
                self.helpers.wingeom_started_at = None;
                self.record_wingeom_failure();
                false
            }
            Probe::Empty => self.pidfile_wingeom_pair_alive(),
        }
    }

    /// Arms the next wingeom respawn after a child exit or failed spawn:
    /// the delay starts at [`WINGEOM_BACKOFF_MIN`] and doubles up to
    /// [`WINGEOM_BACKOFF_MAX`] across consecutive failures.
    #[cfg(unix)]
    fn record_wingeom_failure(&mut self) {
        let next = if self.helpers.wingeom_backoff.is_zero() {
            WINGEOM_BACKOFF_MIN
        } else {
            (self.helpers.wingeom_backoff * 2).min(WINGEOM_BACKOFF_MAX)
        };
        self.helpers.wingeom_backoff = next;
        self.helpers.wingeom_retry_at = Some(Instant::now() + next);
    }

    /// The pidfile half of [`Agent::wingeom_alive`]: the helper
    /// pidfile probe (`kill -0` plus the exact `ps` match), and
    /// the reader pidfile alive under `kill -0` (no `ps` match on
    /// the reader).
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
    /// the pidfile + `kill -0` + exact `ps` match.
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

    /// Starts the wingeom v2 geometry helper when it is not running (called
    /// on every agent tick): a silent no-op when the binary is absent, the
    /// helper is alive, or the respawn backoff deadline has not passed.
    /// Otherwise owned remnants/pidfiles are cleaned, `wingeom --v2` is
    /// spawned with `REIMS_AGENT_PID` set, stdin closed, stdout piped to the
    /// NDJSON reader thread and stderr inherited (the agent log), and its
    /// pidfile is written from the child pid. The reader pidfile keeps the
    /// agent pid (the reader is an in-process thread, not a child).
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
        let now = Instant::now();
        if self
            .helpers
            .wingeom_retry_at
            .is_some_and(|retry_at| now < retry_at)
        {
            return;
        }
        let Some(handle) = tokio::runtime::Handle::try_current().ok() else {
            return;
        };
        // Terminate owned remnants of a previous child/reader (a running
        // helper whose reader died, or an unreaped zombie).
        let _ = reap_child(&mut self.helpers.wingeom_child);
        self.reap_wingeom_reader();
        let state_dir = self.config.state_dir().to_path_buf();
        for name in ["wingeom.pid", "wingeom-reader.pid"] {
            let _ = fs::remove_file(state_dir.join(name));
        }
        let agent_pid = std::process::id();
        let spawned = Command::new(&bin)
            .arg("--v2")
            .env("REIMS_AGENT_PID", agent_pid.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn();
        let Ok(mut child) = spawned else {
            self.record_wingeom_failure();
            return;
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = reap_child(&mut Some(child));
            self.record_wingeom_failure();
            return;
        };
        write_pidfile(&state_dir.join("wingeom.pid"), child.id());
        write_pidfile(&state_dir.join("wingeom-reader.pid"), agent_pid);
        // A fresh quit handle per child: the previous reader keeps the old
        // (set) flag and exits, while the new reader starts unset.
        self.helpers.wingeom_reader_quit = Arc::new(AtomicBool::new(false));
        let reader = std::thread::spawn({
            let client = self.client.clone();
            let quit = Arc::clone(&self.helpers.wingeom_reader_quit);
            move || run_wingeom_reader(stdout, client, handle, quit)
        });
        self.helpers.wingeom_reader = Some(reader);
        self.helpers.wingeom_child = Some(child);
        self.helpers.wingeom_started_at = Some(Instant::now());
        self.helpers.wingeom_retry_at = None;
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
        // exactly that path (the pidfile probe expects an arg-free
        // helper), so the probe matches it — and refuses any other
        // binary path. A shell-script helper would read as the
        // interpreter's command line instead, which is why the
        // lifecycle tests' fake scripts rely on the owned-child
        // probe, not this one.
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
