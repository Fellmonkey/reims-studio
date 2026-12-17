//! Checkpoint record, stage/status types and the ISO-8601 timestamp helpers.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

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

    pub(super) const fn is_runnable(self) -> bool {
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
