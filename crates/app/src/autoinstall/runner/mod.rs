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

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reims_core::contracts::{AutoInstallConfig, AutoInstallMode};

use crate::screen::RgbaFrame;

use super::StatusView;
use super::ocr::OcrEngine;
use super::vision::{self, FrameClass};

mod checkpoint;
mod config;
mod flow;

pub(crate) use checkpoint::{
    CHECKPOINT_WRITE_INTERVAL_SECS, Checkpoint, RunStatus, Stage, iso_from_unix, resume_stage,
};
pub(crate) use config::{ControlFlags, RunnerConfig, SystemClock};
use flow::{Flow, TerminalOpen};
pub(crate) use flow::{install_fetch_line, install_script};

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
        self.type_text(&install_fetch_line(
            self.limits.bridge_port,
            self.limits.network_mode,
        ))?;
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
        if !self.limits.provision_image {
            self.transition(
                Stage::FinishInstall,
                "provision skipped: no provision image",
            );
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
        polls = self.wait_for_stable_terminal(polls, &mut errors)?;
        // The tools-only daemon payload runs in the same root terminal,
        // no password: the image carries the root LaunchDaemon and its
        // root-only conf, and the daemon starts on the next boot. An
        // account-only image has no tools script, so only type it when
        // the staged image actually carries it.
        if self.limits.provision_tools {
            self.type_text("sh /Volumes/REIMSPROV/provision-tools.sh")?;
            self.press(&["ret"])?;
            let _ = self.wait_for_stable_terminal(polls, &mut errors)?;
        }
        self.checkpoint.provision_done = true;
        self.persist(true);
        self.transition(
            Stage::FinishInstall,
            "provision script ran; finishing install",
        );
        Ok(())
    }

    /// Waits until the terminal output stops changing for a few frames (the
    /// prompt is back), returning the updated poll count. Frame-confirmed:
    /// it never presses a key and never needs a password.
    fn wait_for_stable_terminal(
        &mut self,
        mut polls: usize,
        errors: &mut usize,
    ) -> Result<usize, Flow> {
        let mut prev: Option<RgbaFrame> = None;
        let mut stable = 0usize;
        while polls <= self.limits.provision_max_polls {
            self.gate()?;
            let Some(frame) = self.next_frame(errors)? else {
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
        Ok(polls)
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
                if self.checkpoint.provision_done || !self.limits.provision_image {
                    self.transition(Stage::FinishInstall, "installer finished");
                } else {
                    let message = if self.limits.provision_account {
                        "installer finished; provisioning the account"
                    } else {
                        "installer finished; installing guest tools"
                    };
                    self.transition(Stage::ProvisionBoot, message);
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
            if self.limits.provision_account {
                "install finished and provisioned; sign in with the created account"
            } else if self.limits.provision_tools {
                "install finished; guest tools installed; complete Setup Assistant by hand"
            } else {
                "install finished; complete Setup Assistant by hand"
            }
        } else {
            "install finished; complete Setup Assistant by hand"
        };
        self.pause_at(Stage::SetupAssistant, "needs_user_setup", message);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
