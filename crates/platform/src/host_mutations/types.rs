//! Public data types of the host-mutation layer.

use std::path::PathBuf;

use super::spec::MutationSpec;

/// Live verification state of one host mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationStatus {
    /// Recorded and verified owned.
    Applied,
    /// Present on the host but not yet recorded by the launcher.
    Present,
    /// Recorded but no longer present.
    Missing,
    /// Present but changed outside the launcher, or blocked by one.
    Stale,
    /// Last recorded operation failed.
    Failed,
}

impl MutationStatus {
    /// Stable lowercase label used by reports and the CLI.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Present => "present",
            Self::Missing => "missing",
            Self::Stale => "stale",
            Self::Failed => "failed",
        }
    }
}

/// How deeply a revert should undo a mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevertMode {
    /// Explicit single-mutation removal: undo only what the entry owns.
    Remove,
    /// Full integration cleanup: also detach shared topology such as a bridge
    /// uplink attached for a Linux TAP.
    Cleanup,
}

/// Evidence returned by a runner after a successful apply.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunnerEvidence {
    /// Fingerprint of the created or written target, when it is file-backed.
    pub fingerprint: Option<String>,
    /// Previous target state needed to restore it on revert.
    pub previous: Option<String>,
}

/// Read-only verification result for one mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostProbe {
    /// Target is absent.
    Absent,
    /// Target exists but is not known to be owned by the launcher.
    Present,
    /// Target matches the recorded owned mutation.
    Owned,
    /// Target exists but differs from the record; the text explains why.
    Stale(String),
}

/// Typed backend failure from a [`HostRunner`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct RunnerError(
    /// Human-readable failure detail.
    pub String,
);

/// One recorded mutation owned by the portable folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostMutationRecord {
    /// Stable mutation identifier.
    pub id: String,
    /// Mutation parameters that produced the recorded state.
    pub spec: MutationSpec,
    /// Unix timestamp (seconds) when the mutation was last applied.
    pub applied_at_unix: u64,
    /// Fingerprint of the owned target written by apply.
    pub fingerprint: Option<String>,
    /// Previous target state captured before apply.
    pub previous: Option<String>,
    /// Last failed operation for this record, cleared on a successful apply.
    pub last_error: Option<String>,
}

/// Backend that probes, applies and reverts host mutations.
pub trait HostRunner: Send + Sync {
    /// Whether this host supports `spec`.
    fn supports(&self, spec: &MutationSpec) -> bool;
    /// Read-only verification; must never mutate the host.
    fn probe(&self, spec: &MutationSpec, record: Option<&HostMutationRecord>) -> HostProbe;
    /// Applies `spec` and returns ownership evidence.
    ///
    /// # Errors
    ///
    /// Returns [`RunnerError`] when execution fails or the spec is invalid.
    fn apply(&self, spec: &MutationSpec) -> Result<RunnerEvidence, RunnerError>;
    /// Reverts `spec`; with a record, ownership and fingerprints are checked.
    ///
    /// # Errors
    ///
    /// Returns [`RunnerError`] when the target is stale or the backend fails.
    fn revert(
        &self,
        spec: &MutationSpec,
        record: Option<&HostMutationRecord>,
        mode: RevertMode,
    ) -> Result<(), RunnerError>;
}

/// One audit event in the manifest journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalEvent {
    /// Unix timestamp (seconds) of the event.
    pub at_unix: u64,
    /// Short action label (`apply`, `remove`, `cleanup`).
    pub action: String,
    /// Mutation identifier the event belongs to.
    pub id: String,
    /// Whether the operation succeeded.
    pub ok: bool,
    /// Human-readable detail.
    pub detail: String,
}

/// Live view of one recorded mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationView {
    /// Mutation identifier.
    pub id: String,
    /// Stable mutation kind.
    pub kind: String,
    /// Human-readable target.
    pub target: String,
    /// Description of what the mutation changes.
    pub description: String,
    /// Verified live status.
    pub status: MutationStatus,
    /// Whether the mutation is present in the manifest.
    pub recorded: bool,
    /// Whether this host supports the mutation.
    pub supported: bool,
    /// Unix timestamp when the mutation was applied.
    pub applied_at_unix: Option<u64>,
    /// Recorded fingerprint.
    pub fingerprint: Option<String>,
    /// Recorded previous state.
    pub previous: Option<String>,
    /// Last recorded failure.
    pub last_error: Option<String>,
    /// Recorded mutation parameters.
    pub spec: MutationSpec,
    /// Steps a cleanup or removal would perform.
    pub remove_steps: Vec<String>,
}

/// Whole-integration status of the host-mutation layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostIntegrationStatus {
    /// Path of the manifest file.
    pub manifest_path: PathBuf,
    /// Whether the manifest file exists on disk.
    pub manifest_present: bool,
    /// Live views of recorded mutations.
    pub mutations: Vec<MutationView>,
    /// Audit journal from the manifest.
    pub journal: Vec<JournalEvent>,
    /// Number of views with [`MutationStatus::Applied`].
    pub applied: usize,
    /// Number of views with [`MutationStatus::Present`].
    pub present: usize,
    /// Number of views with [`MutationStatus::Missing`].
    pub missing: usize,
    /// Number of views with [`MutationStatus::Stale`].
    pub stale: usize,
    /// Number of views with [`MutationStatus::Failed`].
    pub failed: usize,
}

