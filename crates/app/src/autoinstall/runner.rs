//! The recovery-only install state machine, over injected seams so it runs
//! on fakes in tests and on QMP/`qemu-img` in production.
//!
//! Flow: Preflight → BootRecovery (Apple logo → language screen → Enter) →
//! OfflineTerminal (Shift+Cmd+T, type the erase + `startosinstall` script)
//! → InstallWait (poll frames + disk growth; a blank frame after the script
//! is the reboot signal without which nothing counts as installed) →
//! FinishInstall (one finish action, checkpointed so a resume never runs
//! it twice) → SetupAssistant, paused for the user: the MVP boundary.
//! Anything unrecognised pauses for the user with a reason — this runner
//! never clicks blind.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reims_core::contracts::{AutoInstallConfig, AutoInstallMode};
use serde::{Deserialize, Serialize};

use crate::screen::RgbaFrame;

use super::StatusView;
use super::ocr::OcrEngine;
use super::vision::{self, FrameClass};

/// Checkpoint file name inside a VM folder (`vms/<name>/autoinstall.json`).
pub(crate) const CHECKPOINT_FILE: &str = "autoinstall.json";
/// A `running` checkpoint untouched this long is stale: the run it describes
/// is gone (host restart, killed worker), so a resume restarts at recovery.
pub(crate) const STALE_AFTER_SECS: i64 = 2 * 60 * 60;
/// Minimum spacing between heartbeat checkpoint writes: transitions,
/// pauses and the finish always write immediately, `beat` only through
/// this throttle (the in-memory status view still publishes every beat).
pub(crate) const CHECKPOINT_WRITE_INTERVAL_SECS: i64 = 60;

/// One stage of the install state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    /// Config checks before anything touches the guest.
    Preflight,
    /// Waiting for the Apple boot screen to give way to Recovery.
    BootRecovery,
    /// Typing the offline-terminal install script.
    OfflineTerminal,
    /// `startosinstall` running; waiting out the installer.
    InstallWait,
    /// Installer finished (Setup Assistant seen); rebooting into
    /// Recovery to run the offline provision script before the
    /// finish action ejects the installer.
    ProvisionBoot,
    /// Installer done; running the one-time host finish action.
    FinishInstall,
    /// Installed; paused here for the user's own Setup Assistant (MVP end).
    SetupAssistant,
    /// Finished (reserved; the MVP ends paused at SetupAssistant).
    Completed,
    /// Unrecoverable failure (reserved; MVP problems pause instead).
    Failed,
    /// Cancelled by the user.
    Stopped,
    /// Stopped on an unrecognised screen or stall, awaiting the user.
    PausedForUser,
}

impl Stage {
    /// The run status this stage persists in the checkpoint.
    #[must_use]
    pub(crate) const fn status(self) -> RunStatus {
        match self {
            Stage::Preflight
            | Stage::BootRecovery
            | Stage::OfflineTerminal
            | Stage::InstallWait
            | Stage::ProvisionBoot
            | Stage::FinishInstall => RunStatus::Running,
            Stage::SetupAssistant | Stage::PausedForUser => RunStatus::Paused,
            Stage::Completed => RunStatus::Completed,
            Stage::Failed => RunStatus::Failed,
            Stage::Stopped => RunStatus::Stopped,
        }
    }

    /// The stored spelling (checkpoint JSON and status views).
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Stage::Preflight => "preflight",
            Stage::BootRecovery => "boot_recovery",
            Stage::OfflineTerminal => "offline_terminal",
            Stage::InstallWait => "install_wait",
            Stage::ProvisionBoot => "provision_boot",
            Stage::FinishInstall => "finish_install",
            Stage::SetupAssistant => "setup_assistant",
            Stage::Completed => "completed",
            Stage::Failed => "failed",
            Stage::Stopped => "stopped",
            Stage::PausedForUser => "paused_for_user",
        }
    }

    const fn is_runnable(self) -> bool {
        matches!(
            self,
            Stage::Preflight
                | Stage::BootRecovery
                | Stage::OfflineTerminal
                | Stage::InstallWait
                | Stage::ProvisionBoot
                | Stage::FinishInstall
        )
    }
}

/// The persisted run status alongside [`Stage`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RunStatus {
    /// No worker has run yet (in-memory initial view only).
    #[default]
    Idle,
    /// Actively driving the guest.
    Running,
    /// Paused: waiting for the user (unknown screen, stall or the MVP end).
    Paused,
    /// Finished successfully.
    Completed,
    /// Finished with an error.
    Failed,
    /// Cancelled by the user.
    Stopped,
}

impl RunStatus {
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            RunStatus::Idle => "idle",
            RunStatus::Running => "running",
            RunStatus::Paused => "paused",
            RunStatus::Completed => "completed",
            RunStatus::Failed => "failed",
            RunStatus::Stopped => "stopped",
        }
    }
}

/// The on-disk run record (`autoinstall.json`), rewritten on every stage
/// transition so a closed launcher resumes instead of restarting blind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Checkpoint {
    /// Current stage.
    pub stage: Stage,
    /// Persisted run status.
    pub status: RunStatus,
    /// Human-readable current state.
    pub message: String,
    /// Why the run is paused, when it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<String>,
    /// Run start, RFC 3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
    pub started_at: String,
    /// Last transition or heartbeat, same format.
    pub updated_at: String,
    /// Whether the one-time finish action already ran (idempotency guard).
    #[serde(default)]
    pub finish_done: bool,
    /// Whether the offline provision script already ran in Recovery
    /// (idempotency guard, mirroring `finish_done`).
    #[serde(default)]
    pub provision_done: bool,
}

impl Checkpoint {
    /// A fresh record at `stage`, both stamps at `now_iso`.
    pub(crate) fn new(stage: Stage, now_iso: &str) -> Self {
        Self {
            stage,
            status: stage.status(),
            message: String::new(),
            pause_reason: None,
            started_at: now_iso.to_owned(),
            updated_at: now_iso.to_owned(),
            finish_done: false,
            provision_done: false,
        }
    }

    /// Refreshes `updated_at` (heartbeat / transition).
    pub(crate) fn touch(&mut self, now_iso: &str) {
        self.updated_at = now_iso.to_owned();
    }

    /// The checkpoint path inside a VM folder.
    pub(crate) fn path_for(vm_dir: &Path) -> PathBuf {
        vm_dir.join(CHECKPOINT_FILE)
    }

    /// Writes the record atomically, creating the folder when missing.
    ///
    /// # Errors
    ///
    /// Returns the serialization or write failure.
    pub(crate) fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
        let bytes = serde_json::to_vec(self)
            .map_err(|error| format!("cannot serialize checkpoint: {error}"))?;
        crate::fsutil::write_atomic(path, &bytes)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))
    }

    /// Reads a checkpoint, or `None` when there is none (or it does not
    /// parse — a corrupt record restarts the run from Preflight, which is
    /// visible in the status message, rather than trusting garbage).
    pub(crate) fn load(path: &Path) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

/// Formats Unix seconds as `YYYY-MM-DDTHH:MM:SSZ` (UTC).
#[must_use]
pub(crate) fn iso_from_unix(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (year, month, day) = reims_core::units::civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    )
}

/// Parses `YYYY-MM-DDTHH:MM:SSZ` back to Unix seconds; `None` off-format.
#[must_use]
pub(crate) fn unix_from_iso(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return None;
    }
    let number = |start: usize, len: usize| -> Option<u32> {
        let mut value = 0u32;
        for byte in &bytes[start..start + len] {
            if !byte.is_ascii_digit() {
                return None;
            }
            value = value * 10 + u32::from(byte - b'0');
        }
        Some(value)
    };
    let (year, month, day) = (number(0, 4)?, number(5, 2)?, number(8, 2)?);
    let (hour, minute, second) = (number(11, 2)?, number(14, 2)?, number(17, 2)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    Some(
        days_from_civil(i64::from(year), month, day) * 86_400
            + i64::from(hour) * 3600
            + i64::from(minute) * 60
            + i64::from(second),
    )
}

