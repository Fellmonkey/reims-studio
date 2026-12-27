//! UI snapshot data types and publication cadence constants.

use crate::types::{DisplayProfile, StreamView};

use super::state::SessionStatus;

/// Minimum interval between two UI snapshots (at most 4 Hz).
pub const SNAPSHOT_MIN_INTERVAL_MS: u64 = 250;

/// Maximum interval between two UI snapshots while the engine is active
/// (at least 2 Hz heartbeat).
pub const SNAPSHOT_HEARTBEAT_MS: u64 = 500;

/// State of one application job shown in the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAppJobState {
    /// Job is still running.
    Running,
    /// Job finished successfully.
    Done,
    /// Job failed with a UX error code.
    Failed {
        /// Kebab-case error code key.
        code: String,
    },
}

/// One application job shown in the UI snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiAppJob {
    /// Stable job identifier.
    pub id: u64,
    /// Operation name (`install`, `launch`, `shrink`, ...).
    pub op: String,
    /// Human-readable label of the app or package.
    pub label: String,
    /// Current job state.
    pub state: UiAppJobState,
}

/// One app window projected into the UI snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiWindow {
    /// Guest window id.
    pub id: u32,
    /// Application display name.
    pub app: String,
    /// Bundle identifier, or an empty string when unknown.
    pub bundle: String,
    /// Window title when known; falls back to the app name.
    pub title: String,
    /// Window is currently visible (not minimized/hidden).
    pub visible: bool,
    /// Window is minimized in the guest.
    pub minimized: bool,
}

/// UI-facing projection of the stream engine.
///
/// Published through [`super::LatestWins`] at 2-4 Hz. Contains no pixels,
/// passwords, tokens or paths. All fields are plain data so a snapshot built
/// from the same inputs is deterministic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamUiSnapshot {
    /// Monotonic snapshot revision.
    pub revision: u64,
    /// Time the snapshot was produced (`now_ms`).
    pub updated_at_ms: u64,
    /// VM name.
    pub vm: String,
    /// Active display profile.
    pub profile: DisplayProfile,
    /// Session status derived from [`SessionMachine::status`].
    ///
    /// [`SessionMachine::status`]: super::SessionMachine::status
    pub status: SessionStatus,
    /// Active stream view, when the session holds one.
    pub view: Option<StreamView>,
    /// Master framebuffer width in pixels (`0` before the first frame).
    pub width: u16,
    /// Master framebuffer height in pixels (`0` before the first frame).
    pub height: u16,
    /// Frames per second over the last two seconds.
    pub fps: u16,
    /// App windows from the window tree.
    pub windows: Vec<UiWindow>,
    /// Frontmost application pid, when known.
    pub front_pid: Option<i32>,
    /// `true` while the window list is stale.
    pub windows_stale: bool,
    /// Guest-quiet duration used for the auto-pause hint.
    pub quiet_ms: Option<u64>,
    /// Remaining time until idle auto-pause, when armed.
    pub auto_pause_in_ms: Option<u64>,
    /// Active and recent app jobs.
    pub jobs: Vec<UiAppJob>,
    /// Kebab-case UX failure key, not localized text.
    pub failure: Option<String>,
    /// Kebab-case UX notice key, not localized text.
    pub notice: Option<String>,
    /// `false` in `Stopping`/`Stopped`/`Hibernated`.
    pub surfaces_visible: bool,
}
