//! Pure stream session state machine, latest-wins mailbox and idle power logic.
//!
//! Everything in this module is sans-I/O and deterministic: time is injected
//! as `now_ms`, and all decisions are returned as data ([`SessionEffect`],
//! [`PowerDecision`], [`StreamUiSnapshot`]) for the engine thread to execute.
//!
//! - [`SessionMachine`] drives the Stream session phases from
//!   [`SessionEvent`]s and emits [`SessionEffect`]s (QMP, RFB, UI, notices).
//! - [`LatestWins`] is a single-slot publish/take mailbox for snapshots and
//!   last-writer-wins UI wishes.
//! - [`IdlePower`] evaluates guest-aware auto-pause and the optional
//!   hibernate tier from [`IdleSignals`].
//! - [`StreamUiSnapshot`] is the only UI-facing projection (2-4 Hz).

mod idle;
mod latest_wins;
mod machine;
mod snapshot;
mod state;

pub use idle::{
    DEFAULT_IDLE_PAUSE_DELAY_MS, IdlePower, IdleSignals, MAX_IDLE_PAUSE_DELAY_MS,
    MIN_HIBERNATE_DELAY_MS, MIN_IDLE_PAUSE_DELAY_MS, PowerConfig, PowerDecision,
};
pub use latest_wins::LatestWins;
pub use machine::SessionMachine;
pub use snapshot::{
    SNAPSHOT_HEARTBEAT_MS, SNAPSHOT_MIN_INTERVAL_MS, StreamUiSnapshot, UiAppJob, UiAppJobState,
    UiWindow,
};
pub use state::{
    AQUA_SESSION_TIMEOUT_MS, DegradeReason, FailureReason, LogTag, PauseReason, RFB_RETRY_BASE_MS,
    RFB_RETRY_MAX_MS, SessionEffect, SessionEvent, SessionPhase, SessionStatus, WAKE_MAX_RETRIES,
    WAKE_TIMEOUT_MS, WakeReason,
};

#[cfg(test)]
mod tests;
