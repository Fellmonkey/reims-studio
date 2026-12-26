//! Poll budgets, shared control flags and the wall clock.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reims_core::contracts::NetworkMode;

use super::Clock;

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
    /// Whether the VM has a REIMSPROV provision image staged. False is a
    /// VM created without `[provision]` and without the tools-only image
    /// (or a dev build without embedded guest binaries): the detour is
    /// skipped instead of typing a script that does not exist.
    pub provision_image: bool,
    /// Whether that image carries offline account provisioning (a
    /// `[provision]` intent), as opposed to the account-free guest-tools
    /// daemon payload.
    pub provision_account: bool,
    /// Whether the staged image carries `provision-tools.sh`. Account-only
    /// images built without a guest-tools payload do not, so the detour
    /// types only the scripts the image actually has.
    pub provision_tools: bool,
    /// Guest-bridge portal port the typed fetch line dials (the
    /// settings' bridge port; the worker fills it from the root).
    pub bridge_port: u16,
    /// Guest network mode: the typed fetch line dials the bridge at the
    /// mode's guest-side host alias (`10.0.2.2` under NAT, the management
    /// NIC's `10.222.0.2` in bridge/off modes).
    pub network_mode: NetworkMode,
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
            provision_image: true,
            provision_account: true,
            provision_tools: true,
            bridge_port: 8080,
            network_mode: NetworkMode::Nat,
            error_max: 12,
            disk_growth_min_bytes: 256 * 1024 * 1024,
            frame_diff_epsilon: 0.5,
        }
    }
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
