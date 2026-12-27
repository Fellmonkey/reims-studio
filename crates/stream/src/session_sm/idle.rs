//! Guest-aware idle auto-pause and hibernate tier evaluation.

use std::cell::Cell;

use crate::types::StreamView;

/// Default idle pause delay: 5 minutes.
pub const DEFAULT_IDLE_PAUSE_DELAY_MS: u64 = 300_000;
/// Minimum allowed configured idle pause delay (60 seconds).
pub const MIN_IDLE_PAUSE_DELAY_MS: u64 = 60_000;
/// Maximum allowed configured idle pause delay (24 hours).
pub const MAX_IDLE_PAUSE_DELAY_MS: u64 = 86_400_000;
/// Minimum allowed hibernate-after-pause delay (60 seconds).
pub const MIN_HIBERNATE_DELAY_MS: u64 = 60_000;

/// Power policy configuration (from `vm.toml` `[power]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerConfig {
    /// Enable automatic pause after idle time; default `true`.
    pub idle_pause: bool,
    /// Idle delay before requesting pause; default [`DEFAULT_IDLE_PAUSE_DELAY_MS`],
    /// allowed range [`MIN_IDLE_PAUSE_DELAY_MS`]..=[`MAX_IDLE_PAUSE_DELAY_MS`].
    /// [`IdlePower::evaluate`] uses the configured value as-is.
    pub idle_pause_delay_ms: u64,
    /// Optional hibernate tier after a pause; `None` disables it. When
    /// `Some`, values are expected to be at least [`MIN_HIBERNATE_DELAY_MS`].
    pub hibernate_after_ms: Option<u64>,
    /// Wake on user input; default `true` (always true in v0).
    pub wake_on_input: bool,
}

impl Default for PowerConfig {
    fn default() -> Self {
        Self {
            idle_pause: true,
            idle_pause_delay_ms: DEFAULT_IDLE_PAUSE_DELAY_MS,
            hibernate_after_ms: None,
            wake_on_input: true,
        }
    }
}

/// Guest-aware signals evaluated by [`IdlePower`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IdleSignals {
    /// Current presentation view; `MacMode` is always active.
    pub view: StreamView,
    /// Visible app windows (`WindowTree::visible_app_count()`).
    pub open_app_windows: u32,
    /// Guest input or wake happened within the idle delay.
    pub guest_input_recent: bool,
    /// Active application jobs (install, shrink, ...).
    pub running_jobs: u32,
    /// Autoinstall/installer/provision/migration is running.
    pub installer_active: bool,
    /// Audio is active in the guest; `false` when unknown.
    pub audio_active: bool,
    /// Engine manifest advertises `vm-suspend`.
    pub hibernate_supported: bool,
    /// Platform verification of hibernation passed (false on Windows and on
    /// Linux until L2).
    pub hibernate_verified: bool,
}

/// Decision returned by [`IdlePower::evaluate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerDecision {
    /// Nothing to do.
    None,
    /// Pause the running VM (`QMP stop`).
    RequestPause,
    /// Hibernate the already paused VM.
    RequestHibernate,
}

/// Deterministic idle power evaluator with injected time.
///
/// `evaluate` takes `&self` per contract and therefore uses `Cell` for its
/// internal timestamps; it is `Send` but not `Sync`.
#[derive(Debug, Clone, Default)]
pub struct IdlePower {
    quiet_since_ms: Cell<Option<u64>>,
    paused_since_ms: Cell<Option<u64>>,
}

impl IdlePower {
    /// Creates an evaluator with no timestamps.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates the current idle state at `now_ms`.
    ///
    /// Activity is any of: open app windows, recent guest input, running
    /// jobs, an active installer, active audio, or [`StreamView::MacMode`].
    /// While any activity is present both internal markers are cleared and
    /// the decision is [`PowerDecision::None`].
    ///
    /// In quiet conditions (not paused) `quiet_since_ms` is fixed on the
    /// first quiet evaluation and [`PowerDecision::RequestPause`] is returned
    /// once `now_ms - quiet_since_ms >= idle_pause_delay_ms` if `idle_pause`
    /// is enabled.
    ///
    /// Once paused (via [`Self::on_paused`]), only the hibernate tier is
    /// evaluated: [`PowerDecision::RequestHibernate`] is returned once
    /// `now_ms - paused_since_ms >= hibernate_after_ms`, when
    /// `hibernate_after_ms` is set and both `hibernate_supported` and
    /// `hibernate_verified` are true.
    #[must_use]
    pub fn evaluate(&self, now_ms: u64, cfg: &PowerConfig, signals: &IdleSignals) -> PowerDecision {
        let active = signals.open_app_windows > 0
            || signals.guest_input_recent
            || signals.running_jobs > 0
            || signals.installer_active
            || signals.audio_active
            || signals.view == StreamView::MacMode;
        if active {
            self.quiet_since_ms.set(None);
            self.paused_since_ms.set(None);
            return PowerDecision::None;
        }
        if let Some(paused_since) = self.paused_since_ms.get() {
            if let Some(after) = cfg.hibernate_after_ms
                && signals.hibernate_supported
                && signals.hibernate_verified
                && now_ms.saturating_sub(paused_since) >= after
            {
                return PowerDecision::RequestHibernate;
            }
            return PowerDecision::None;
        }
        let quiet_since = match self.quiet_since_ms.get() {
            Some(since) => since,
            None => {
                self.quiet_since_ms.set(Some(now_ms));
                now_ms
            }
        };
        if cfg.idle_pause && now_ms.saturating_sub(quiet_since) >= cfg.idle_pause_delay_ms {
            return PowerDecision::RequestPause;
        }
        PowerDecision::None
    }

    /// Records that the VM was paused at `now_ms`; starts the hibernate tier.
    pub fn on_paused(&mut self, now_ms: u64) {
        self.paused_since_ms.set(Some(now_ms));
        self.quiet_since_ms.set(None);
    }

    /// Records that the VM resumed at `now_ms`; restarts the quiet window.
    pub fn on_resumed(&mut self, now_ms: u64) {
        self.paused_since_ms.set(None);
        self.quiet_since_ms.set(Some(now_ms));
    }

    /// Milliseconds spent quiet since `quiet_since_ms`, or `None` when not
    /// quiet (activity present, nothing evaluated yet, or paused).
    #[must_use]
    pub fn quiet_for_ms(&self, now_ms: u64) -> Option<u64> {
        self.quiet_since_ms
            .get()
            .map(|since| now_ms.saturating_sub(since))
    }
}

#[cfg(test)]
mod tests;