/// Days since the Unix epoch for a civil date (Hinnant's algorithm, the
/// inverse of `civil_from_days`).
fn days_from_civil(year_in: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year_in - 1 } else { year_in };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = i64::from(if month > 2 { month - 3 } else { month + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Whether a running checkpoint has gone untouched past the stale horizon.
#[must_use]
pub(crate) fn is_stale(checkpoint: &Checkpoint, now_unix: i64) -> bool {
    if checkpoint.stage.status() != RunStatus::Running {
        return false;
    }
    match unix_from_iso(&checkpoint.updated_at) {
        Some(updated) => now_unix.saturating_sub(updated) > STALE_AFTER_SECS,
        // An unparseable stamp cannot prove liveness; treat it as stale.
        None => true,
    }
}

/// The stage a resumed run enters: a finished run stays finished, a stale
/// running one restarts at recovery, a user-paused one retries at recovery
/// (a human has presumably looked at the screen by then), a stopped or
/// failed one starts over at preflight (the runner is only respawned by
/// an explicit Start/Resume — autostart never respawns past a
/// checkpoint — so a fresh run is what the user asked for), and anything
/// else continues where it left off.
#[must_use]
pub(crate) fn resume_stage(checkpoint: &Checkpoint, now_unix: i64) -> Stage {
    if checkpoint.finish_done {
        return Stage::SetupAssistant;
    }
    if checkpoint.stage.is_runnable() {
        if is_stale(checkpoint, now_unix) {
            Stage::BootRecovery
        } else {
            checkpoint.stage
        }
    } else if matches!(checkpoint.stage, Stage::PausedForUser) {
        Stage::BootRecovery
    } else if matches!(checkpoint.stage, Stage::Stopped | Stage::Failed) {
        Stage::Preflight
    } else {
        checkpoint.stage
    }
}

/// Poll budgets and thresholds for one run. Production defaults assume a
/// 3-second poll; tests shrink them.
#[derive(Debug, Clone)]
pub(crate) struct RunnerConfig {
    /// Pause between two screen polls.
    pub poll_interval: Duration,
    /// BootRecovery polls before pausing for the user.
    pub boot_max_polls: usize,
    /// Consecutive unrecognised boot frames before pausing for the user.
    pub unknown_polls: usize,
    /// InstallWait polls before pausing for the user.
    pub install_max_polls: usize,
    /// Consecutive unchanged frames (with a non-growing disk) that count
    /// as a stalled install.
    pub stall_polls: usize,
    /// Consecutive post-reboot light frames that count as "the installer
    /// UI is gone".
    pub settle_polls: usize,
    /// Consecutive polls with a flat disk size that count as "the disk
    /// settled" (the alternate finish signal when no second reboot was
    /// observed).
    pub stable_polls: usize,
    /// Polls budget for the Recovery utilities window to settle
    /// (two consecutive near-identical frames) before the terminal
    /// chord is pressed.
    pub terminal_settle_polls: usize,
    /// Polls per terminal-chord attempt waiting for the screen to
    /// change (the terminal window opening).
    pub terminal_confirm_polls: usize,
    /// Total poll budget for the provision-boot detour (picker
    /// navigation, Recovery boot, terminal, script run) before the
    /// runner falls back to the plain finish action.
    pub provision_max_polls: usize,
    /// Guest-bridge portal port the typed fetch line dials (the
    /// settings' bridge port; the worker fills it from the root).
    pub bridge_port: u16,
    /// Consecutive capture/input failures before pausing for the user.
    pub error_max: usize,
    /// Disk growth over the pre-install baseline that proves the installer
    /// wrote the target volume.
    pub disk_growth_min_bytes: u64,
    /// Mean per-channel frame difference below which a frame is unchanged.
    pub frame_diff_epsilon: f64,
}

impl Default for RunnerConfig {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(3),
            boot_max_polls: 400,
            unknown_polls: 60,
            install_max_polls: 3600,
            stall_polls: 300,
            settle_polls: 2,
            stable_polls: 12,
            terminal_settle_polls: 40,
            terminal_confirm_polls: 10,
            provision_max_polls: 300,
            bridge_port: 8080,
            error_max: 12,
            disk_growth_min_bytes: 256 * 1024 * 1024,
            frame_diff_epsilon: 0.5,
        }
    }
}

/// Pulls the next guest screen frame. Production: a QMP screendump.
pub(crate) trait FrameSource: Send {
    /// The next frame, or why capturing failed (transient counts apply).
    fn next_frame(&mut self) -> Result<RgbaFrame, String>;
}

/// Sends input to the guest. Production: QMP send-key / tablet events;
/// click coordinates are normalized (`0..1`), device units are the
/// transport's business.
pub(crate) trait InputSink: Send {
    /// Presses one QEMU key chord (`ret`, `shift`+`meta_l`+`t`, …).
    fn press_keys(&mut self, keys: &[&str]) -> Result<(), String>;
    /// Types `text` keystroke by keystroke (US layout).
    fn type_text(&mut self, text: &str) -> Result<(), String>;
    /// Clicks a normalized point (`0..1` across the frame).
    #[expect(
        dead_code,
        reason = "phase 2 click targeting: the MVP runner never clicks blind, so no caller invokes this yet"
    )]
    fn click(&mut self, x_norm: f64, y_norm: f64) -> Result<(), String>;
}

/// Reports the host bytes the system-disk image occupies, when it can.
/// Production reads it through the allowlisted `qemu-img info` door
/// (`snapshot`/`qimg`) — never by spawning from the worker itself.
pub(crate) trait DiskGrowthProbe: Send {
    fn actual_bytes(&mut self) -> Option<u64>;
}

/// The one-time post-install host action (eject the installer, restart
/// into the installed system). Production wiring lives outside the worker
/// thread's guest input; the runner only owns the call and its
/// checkpointed idempotency.
pub(crate) trait FinishAction: Send {
    /// Runs the finish actions once.
    fn finish(&mut self) -> Result<(), String>;

    /// Restarts the VM in place (installer still attached), for the
    /// provision detour's Recovery boot. No eject, no registration
    /// change.
    fn restart(&mut self) -> Result<(), String>;
}

/// Time for the runner: stamps checkpoints and paces polls. Tests use a
/// virtual clock so a 3-hour install budget runs in milliseconds.
pub(crate) trait Clock: Send + Sync {
    fn now_unix(&self) -> i64;
    fn sleep(&self, duration: Duration);
}

/// The wall clock.
#[derive(Debug, Default)]
pub(crate) struct SystemClock;

impl Clock for SystemClock {
    fn now_unix(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| {
                i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
            })
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// The user's cancel/pause switches, shared with the registry handle.
#[derive(Debug, Clone)]
pub(crate) struct ControlFlags {
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
}

impl ControlFlags {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            cancel: Arc::new(AtomicBool::new(false)),
            pause: Arc::new(AtomicBool::new(false)),
        }
    }

    #[must_use]
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    #[must_use]
    pub(crate) fn is_paused(&self) -> bool {
        self.pause.load(Ordering::Relaxed)
    }

    pub(crate) fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.pause.store(false, Ordering::Relaxed);
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        self.pause.store(paused, Ordering::Relaxed);
    }

    /// The cancel switch as an `Arc` (status/registry plumbing).
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "test seam for flipping cancel between polls; production polls is_cancelled() instead"
        )
    )]
    pub(crate) fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }
}

impl Default for ControlFlags {
    fn default() -> Self {
        Self::new()
    }
}

/// Internal control flow out of a step: the checkpoint already says why.
enum Flow {
    Cancelled,
    Paused,
}

/// The single line typed into the Recovery terminal: fetch the
/// install script from the host bridge portal (public route, same
/// SLIRP trust boundary as `/bootstrap`) and run it, retrying while
/// Recovery networking comes up. One short line with only typer-safe
/// characters replaces typing the whole multi-line script keystroke
/// by keystroke — every character is a conflict opportunity removed.
/// The per-attempt `-m 10` cap matters: the first guestfwd
/// connection after a QEMU start can hang waiting for a response
/// that never comes (stale chardev accepted before the bridge
/// server/portal was reachable in that shape); without a cap the
/// loop would sit on attempt one forever instead of retrying onto
/// a fresh connection.
#[must_use]
pub(crate) fn install_fetch_line(bridge_port: u16) -> String {
    format!(
        "for i in $(seq 1 10); do curl -fsS -m 10 -o /tmp/reims-install.sh \
         http://10.222.0.2:{bridge_port}/reims-install && sh /tmp/reims-install.sh && break; \
         sleep 3; done"
    )
}

