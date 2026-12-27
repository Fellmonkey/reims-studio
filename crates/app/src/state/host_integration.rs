//! Settings "Host integration" card state: the recorded host-side changes
//! outside the portable folder, their cleanup plan, the inline confirmation
//! and the last cleanup report.

use reims_platform::host_mutations::{CleanupPlan, CleanupReport};

/// Host-integration cleanup state rendered by the Settings card.
#[derive(Default)]
pub(crate) struct HostIntegrationUiState {
    /// A cleanup-plan refresh is in flight on a worker.
    pub(crate) loading: bool,
    /// The last cleanup plan; `None` until the first refresh lands.
    pub(crate) plan: Option<CleanupPlan>,
    /// The inline cleanup confirmation is on screen.
    pub(crate) confirming: bool,
    /// Mutation ids shown in the open confirmation; cleanup refuses to run
    /// if the live plan no longer has exactly this set.
    pub(crate) confirmed_ids: Vec<String>,
    /// A cleanup run is in flight on a worker.
    pub(crate) running: bool,
    /// The last successful cleanup report, for the result panel.
    pub(crate) report: Option<CleanupReport>,
    /// The last refresh or cleanup failure message, when any.
    pub(crate) error: Option<String>,
}