/// What a dry-run apply would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanAction {
    /// The mutation would be created and recorded.
    WouldApply,
    /// The recorded mutation would be refreshed or updated.
    WouldUpdate,
    /// The recorded mutation already matches its live owned state.
    AlreadyApplied,
    /// An unowned target already exists and is not ours to take over.
    AlreadyPresent,
    /// This host cannot apply the mutation.
    Unsupported,
    /// A tracked target changed outside the launcher, so apply is refused.
    BlockedStale,
}

impl PlanAction {
    /// Stable lowercase label used by reports and the CLI.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WouldApply => "would_apply",
            Self::WouldUpdate => "would_update",
            Self::AlreadyApplied => "already_applied",
            Self::AlreadyPresent => "already_present",
            Self::Unsupported => "unsupported",
            Self::BlockedStale => "blocked_stale",
        }
    }
}

/// Dry-run plan for one mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationPlan {
    /// Mutation identifier.
    pub id: String,
    /// Stable mutation kind.
    pub kind: String,
    /// Human-readable target.
    pub target: String,
    /// Verified live status.
    pub status: MutationStatus,
    /// Planned action.
    pub action: PlanAction,
    /// Steps apply would perform.
    pub steps: Vec<String>,
    /// Human-readable explanation.
    pub message: String,
}

/// Result of applying or removing one mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationOutcome {
    /// Mutation identifier.
    pub id: String,
    /// Resulting live status.
    pub status: MutationStatus,
    /// Whether the host or manifest changed.
    pub changed: bool,
    /// Human-readable explanation.
    pub message: String,
    /// Recorded mutation when one remains.
    pub record: Option<HostMutationRecord>,
}

/// One entry of a cleanup plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupItem {
    /// Mutation identifier.
    pub id: String,
    /// Stable mutation kind.
    pub kind: String,
    /// Human-readable target.
    pub target: String,
    /// Description of what the mutation changes.
    pub description: String,
    /// Verified live status.
    pub status: MutationStatus,
    /// Whether this host supports the mutation.
    pub supported: bool,
    /// Whether cleanup will remove or prune this entry.
    pub will_remove: bool,
    /// Steps cleanup would perform.
    pub steps: Vec<String>,
    /// Skip reason or extra note.
    pub note: Option<String>,
}

/// Plan for removing every manifest-owned mutation in reverse order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupPlan {
    /// Manifest path.
    pub manifest_path: PathBuf,
    /// Entries in reverse manifest order (dependents first).
    pub items: Vec<CleanupItem>,
    /// Number of entries cleanup will remove or prune.
    pub removable: usize,
    /// Number of entries cleanup will skip.
    pub skipped: usize,
}

/// Outcome of one cleanup entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupItemOutcome {
    /// The mutation was reverted and its entry dropped.
    Removed,
    /// The target was already absent, so the entry was pruned.
    AlreadyAbsent,
    /// The entry was kept untouched.
    Skipped,
    /// Revert failed; the entry was kept with the error recorded.
    Failed,
}

impl CleanupItemOutcome {
    /// Stable lowercase label used by reports and the CLI.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Removed => "removed",
            Self::AlreadyAbsent => "already_absent",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
        }
    }
}

/// Result of one entry during cleanup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupEntryResult {
    /// Cleanup item that was processed.
    pub item: CleanupItem,
    /// Outcome of this entry.
    pub outcome: CleanupItemOutcome,
    /// Human-readable detail.
    pub detail: String,
}

/// Result of running cleanup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupReport {
    /// Manifest path.
    pub manifest_path: PathBuf,
    /// Per-entry results in processing order (reverse manifest order).
    pub results: Vec<CleanupEntryResult>,
    /// Entries removed.
    pub removed: usize,
    /// Entries pruned because they were already absent.
    pub already_absent: usize,
    /// Entries skipped.
    pub skipped: usize,
    /// Entries that failed to revert and were kept.
    pub failed: usize,
    /// Entries remaining in the manifest after cleanup.
    pub remaining: usize,
}

/// Public error of the host-mutation layer.
#[derive(Debug, thiserror::Error)]
pub enum HostMutationsError {
    /// Reading, writing or creating the manifest failed.
    #[error("cannot access manifest {}: {source}", path.display())]
    ManifestIo {
        /// Manifest path.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// Manifest JSON is corrupt, unknown or structurally invalid.
    #[error("invalid manifest {}: {message}", path.display())]
    ManifestInvalid {
        /// Manifest path.
        path: PathBuf,
        /// What is wrong with the file.
        message: String,
    },
    /// Caller supplied an invalid mutation specification.
    #[error("invalid mutation specification: {0}")]
    InvalidSpec(String),
    /// The mutation is not supported on this host.
    #[error("mutation {id} is not supported on this host")]
    Unsupported {
        /// Mutation identifier.
        id: String,
    },
    /// A runner backend failed.
    #[error("mutation {id} failed: {message}")]
    Backend {
        /// Mutation identifier.
        id: String,
        /// Backend failure detail.
        message: String,
    },
    /// The target changed outside the launcher.
    #[error("mutation {id} is stale: {message}")]
    Stale {
        /// Mutation identifier.
        id: String,
        /// Why the target is stale.
        message: String,
    },
}