/// The offline-terminal script fetched by [`install_fetch_line`]:
/// find the internal disk, erase it as APFS "Macintosh HD" (GPT),
/// find the Install app on an attached volume, and start
/// `startosinstall` onto the erased volume. Written into the bridge
/// share dir by the worker before the run starts.
#[must_use]
pub(crate) fn install_script() -> String {
    [
        "DISK=$(diskutil list internal physical | awk '/^\\/dev\\/disk[0-9]/{print $1; exit}')",
        "diskutil eraseDisk APFS \"Macintosh HD\" GPT \"$DISK\"",
        "APP=$(ls -d /Volumes/*/Install*.app 2>/dev/null | head -n 1)",
        "\"$APP/Contents/Resources/startosinstall\" --agreetolicense --volume \"/Volumes/Macintosh HD\"",
    ]
    .join("\n")
}

/// The state machine. Owns its seams boxed; the worker builds it with the
/// production transports, tests with fakes.
pub(crate) struct Runner {
    source: Box<dyn FrameSource>,
    input: Box<dyn InputSink>,
    disk: Box<dyn DiskGrowthProbe>,
    finish: Box<dyn FinishAction>,
    clock: Box<dyn Clock>,
    #[expect(
        dead_code,
        reason = "phase 2 OCR seam: held for the recognition wiring; the MVP runner does not read text yet"
    )]
    ocr: Box<dyn OcrEngine>,
    config: AutoInstallConfig,
    limits: RunnerConfig,
    control: ControlFlags,
    status_sink: Option<Arc<Mutex<StatusView>>>,
    checkpoint_path: PathBuf,
    checkpoint: Checkpoint,
    /// Clock stamp of the last checkpoint write attempt (success or
    /// failure) — the heartbeat throttle's reference point.
    last_checkpoint_attempt: Option<i64>,
    /// The save failure already surfaced in the status view, so a
    /// persistently failing write is reported once, not on every beat.
    checkpoint_error_reported: Option<String>,
}

/// How opening the Recovery terminal ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TerminalOpen {
    /// The chord opened the terminal window.
    Opened,
    /// The utilities window never settled within budget.
    SettleTimeout,
    /// The chord did not visibly open a terminal within retries.
    NotOpened,
}

impl Runner {
    /// Builds a runner, resuming the checkpoint at `checkpoint_path` when
    /// one is already there.
    #[expect(
        clippy::too_many_arguments,
        reason = "one seam per transport; a struct would hide the injection points"
    )]
    pub(crate) fn new(
        source: Box<dyn FrameSource>,
        input: Box<dyn InputSink>,
        disk: Box<dyn DiskGrowthProbe>,
        finish: Box<dyn FinishAction>,
        clock: Box<dyn Clock>,
        ocr: Box<dyn OcrEngine>,
        config: AutoInstallConfig,
        limits: RunnerConfig,
        control: ControlFlags,
        status_sink: Option<Arc<Mutex<StatusView>>>,
        checkpoint_path: PathBuf,
    ) -> Self {
        let clock_now = clock.now_unix();
        let checkpoint = Checkpoint::load(&checkpoint_path)
            .unwrap_or_else(|| Checkpoint::new(Stage::Preflight, &iso_from_unix(clock_now)));
        Self {
            source,
            input,
            disk,
            finish,
            clock,
            ocr,
            config,
            limits,
            control,
            status_sink,
            checkpoint_path,
            checkpoint,
            last_checkpoint_attempt: None,
            checkpoint_error_reported: None,
        }
    }

    /// The current checkpoint (the persisted record, in memory).
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "inspection accessor for tests; production reads the published StatusView"
        )
    )]
    pub(crate) fn checkpoint(&self) -> &Checkpoint {
        &self.checkpoint
    }

    /// Drives the machine to a resting stage (paused, stopped, or the
    /// SetupAssistant boundary) and returns it.
    pub(crate) fn run(&mut self) -> Stage {
        let start = resume_stage(&self.checkpoint, self.clock.now_unix());
        let resumed = start != self.checkpoint.stage || self.checkpoint.status != start.status();
        self.checkpoint.stage = start;
        self.checkpoint.status = start.status();
        if start == Stage::SetupAssistant {
            self.pause_at(
                Stage::SetupAssistant,
                "needs_user_setup",
                "install finished; complete Setup Assistant by hand",
            );
            return Stage::SetupAssistant;
        }
        if resumed {
            self.transition(start, "run resumed");
        }
        loop {
            let step = match self.checkpoint.stage {
                Stage::Preflight => self.step_preflight(),
                Stage::BootRecovery => self.step_boot_recovery(),
                Stage::OfflineTerminal => self.step_offline_terminal(),
                Stage::InstallWait => self.step_install_wait(),
                Stage::ProvisionBoot => self.step_provision_boot(),
                Stage::FinishInstall => self.step_finish_install(),
                resting => return resting,
            };
            match step {
                Ok(()) => {
                    if self.checkpoint.stage.is_runnable() {
                        continue;
                    }
                    // Parked: SetupAssistant boundary or PausedForUser.
                    return self.checkpoint.stage;
                }
                Err(Flow::Cancelled) => {
                    self.transition(Stage::Stopped, "cancelled by the user");
                    return Stage::Stopped;
                }
                Err(Flow::Paused) => return self.checkpoint.stage,
            }
        }
    }

    fn now_iso(&self) -> String {
        iso_from_unix(self.clock.now_unix())
    }

    /// Persist + publish. With `force` (transitions, pauses, the finish)
    /// the checkpoint file is written on every call; heartbeats pass
    /// `false` and write at most once per
    /// [`CHECKPOINT_WRITE_INTERVAL_SECS`], while the in-memory status view
    /// still publishes on every call. A failed write must not strand a
    /// running install (the next due attempt retries), but it is not
    /// swallowed either: the first occurrence of each failure is appended
    /// to the published view's message once, so a broken checkpoint path
    /// is visible without spamming every beat.
    fn persist(&mut self, force: bool) {
        let now = self.clock.now_unix();
        let due = force
            || self.last_checkpoint_attempt.is_none_or(|attempted| {
                now.saturating_sub(attempted) >= CHECKPOINT_WRITE_INTERVAL_SECS
            });
        let mut reported_error: Option<String> = None;
        if due {
            self.last_checkpoint_attempt = Some(now);
            match self.checkpoint.save(&self.checkpoint_path) {
                Ok(()) => {
                    self.checkpoint_error_reported = None;
                }
                Err(error) => {
                    if self.checkpoint_error_reported.as_deref() != Some(error.as_str()) {
                        reported_error = Some(error.clone());
                    }
                    self.checkpoint_error_reported = Some(error);
                }
            }
        }
        if let Some(sink) = &self.status_sink {
            let mut view = StatusView::from_checkpoint(&self.checkpoint);
            if let Some(error) = &reported_error {
                view.message = format!("{} (checkpoint save failed: {error})", view.message);
            }
            if let Ok(mut guard) = sink.lock() {
                *guard = view;
            }
        }
    }

    /// Heartbeat: fresh `updated_at` and message, stage untouched.
    fn beat(&mut self, message: impl Into<String>) {
        self.checkpoint.message = message.into();
        let now = self.now_iso();
        self.checkpoint.touch(&now);
        self.persist(false);
    }

    /// Stage transition: status follows the stage, a running stage clears
    /// any pause reason, and the record is written before the step runs.
    fn transition(&mut self, stage: Stage, message: impl Into<String>) {
        self.checkpoint.stage = stage;
        self.checkpoint.status = stage.status();
        self.checkpoint.message = message.into();
        if stage.status() == RunStatus::Running {
            self.checkpoint.pause_reason = None;
        }
        let now = self.now_iso();
        self.checkpoint.touch(&now);
        self.persist(true);
    }

    /// Parks at `stage` (SetupAssistant) with a user-facing reason.
    fn pause_at(&mut self, stage: Stage, reason: &str, message: &str) {
        self.checkpoint.stage = stage;
        self.checkpoint.status = stage.status();
        self.checkpoint.message = message.to_owned();
        self.checkpoint.pause_reason = Some(reason.to_owned());
        let now = self.now_iso();
        self.checkpoint.touch(&now);
        self.persist(true);
    }

    /// Parks at PausedForUser with a user-facing reason. The runner's
    /// answer to every screen it does not recognise.
    fn pause_for_user(&mut self, reason: &str, message: &str) {
        self.pause_at(Stage::PausedForUser, reason, message);
    }

    /// Honours cancel/pause before the next action. Pause parks the loop
    /// (status `paused`, stage unchanged) until released or cancelled.
    fn gate(&mut self) -> Result<(), Flow> {
        if self.control.is_cancelled() {
            return Err(Flow::Cancelled);
        }
        if self.control.is_paused() {
            self.checkpoint.status = RunStatus::Paused;
            let now = self.now_iso();
            self.checkpoint.touch(&now);
            self.persist(true);
            while self.control.is_paused() && !self.control.is_cancelled() {
                self.clock.sleep(Duration::from_millis(250));
            }
            if self.control.is_cancelled() {
                return Err(Flow::Cancelled);
            }
            self.checkpoint.status = self.checkpoint.stage.status();
            let now = self.now_iso();
            self.checkpoint.touch(&now);
            self.persist(true);
        }
        Ok(())
    }

    /// One capture, with the consecutive-error budget applied.
    fn next_frame(&mut self, errors: &mut usize) -> Result<Option<RgbaFrame>, Flow> {
        self.gate()?;
        match self.source.next_frame() {
            Ok(frame) => {
                *errors = 0;
                Ok(Some(frame))
            }
            Err(error) => {
                *errors += 1;
                if *errors >= self.limits.error_max {
                    self.pause_for_user(
                        &format!("capture_failing: {error}"),
                        "screen capture keeps failing; the VM may be stopped",
                    );
                    return Err(Flow::Paused);
                }
                self.clock.sleep(self.limits.poll_interval);
                self.gate()?;
                Ok(None)
            }
        }
    }

    fn press(&mut self, keys: &[&str]) -> Result<(), Flow> {
        self.gate()?;
        match self.input.press_keys(keys) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.pause_for_user(
                    &format!("input_failed: {error}"),
                    "sending input to the guest failed",
                );
                Err(Flow::Paused)
            }
        }
    }

    fn type_text(&mut self, text: &str) -> Result<(), Flow> {
        self.gate()?;
        match self.input.type_text(text) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.pause_for_user(
                    &format!("input_failed: {error}"),
                    "typing into the guest failed",
                );
                Err(Flow::Paused)
            }
        }
    }

    fn step_preflight(&mut self) -> Result<(), Flow> {
        self.gate()?;
        if !matches!(self.config.mode, AutoInstallMode::RecoveryOnly) {
            self.pause_for_user(
                "mode_not_available",
                "only the recovery-only install is available in this release",
            );
            return Ok(());
        }
        if !self.config.sla_accepted {
            self.pause_for_user(
                "sla_not_accepted",
                "accept Apple's license terms for the unattended install first",
            );
            return Ok(());
        }
        self.transition(
            Stage::BootRecovery,
            "preflight passed; waiting for Recovery",
        );
        Ok(())
    }

    fn step_boot_recovery(&mut self) -> Result<(), Flow> {
        let mut polls = 0usize;
        let mut errors = 0usize;
        let mut unknown_run = 0usize;
        loop {
            self.gate()?;
            let Some(frame) = self.next_frame(&mut errors)? else {
                continue;
            };
            polls += 1;
            if polls > self.limits.boot_max_polls {
                self.pause_for_user(
                    "recovery_not_seen",
                    "the Recovery screen never appeared; check the boot order",
                );
                return Ok(());
            }
            match vision::classify(&frame) {
                FrameClass::AppleProgress | FrameClass::Blank => {
                    unknown_run = 0;
                    self.beat("booting into Recovery");
                }
                FrameClass::LightWindow => {
                    // First light screen after boot is taken as the Recovery
                    // language chooser (Enter keeps the default selection).
                    // Phase 2 OCR confirms the title before trusting this.
                    self.press(&["ret"])?;
                    self.clock.sleep(Duration::from_secs(2));
                    self.transition(Stage::OfflineTerminal, "Recovery language confirmed");
                    return Ok(());
                }
                FrameClass::Unknown => {
                    unknown_run += 1;
                    // Phase-2 seam: an OCR engine would read this screen
                    // here. The MVP engine reads nothing, and until phase 2
                    // the runner does not spend a recognition call whose
                    // result it would only throw away.
                    if unknown_run >= self.limits.unknown_polls {
                        self.pause_for_user(
                            "unknown_boot_screen",
                            "an unrecognised screen appeared during boot",
                        );
                        return Ok(());
                    }
                    self.beat("waiting for a recognisable boot screen");
                }
            }
            self.clock.sleep(self.limits.poll_interval);
        }
    }

    /// Settles on the Recovery utilities window and opens its
    /// terminal with the confirmed chord. Shared by the install
    /// script entry and the provision detour: the chord typed while
    /// the window still loads lands nowhere (and the following
    /// Return would activate the preselected utility), so settle
    /// first, then chord with change-confirmation retries.
    fn open_recovery_terminal(&mut self, errors: &mut usize) -> Result<TerminalOpen, Flow> {
        let mut prev: Option<RgbaFrame> = None;
        let mut stable = 0usize;
        let mut polls = 0usize;
        let settled = loop {
            self.gate()?;
            let Some(frame) = self.next_frame(errors)? else {
                continue;
            };
            polls += 1;
            if polls > self.limits.terminal_settle_polls {
                return Ok(TerminalOpen::SettleTimeout);
            }
            let unchanged = prev.as_ref().is_some_and(|prev| {
                vision::frame_diff(prev, &frame) < self.limits.frame_diff_epsilon
            });
            let settled_frame = frame.clone();
            prev = Some(frame);
            stable = if unchanged { stable + 1 } else { 0 };
            if stable >= 2 {
                break settled_frame;
            }
            self.clock.sleep(self.limits.poll_interval);
        };
        for _attempt in 0..3 {
            self.press(&["shift", "meta_l", "t"])?;
            let mut confirm_polls = 0usize;
            loop {
                self.gate()?;
                let Some(frame) = self.next_frame(errors)? else {
                    continue;
                };
                confirm_polls += 1;
                if vision::frame_diff(&settled, &frame) >= self.limits.frame_diff_epsilon {
                    return Ok(TerminalOpen::Opened);
                }
                if confirm_polls >= self.limits.terminal_confirm_polls {
                    break;
                }
                self.clock.sleep(self.limits.poll_interval);
            }
        }
        Ok(TerminalOpen::NotOpened)
    }

    fn step_offline_terminal(&mut self) -> Result<(), Flow> {
        let mut errors = 0usize;
        match self.open_recovery_terminal(&mut errors)? {
            TerminalOpen::Opened => {}
            TerminalOpen::SettleTimeout => {
                self.pause_for_user(
                    "terminal_not_seen",
                    "the Recovery utilities window never settled",
                );
                return Ok(());
            }
            TerminalOpen::NotOpened => {
                self.pause_for_user(
                    "terminal_not_opened",
                    "the Recovery terminal did not open; check the guest screen",
                );
                return Ok(());
            }
        }
        self.clock.sleep(Duration::from_secs(1));
        self.type_text(&install_fetch_line(self.limits.bridge_port))?;
        self.press(&["ret"])?;
        self.transition(
            Stage::InstallWait,
            "install script running; waiting for the installer reboot",
        );
        Ok(())
    }

    /// Provision detour between the installer's finish and the
    /// finish action: restart into Recovery (installer still
    /// attached, so the REIMSPROV volume is present), run the
    /// offline provision script in its terminal, then finish
    /// normally (eject + restart into the installed system, which
    /// now boots straight to the provisioned account's login).
    /// Best-effort by design: any missed step (picker navigation,
    /// terminal, script) falls back to the plain finish — the old
    /// behaviour of landing on Setup Assistant by hand.
    fn step_provision_boot(&mut self) -> Result<(), Flow> {
        if self.checkpoint.provision_done {
            self.transition(Stage::FinishInstall, "provision already ran");
            return Ok(());
        }
        // Restart first; the picker appears during the boot that
        // follows, so the ESC spam starts with the restart call's
        // return and runs through the first polls.
        if let Err(error) = self.finish.restart() {
            self.beat(format!("provision restart failed: {error}"));
            self.transition(Stage::FinishInstall, "provision skipped: restart failed");
            return Ok(());
        }
        let mut errors = 0usize;
        let mut polls = 0usize;
        // Phase 1: catch the OpenCore picker (ESC held through the
        // boot scan), then step right onto the Recovery entry and
        // confirm. The default selection is the installed system;
        // one Right lands on Recovery in the observed layout, and a
        // wrong pick is caught by the phases below falling back.
        let mut picker_polls = 0usize;
        let mut picker_seen = false;
        while polls <= self.limits.provision_max_polls {
            self.gate()?;
            let Some(frame) = self.next_frame(&mut errors)? else {
                continue;
            };
            polls += 1;
            self.press(&["esc"])?;
            if vision::looks_like_oc_picker(&frame) {
                picker_seen = true;
                break;
            }
            if vision::classify(&frame) == FrameClass::LightWindow {
                // Booted straight into a light screen (the picker
                // timeout already handed over the default entry):
                // if that is the language chooser we still drive on
                // below; anything else is the addled fallback.
                break;
            }
            picker_polls += 1;
            if picker_polls > 60 {
                break;
            }
            self.clock.sleep(self.limits.poll_interval);
        }
        if picker_seen {
            self.press(&["right"])?;
            self.clock.sleep(Duration::from_millis(400));
            self.press(&["ret"])?;
        }
        // Phase 2: Recovery language chooser (only when it actually
        // shows one — Enter on the utilities window would activate
        // the preselected utility).
        let mut language_done = false;
        while polls <= self.limits.provision_max_polls {
            self.gate()?;
            let Some(frame) = self.next_frame(&mut errors)? else {
                continue;
            };
            polls += 1;
            if vision::is_language_chooser(&frame) {
                self.press(&["ret"])?;
                self.clock.sleep(Duration::from_secs(2));
                language_done = true;
                break;
            }
            if vision::classify(&frame) == FrameClass::LightWindow {
                // Utilities already up (language remembered).
                language_done = true;
                break;
            }
            self.clock.sleep(self.limits.poll_interval);
        }
        if !language_done {
            self.transition(
                Stage::FinishInstall,
                "provision skipped: Recovery not reached",
            );
            return Ok(());
        }
        // Phase 3: terminal + offline provision script.
        match self.open_recovery_terminal(&mut errors)? {
            TerminalOpen::Opened => {}
            TerminalOpen::SettleTimeout | TerminalOpen::NotOpened => {
                self.transition(
                    Stage::FinishInstall,
                    "provision skipped: Recovery terminal did not open",
                );
                return Ok(());
            }
        }
        self.type_text("sh /Volumes/REIMSPROV/provision-offline.sh")?;
        self.press(&["ret"])?;
        // Wait for the script to run its course: terminal output
        // keeps the frames changing while it works; a short run of
        // unchanged frames (prompt back) ends the wait. Exhausting
        // the budget proceeds anyway — the finish restart either
        // way, and a half-run script only costs the manual fallback.
        let mut prev: Option<RgbaFrame> = None;
        let mut stable = 0usize;
        while polls <= self.limits.provision_max_polls {
            self.gate()?;
            let Some(frame) = self.next_frame(&mut errors)? else {
                continue;
            };
            polls += 1;
            let unchanged = prev.as_ref().is_some_and(|prev| {
                vision::frame_diff(prev, &frame) < self.limits.frame_diff_epsilon
            });
            prev = Some(frame);
            stable = if unchanged { stable + 1 } else { 0 };
            if stable >= 4 {
                break;
            }
            self.clock.sleep(self.limits.poll_interval);
        }
        self.checkpoint.provision_done = true;
        self.persist(true);
        self.transition(
            Stage::FinishInstall,
            "provision script ran; finishing install",
        );
        Ok(())
    }

    fn step_install_wait(&mut self) -> Result<(), Flow> {
        let mut baseline = self.disk.actual_bytes();
        let mut prev_bytes = baseline;
        let mut stable_run = 0usize;
        let mut grown = false;
        let mut reboot_seen = false;
        let mut episodes = 0usize;
        let mut content_since_blank = false;
        let mut good_run = 0usize;
        let mut polls = 0usize;
        let mut errors = 0usize;
        let mut stall_run = 0usize;
        let mut stall_start_bytes: Option<u64> = None;
        let mut prev_frame: Option<RgbaFrame> = None;
        loop {
            self.gate()?;
            let Some(frame) = self.next_frame(&mut errors)? else {
                continue;
            };
            polls += 1;
            if polls > self.limits.install_max_polls {
                self.pause_for_user(
                    "install_timeout",
                    "the install did not finish in time; check the guest screen",
                );
                return Ok(());
            }
            let class = vision::classify(&frame);
            let bytes = self.disk.actual_bytes();
            if baseline.is_none() {
                baseline = bytes;
            }
            if let (Some(cur), Some(base)) = (bytes, baseline)
                && cur > base.saturating_add(self.limits.disk_growth_min_bytes)
            {
                grown = true;
            }
            if let Some(cur) = bytes {
                if prev_bytes == Some(cur) {
                    stable_run += 1;
                } else {
                    stable_run = 0;
                    prev_bytes = Some(cur);
                }
            }
            match class {
                FrameClass::Blank => {
                    if reboot_seen && content_since_blank {
                        episodes += 1;
                        content_since_blank = false;
                    }
                    good_run = 0;
                    if !reboot_seen {
                        reboot_seen = true;
                        self.beat("installer reboot observed");
                    }
                }
                FrameClass::AppleProgress => {
                    content_since_blank = true;
                    good_run = 0;
                }
                FrameClass::LightWindow => {
                    content_since_blank = true;
                    // Only the Setup Assistant's own chrome counts
                    // toward the finish: the phase-2 installer UI is
                    // also a light window, and treating it as finished
                    // ejects the installer mid-install (the target
                    // volume is still unsealed and unbootable).
                    if reboot_seen && vision::looks_like_setup_assistant(&frame) {
                        good_run += 1;
                    }
                }
                FrameClass::Unknown => {
                    content_since_blank = true;
                    good_run = 0;
                }
            }
            let unchanged = prev_frame.as_ref().is_some_and(|prev| {
                vision::frame_diff(prev, &frame) < self.limits.frame_diff_epsilon
            });
            if unchanged {
                stall_run += 1;
                if stall_run == 1 {
                    stall_start_bytes = bytes;
                }
            } else {
                stall_run = 0;
                stall_start_bytes = None;
            }
            prev_frame = Some(frame);
            let settled = reboot_seen && good_run >= self.limits.settle_polls;
            let rebooted_again = episodes >= 1;
            let disk_settled = stable_run >= self.limits.stable_polls;
            // The finish guard: a reboot was seen after the script, the
            // screen stayed on the Setup Assistant chrome for the
            // settle polls, the disk provably grew, and either the
            // installer rebooted a second time or the disk stopped
            // growing. The provision detour runs next (its fallback
            // is the plain finish), unless it already ran.
            if settled && grown && (rebooted_again || disk_settled) {
                if self.checkpoint.provision_done {
                    self.transition(Stage::FinishInstall, "installer finished");
                } else {
                    self.transition(
                        Stage::ProvisionBoot,
                        "installer finished; provisioning the account",
                    );
                }
                return Ok(());
            }
            if stall_run >= self.limits.stall_polls && bytes == stall_start_bytes {
                self.pause_for_user(
                    "install_stalled",
                    "the install screen and disk stopped changing",
                );
                return Ok(());
            }
            self.beat("install running");
            self.clock.sleep(self.limits.poll_interval);
        }
    }

    fn step_finish_install(&mut self) -> Result<(), Flow> {
        if !self.checkpoint.finish_done {
            self.gate()?;
            match self.finish.finish() {
                Ok(()) => {
                    self.checkpoint.finish_done = true;
                }
                Err(error) => {
                    self.pause_for_user(
                        &format!("finish_failed: {error}"),
                        "the post-install finish actions failed",
                    );
                    return Ok(());
                }
            }
        }
        let message = if self.checkpoint.provision_done {
            "install finished and provisioned; sign in with the created account"
        } else {
            "install finished; complete Setup Assistant by hand"
        };
        self.pause_at(Stage::SetupAssistant, "needs_user_setup", message);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Checkpoint, Clock, ControlFlags, DiskGrowthProbe, FinishAction, FrameSource, InputSink,
        RunStatus, Runner, RunnerConfig, Stage, install_fetch_line, install_script, iso_from_unix,
        resume_stage, unix_from_iso,
    };
    use crate::screen::RgbaFrame;
    use reims_core::contracts::AutoInstallConfig;
    use std::collections::VecDeque;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    // --- synthetic frames -------------------------------------------------

    fn rgb(r: u8, g: u8, b: u8) -> [u8; 4] {
        [r, g, b, 255]
    }

    fn solid(color: [u8; 4]) -> RgbaFrame {
        let mut pixels = Vec::with_capacity(200 * 100 * 4);
        for _ in 0..200 * 100 {
            pixels.extend_from_slice(&color);
        }
        RgbaFrame {
            width: 200,
            height: 100,
            pixels,
        }
    }

    fn rect(frame: &mut RgbaFrame, x0: u32, y0: u32, x1: u32, y1: u32, color: [u8; 4]) {
        for y in y0..y1 {
            for x in x0..x1 {
                let index = ((y * frame.width + x) * 4) as usize;
                frame.pixels[index..index + 4].copy_from_slice(&color);
            }
        }
    }

    fn apple() -> RgbaFrame {
        let mut frame = solid(rgb(0, 0, 0));
        rect(&mut frame, 85, 40, 115, 60, rgb(255, 255, 255));
        rect(&mut frame, 60, 62, 140, 66, rgb(255, 255, 255));
        frame
    }

    fn light() -> RgbaFrame {
        solid(rgb(235, 235, 235))
    }

    /// Setup Assistant chrome: blue gradient field, big white card.
    fn setup_assistant() -> RgbaFrame {
        let mut frame = solid(rgb(8, 96, 184));
        rect(&mut frame, 40, 15, 160, 85, rgb(245, 245, 245));
        frame
    }

    fn blank() -> RgbaFrame {
        solid(rgb(0, 0, 0))
    }

    fn grey() -> RgbaFrame {
        solid(rgb(128, 128, 128))
    }

    /// Half light: still classifies LightWindow, but inverting it gives a
    /// maximal frame diff (for the no-reboot guard test's moving screen).
    fn half(inverted: bool) -> RgbaFrame {
        let mut frame = solid(rgb(235, 235, 235));
        if inverted {
            rect(&mut frame, 100, 0, 200, 100, rgb(0, 0, 0));
        } else {
            rect(&mut frame, 0, 0, 100, 100, rgb(0, 0, 0));
        }
        frame
    }

    // --- fakes ------------------------------------------------------------

    struct VecSource {
        frames: VecDeque<RgbaFrame>,
        last: Option<RgbaFrame>,
        cancel_after: Option<(usize, Arc<std::sync::atomic::AtomicBool>)>,
        seen: usize,
    }

    impl VecSource {
        fn new(frames: Vec<RgbaFrame>) -> Self {
            Self {
                frames: frames.into(),
                last: None,
                cancel_after: None,
                seen: 0,
            }
        }
    }

    impl FrameSource for VecSource {
        fn next_frame(&mut self) -> Result<RgbaFrame, String> {
            self.seen += 1;
            if let Some((at, flag)) = &self.cancel_after
                && self.seen >= *at
            {
                flag.store(true, Ordering::Relaxed);
            }
            if let Some(frame) = self.frames.pop_front() {
                self.last = Some(frame.clone());
                Ok(frame)
            } else if let Some(frame) = &self.last {
                Ok(frame.clone())
            } else {
                Err(String::from("no frames queued"))
            }
        }
    }

    #[derive(Clone, Default)]
    struct RecordingSink {
        events: Arc<Mutex<Vec<String>>>,
    }

    impl InputSink for RecordingSink {
        fn press_keys(&mut self, keys: &[&str]) -> Result<(), String> {
            self.events
                .lock()
                .expect("events")
                .push(format!("keys:{}", keys.join("+")));
            Ok(())
        }

        fn type_text(&mut self, text: &str) -> Result<(), String> {
            self.events
                .lock()
                .expect("events")
                .push(format!("type:{text}"));
            Ok(())
        }

        fn click(&mut self, x_norm: f64, y_norm: f64) -> Result<(), String> {
            self.events
                .lock()
                .expect("events")
                .push(format!("click:{x_norm:.2},{y_norm:.2}"));
            Ok(())
        }
    }

    struct FakeDisk {
        values: Arc<Mutex<VecDeque<u64>>>,
        last: Arc<Mutex<Option<u64>>>,
    }

    impl FakeDisk {
        fn seq(values: &[u64]) -> Self {
            Self {
                values: Arc::new(Mutex::new(values.iter().copied().collect())),
                last: Arc::new(Mutex::new(None)),
            }
        }

        fn constant(bytes: u64) -> Self {
            Self::seq(&[bytes])
        }
    }

    impl DiskGrowthProbe for FakeDisk {
        fn actual_bytes(&mut self) -> Option<u64> {
            let mut queue = self.values.lock().expect("disk queue");
            if let Some(value) = queue.pop_front() {
                *self.last.lock().expect("disk last") = Some(value);
                Some(value)
            } else {
                *self.last.lock().expect("disk last")
            }
        }
    }

    struct FakeFinish {
        calls: Arc<AtomicUsize>,
    }

    impl FinishAction for FakeFinish {
        fn finish(&mut self) -> Result<(), String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }

        fn restart(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    struct FakeClock {
        now: Arc<Mutex<i64>>,
    }

    impl Clock for FakeClock {
        fn now_unix(&self) -> i64 {
            *self.now.lock().expect("clock")
        }

        fn sleep(&self, duration: Duration) {
            let mut now = self.now.lock().expect("clock");
            *now += i64::try_from(duration.as_secs()).unwrap_or(i64::MAX);
        }
    }

    struct Harness {
        runner: Runner,
        events: Arc<Mutex<Vec<String>>>,
        finish_calls: Arc<AtomicUsize>,
        dir: tempfile::TempDir,
    }

    fn harness(
        frames: Vec<RgbaFrame>,
        disk: FakeDisk,
        limits: RunnerConfig,
        config: AutoInstallConfig,
    ) -> Harness {
        let dir = tempfile::tempdir().expect("temp dir");
        let events = Arc::new(Mutex::new(Vec::new()));
        let finish_calls = Arc::new(AtomicUsize::new(0));
        let now = Arc::new(Mutex::new(1_700_000_000));
        let runner = Runner::new(
            Box::new(VecSource::new(frames)),
            Box::new(RecordingSink {
                events: Arc::clone(&events),
            }),
            Box::new(disk),
            Box::new(FakeFinish {
                calls: Arc::clone(&finish_calls),
            }),
            Box::new(FakeClock {
                now: Arc::clone(&now),
            }),
            Box::new(crate::autoinstall::ocr::NoneEngine),
            config,
            limits,
            ControlFlags::new(),
            None,
            dir.path().join("autoinstall.json"),
        );
        Harness {
            runner,
            events,
            finish_calls,
            dir,
        }
    }

    /// A runner over empty seams at an explicit checkpoint path/clock,
    /// for the persist-throttle and save-failure tests below.
    fn manual_runner(
        checkpoint_path: PathBuf,
        now: Arc<Mutex<i64>>,
        sink: Option<Arc<Mutex<crate::autoinstall::StatusView>>>,
        config: AutoInstallConfig,
    ) -> Runner {
        Runner::new(
            Box::new(VecSource::new(vec![])),
            Box::new(RecordingSink {
                events: Arc::new(Mutex::new(Vec::new())),
            }),
            Box::new(FakeDisk::constant(1000)),
            Box::new(FakeFinish {
                calls: Arc::new(AtomicUsize::new(0)),
            }),
            Box::new(FakeClock { now }),
            Box::new(crate::autoinstall::ocr::NoneEngine),
            config,
            fast_limits(),
            ControlFlags::new(),
            sink,
            checkpoint_path,
        )
    }

    fn fast_limits() -> RunnerConfig {
        RunnerConfig {
            poll_interval: Duration::from_secs(5),
            boot_max_polls: 50,
            unknown_polls: 3,
            install_max_polls: 50,
            stall_polls: 40,
            settle_polls: 2,
            stable_polls: 2,
            terminal_settle_polls: 20,
            terminal_confirm_polls: 1,
            provision_max_polls: 200,
            bridge_port: 8080,
            error_max: 12,
            disk_growth_min_bytes: 100,
            frame_diff_epsilon: 0.5,
        }
    }

    // --- tests ------------------------------------------------------------

    #[test]
    fn iso_timestamps_round_trip() {
        assert_eq!(iso_from_unix(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_unix(1_700_000_000), "2023-11-14T22:13:20Z");
        for secs in [0, 86_399, 1_700_000_000, 1_796_428_531] {
            assert_eq!(unix_from_iso(&iso_from_unix(secs)), Some(secs), "{secs}");
        }
        assert_eq!(unix_from_iso("not a timestamp"), None);
        assert_eq!(unix_from_iso("2023-13-01T00:00:00Z"), None);
    }

    #[test]
    fn checkpoint_round_trips_through_disk() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("vms/mac/autoinstall.json");
        let mut checkpoint = Checkpoint::new(Stage::InstallWait, "2026-12-13T10:00:00Z");
        checkpoint.message = String::from("install running");
        checkpoint.finish_done = true;
        checkpoint.save(&path).expect("save");
        let loaded = Checkpoint::load(&path).expect("load");
        assert_eq!(loaded, checkpoint);
        // The folder was created for the write.
        assert!(path.is_file());
    }

    #[test]
    fn resume_stage_reorients_stale_and_finished_runs() {
        let now = 1_700_000_000;
        let mut checkpoint = Checkpoint::new(Stage::InstallWait, &iso_from_unix(now));
        assert_eq!(resume_stage(&checkpoint, now), Stage::InstallWait);
        // Untouched for three hours: stale, restart at recovery.
        assert_eq!(
            resume_stage(&checkpoint, now + 3 * 3600),
            Stage::BootRecovery
        );
        // A finished run never re-runs the finish action.
        checkpoint.finish_done = true;
        assert_eq!(
            resume_stage(&checkpoint, now + 3 * 3600),
            Stage::SetupAssistant
        );
        // Terminal stages stay.
        let done = Checkpoint::new(Stage::Completed, &iso_from_unix(now));
        assert_eq!(resume_stage(&done, now), Stage::Completed);
        // An explicit respawn after cancel/failure starts over: the
        // worker only respawns on Start/Resume, never automatically.
        let stopped = Checkpoint::new(Stage::Stopped, &iso_from_unix(now));
        assert_eq!(resume_stage(&stopped, now), Stage::Preflight);
        let failed = Checkpoint::new(Stage::Failed, &iso_from_unix(now));
        assert_eq!(resume_stage(&failed, now), Stage::Preflight);
    }

    #[test]
    fn happy_path_records_the_expected_input_sequence() {
        let frames = vec![
            apple(),           // boot: Apple screen
            light(),           // Recovery language screen -> Enter
            light(),           // utilities settling (1)
            light(),           // utilities settling (2)
            light(),           // utilities settled -> chord
            blank(),           // terminal window opens (frame changes)
            blank(),           // installer reboot signal
            apple(),           // installer booting
            light(),           // installer UI
            blank(),           // second reboot (into the installed system)
            setup_assistant(), // Setup Assistant
            setup_assistant(), // settled (2 consecutive)
        ];
        // Baseline at wait start, then steady growth past the threshold.
        let disk = FakeDisk::seq(&[1000, 1000, 2000, 5000, 9000, 9000, 9000, 9000]);
        let mut harness = harness(
            frames,
            disk,
            fast_limits(),
            AutoInstallConfig::recovery_only(),
        );
        let stage = harness.runner.run();
        assert_eq!(
            stage,
            Stage::SetupAssistant,
            "{:?}",
            harness.runner.checkpoint()
        );
        let checkpoint = harness.runner.checkpoint();
        assert_eq!(checkpoint.status, RunStatus::Paused);
        assert_eq!(checkpoint.pause_reason.as_deref(), Some("needs_user_setup"));
        assert!(checkpoint.finish_done);
        assert_eq!(
            harness.finish_calls.load(Ordering::Relaxed),
            1,
            "finish runs once"
        );

        let events = harness.events.lock().expect("events").clone();
        // ret, chord, type, ret — then the provision detour's picker
        // ESC and its three unconfirmed terminal chords (the fake
        // source only repeats the last frame, so the terminal never
        // "opens" there and the detour falls back to the finish).
        assert_eq!(events.len(), 8, "{events:?}");
        assert!(!checkpoint.provision_done);
        assert_eq!(
            events[0], "keys:ret",
            "language screen confirmed with Enter"
        );
        assert_eq!(events[1], "keys:shift+meta_l+t", "Recovery terminal chord");
        let typed = events[2].strip_prefix("type:").expect("typed fetch line");
        assert!(typed.contains("curl -fsS"), "{typed}");
        assert!(typed.contains("10.222.0.2:8080/reims-install"), "{typed}");
        assert!(typed.contains("sh /tmp/reims-install.sh"), "{typed}");
        assert!(
            !typed.contains("eraseDisk"),
            "the script body is fetched, not typed: {typed}"
        );
        assert_eq!(events[3], "keys:ret", "script executed");

        // The checkpoint file on disk matches the final in-memory record.
        let path: PathBuf = harness.dir.path().join("autoinstall.json");
        let loaded = Checkpoint::load(&path).expect("checkpoint file");
        assert_eq!(loaded, *checkpoint);
    }

    #[test]
    fn provision_boot_runs_the_offline_script_before_finish() {
        // OC picker shape: black field, bright icon row, no bar.
        let mut picker = solid(rgb(0, 0, 0));
        for x0 in [55, 85, 115, 140] {
            rect(&mut picker, x0, 40, x0 + 14, 52, rgb(200, 200, 200));
        }
        // Recovery language chooser shape: dark card, accent row.
        let mut language = solid(rgb(10, 10, 10));
        rect(&mut language, 80, 40, 120, 50, rgb(0, 122, 255));
        let frames = vec![
            apple(),
            light(), // language -> Enter
            light(),
            light(),
            light(), // settled utilities -> chord
            blank(), // terminal opens
            blank(), // installer reboot signal
            apple(),
            light(), // installer UI (must NOT count as finished)
            blank(), // second reboot
            setup_assistant(),
            setup_assistant(), // settle -> ProvisionBoot
            picker.clone(),
            language,
            light(), // utilities settling (1)
            light(), // (2)
            light(), // settled -> chord
            blank(), // terminal opens
            blank(),
            blank(),
            blank(),
            blank(),
            blank(),
            blank(),
        ];
        let disk = FakeDisk::seq(&[1000, 1000, 2000, 5000, 9000, 9000, 9000, 9000]);
        let mut harness = harness(
            frames,
            disk,
            fast_limits(),
            AutoInstallConfig::recovery_only(),
        );
        let stage = harness.runner.run();
        assert_eq!(
            stage,
            Stage::SetupAssistant,
            "{:?}",
            harness.runner.checkpoint()
        );
        let checkpoint = harness.runner.checkpoint();
        assert!(
            checkpoint.provision_done,
            "provision ran once: {checkpoint:?}"
        );
        assert!(checkpoint.finish_done);
        assert_eq!(
            harness.finish_calls.load(Ordering::Relaxed),
            1,
            "finish runs once"
        );
        let events = harness.events.lock().expect("events").clone();
        assert!(
            events
                .iter()
                .any(|event| event == "type:sh /Volumes/REIMSPROV/provision-offline.sh"),
            "provision script typed in Recovery: {events:?}"
        );
        assert!(
            events.iter().any(|event| event == "keys:esc"),
            "picker shown with ESC: {events:?}"
        );
        assert!(
            events.iter().any(|event| event == "keys:right"),
            "Recovery entry selected: {events:?}"
        );
    }

    #[test]
    fn terminal_chord_retries_until_the_screen_changes() {
        // The first chord lands on a still-unfocused utilities window
        // (frame unchanged); the retry opens the terminal. The script
        // must be typed only after the change confirms focus.
        let frames = vec![
            apple(),
            light(), // language -> Enter
            light(),
            light(),
            light(), // settled utilities
            light(), // first chord missed: still utilities
            blank(), // second chord: terminal window
            blank(),
            apple(),
            light(),
            blank(),
            setup_assistant(),
            setup_assistant(),
        ];
        let disk = FakeDisk::seq(&[1000, 1000, 2000, 5000, 9000, 9000, 9000, 9000]);
        let mut harness = harness(
            frames,
            disk,
            fast_limits(),
            AutoInstallConfig::recovery_only(),
        );
        let stage = harness.runner.run();
        assert_eq!(
            stage,
            Stage::SetupAssistant,
            "{:?}",
            harness.runner.checkpoint()
        );
        let events = harness.events.lock().expect("events").clone();
        assert_eq!(events[0], "keys:ret");
        assert_eq!(events[1], "keys:shift+meta_l+t", "first chord");
        assert_eq!(events[2], "keys:shift+meta_l+t", "retry chord");
        assert!(
            events[3].starts_with("type:"),
            "script typed only after the change: {events:?}"
        );
        assert_eq!(events[4], "keys:ret", "script executed");
    }

    #[test]
    fn install_fetch_line_dials_the_portal_with_retries() {
        let line = install_fetch_line(18080);
        assert!(line.contains("10.222.0.2:18080/reims-install"), "{line}");
        assert!(line.contains("seq 1 10"), "{line}");
        assert!(line.contains("sleep 3"), "{line}");
        assert!(
            line.contains("curl -fsS -m 10 -o /tmp/reims-install.sh"),
            "per-attempt timeout so a stale first guestfwd connection retries instead of hanging: {line}"
        );
    }

    #[test]
    fn install_script_names_the_erased_volume_and_the_installer() {
        let script = install_script();
        assert!(
            script.contains("diskutil list internal physical"),
            "{script}"
        );
        assert!(script.contains("startosinstall"), "{script}");
        // No password, no interactive prompt: the script is fully typed.
        assert!(!script.contains("password"), "{script}");
    }

    #[test]
    fn no_reboot_signal_never_finishes_the_install() {
        let frames = vec![
            apple(),
            light(),
            light(),
            light(),
            light(),
            blank(),
            half(false),
            half(true),
            half(false),
            half(true),
            half(false),
            half(true),
            half(false),
        ];
        let mut limits = fast_limits();
        limits.install_max_polls = 6;
        let disk = FakeDisk::seq(&[1000, 5000, 9000, 20_000, 30_000, 40_000, 50_000]);
        let mut harness = harness(frames, disk, limits, AutoInstallConfig::recovery_only());
        let stage = harness.runner.run();
        assert_eq!(
            stage,
            Stage::PausedForUser,
            "{:?}",
            harness.runner.checkpoint()
        );
        assert_eq!(
            harness.runner.checkpoint().pause_reason.as_deref(),
            Some("install_timeout")
        );
        assert_eq!(
            harness.finish_calls.load(Ordering::Relaxed),
            0,
            "never finished"
        );
        assert!(!harness.runner.checkpoint().finish_done);
    }

    #[test]
    fn stalled_install_pauses_for_the_user() {
        let frames = vec![
            apple(),
            light(),
            light(),
            light(),
            light(),
            blank(),
            blank(),
            light(),
            light(),
            light(),
            light(),
        ];
        let mut limits = fast_limits();
        limits.stall_polls = 3;
        let disk = FakeDisk::constant(1000);
        let mut harness = harness(frames, disk, limits, AutoInstallConfig::recovery_only());
        let stage = harness.runner.run();
        assert_eq!(
            stage,
            Stage::PausedForUser,
            "{:?}",
            harness.runner.checkpoint()
        );
        assert_eq!(
            harness.runner.checkpoint().pause_reason.as_deref(),
            Some("install_stalled")
        );
        assert_eq!(harness.finish_calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn unknown_boot_screen_pauses_without_touching_input() {
        let mut limits = fast_limits();
        limits.unknown_polls = 3;
        let frames = vec![grey(), grey(), grey(), grey()];
        let mut harness = harness(
            frames,
            FakeDisk::constant(1000),
            limits,
            AutoInstallConfig::recovery_only(),
        );
        let stage = harness.runner.run();
        assert_eq!(
            stage,
            Stage::PausedForUser,
            "{:?}",
            harness.runner.checkpoint()
        );
        assert_eq!(
            harness.runner.checkpoint().pause_reason.as_deref(),
            Some("unknown_boot_screen")
        );
        assert!(
            harness.events.lock().expect("events").is_empty(),
            "no blind keys"
        );
    }

    #[test]
    fn unaccepted_sla_pauses_at_preflight() {
        let mut config = AutoInstallConfig::recovery_only();
        config.sla_accepted = false;
        let mut harness = harness(vec![], FakeDisk::constant(1000), fast_limits(), config);
        let stage = harness.runner.run();
        assert_eq!(stage, Stage::PausedForUser);
        assert_eq!(
            harness.runner.checkpoint().pause_reason.as_deref(),
            Some("sla_not_accepted")
        );
        assert!(harness.events.lock().expect("events").is_empty());
    }

    #[test]
    fn finished_checkpoint_resumes_without_running_finish_again() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("autoinstall.json");
        let now_iso = iso_from_unix(1_700_000_000);
        let mut checkpoint = Checkpoint::new(Stage::FinishInstall, &now_iso);
        checkpoint.finish_done = true;
        checkpoint.save(&path).expect("seed checkpoint");
        let events = Arc::new(Mutex::new(Vec::new()));
        let finish_calls = Arc::new(AtomicUsize::new(0));
        let mut runner = Runner::new(
            Box::new(VecSource::new(vec![])),
            Box::new(RecordingSink {
                events: Arc::clone(&events),
            }),
            Box::new(FakeDisk::constant(1000)),
            Box::new(FakeFinish {
                calls: Arc::clone(&finish_calls),
            }),
            Box::new(FakeClock {
                now: Arc::new(Mutex::new(1_700_000_000)),
            }),
            Box::new(crate::autoinstall::ocr::NoneEngine),
            AutoInstallConfig::recovery_only(),
            fast_limits(),
            ControlFlags::new(),
            None,
            path,
        );
        assert_eq!(runner.run(), Stage::SetupAssistant);
        assert_eq!(
            finish_calls.load(Ordering::Relaxed),
            0,
            "finish is idempotent"
        );
        assert!(events.lock().expect("events").is_empty());
        assert!(runner.checkpoint().finish_done);
    }

    #[test]
    fn cancel_stops_the_run_between_polls() {
        let dir = tempfile::tempdir().expect("temp dir");
        let control = ControlFlags::new();
        let cancel_flag = control.cancel_flag();
        let mut source = VecSource::new(vec![apple(), apple(), apple(), apple()]);
        source.cancel_after = Some((2, cancel_flag));
        let mut runner = Runner::new(
            Box::new(source),
            Box::new(RecordingSink::default()),
            Box::new(FakeDisk::constant(1000)),
            Box::new(FakeFinish {
                calls: Arc::new(AtomicUsize::new(0)),
            }),
            Box::new(FakeClock {
                now: Arc::new(Mutex::new(1_700_000_000)),
            }),
            Box::new(crate::autoinstall::ocr::NoneEngine),
            AutoInstallConfig::recovery_only(),
            fast_limits(),
            control,
            None,
            dir.path().join("autoinstall.json"),
        );
        assert_eq!(runner.run(), Stage::Stopped);
        assert_eq!(runner.checkpoint().status, RunStatus::Stopped);
    }

    #[test]
    fn beat_publishes_every_time_but_writes_the_checkpoint_at_most_once_a_minute() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("autoinstall.json");
        let now = Arc::new(Mutex::new(1_700_000_000_i64));
        let sink = Arc::new(Mutex::new(crate::autoinstall::StatusView::idle()));
        let mut runner = manual_runner(
            path.clone(),
            Arc::clone(&now),
            Some(Arc::clone(&sink)),
            AutoInstallConfig::recovery_only(),
        );

        runner.beat("first beat");
        assert_eq!(
            Checkpoint::load(&path).expect("checkpoint").message,
            "first beat"
        );
        assert_eq!(
            sink.lock().expect("sink").message,
            "first beat",
            "the view publishes on the first beat"
        );

        // Same clock instant: the view moves, the file does not.
        runner.beat("second beat");
        assert_eq!(
            sink.lock().expect("sink").message,
            "second beat",
            "the view publishes on every beat"
        );
        assert_eq!(
            Checkpoint::load(&path).expect("checkpoint").message,
            "first beat",
            "a beat inside the minute must not rewrite the checkpoint"
        );

        // Past the throttle horizon the file catches up.
        *now.lock().expect("clock") += super::CHECKPOINT_WRITE_INTERVAL_SECS + 1;
        runner.beat("third beat");
        assert_eq!(
            Checkpoint::load(&path).expect("checkpoint").message,
            "third beat"
        );
    }

    #[test]
    fn checkpoint_save_failure_surfaces_once_in_the_status_view() {
        let dir = tempfile::tempdir().expect("temp dir");
        // A regular file where the checkpoint folder must be created:
        // every save fails.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"not a folder").expect("blocker file");
        let path = blocker.join("autoinstall.json");
        let now = Arc::new(Mutex::new(1_700_000_000_i64));
        let sink = Arc::new(Mutex::new(crate::autoinstall::StatusView::idle()));
        let mut config = AutoInstallConfig::recovery_only();
        config.sla_accepted = false;
        let mut runner = manual_runner(path, Arc::clone(&now), Some(Arc::clone(&sink)), config);

        // The preflight pause force-persists; the failure is reported in
        // the view instead of being swallowed.
        assert_eq!(runner.run(), Stage::PausedForUser);
        let message = sink.lock().expect("sink").message.clone();
        assert!(
            message.contains("checkpoint save failed"),
            "the save failure must surface in the status view: {message}"
        );
        assert_eq!(
            sink.lock().expect("sink").stage,
            Stage::PausedForUser,
            "in-memory state still published despite the failed write"
        );

        // The next beat must not repeat the warning.
        runner.beat("still paused");
        assert_eq!(
            sink.lock().expect("sink").message,
            "still paused",
            "the save failure is reported once, not on every beat"
        );
    }
}
