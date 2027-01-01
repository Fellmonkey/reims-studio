//! Reversible host mutations with manifest ownership, journal and cleanup.
//!
//! Every launcher change to the host (host tuning, autostart, Windows
//! features, TAP adapters, Linux TAP preparation) goes through one
//! [`HostMutations`] layer. The layer records only mutations it applied
//! itself in `<portable-root>/host-mutations.json`, verifies live state
//! through a [`HostRunner`], refuses to overwrite or delete targets that
//! changed outside the launcher, and can plan and run a full reverse-order
//! cleanup that removes exactly what the manifest owns.
//!
//! # Quick start
//!
//! ```
//! use reims_platform::host_mutations::{HostMutations, MutationSpec, PlanAction};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let layer = HostMutations::new("portable-root");
//! let spec = MutationSpec::Udmabuf;
//! let plan = layer.dry_run(&spec)?;
//! assert!(matches!(
//!     plan.action,
//!     PlanAction::WouldApply
//!         | PlanAction::AlreadyPresent
//!         | PlanAction::Unsupported
//!         | PlanAction::BlockedStale
//! ));
//! # Ok(())
//! # }
//! ```

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod app_integration;
mod cleanup;
mod commands;
mod constants;
mod manager;
mod manifest;
mod revert_scripts;
mod runner;
mod spec;
mod types;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_app_associations;
#[cfg(test)]
mod tests_app_layer;
#[cfg(test)]
mod tests_app_shortcut;
#[cfg(test)]
mod tests_cleanup;
#[cfg(test)]
mod tests_commands;
#[cfg(test)]
mod tests_manifest;
#[cfg(test)]
mod tests_runner;

pub use commands::{content_fingerprint, validated_username};
pub use constants::{
    BRIDGE_NAME, DISK_UDEV_FILE, DISK_UDEV_RULE, KVM_IGNORE_MSRS_FILE, KVM_IGNORE_MSRS_MODPROBE,
    KVM_IGNORE_MSRS_MODPROBE_FILE, MANIFEST_FILE_NAME, MIN_TTL_FILE, MIN_TTL_TMPFILES_FILE,
    MIN_TTL_TMPFILES_LINE, SYSCTL_FILE, UDEV_FILE, UDEV_RULE, UDMABUF_LIST_LIMIT_FILE,
    UDMABUF_LIST_LIMIT_MODPROBE_FILE, UDMABUF_LIST_LIMIT_TARGET, UDMABUF_LOAD_FILE,
};
pub use runner::LocalRunner;
pub use spec::MutationSpec;
pub use types::{
    CleanupEntryResult, CleanupItem, CleanupItemOutcome, CleanupPlan, CleanupReport,
    HostIntegrationStatus, HostMutationRecord, HostMutationsError, HostProbe, HostRunner,
    JournalEvent, MutationOutcome, MutationPlan, MutationStatus, MutationView, PlanAction,
    RevertMode, RunnerError, RunnerEvidence,
};

/// Portable-folder facade over the host-mutation manifest and a runner.
pub struct HostMutations {
    root: PathBuf,
    runner: Arc<dyn HostRunner>,
}

impl HostMutations {
    /// Creates a layer rooted at `root` using the local host runner.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::with_runner(root, Arc::new(LocalRunner::new()))
    }

    /// Creates a layer rooted at `root` with an injected runner.
    #[must_use]
    pub fn with_runner(root: impl Into<PathBuf>, runner: Arc<dyn HostRunner>) -> Self {
        Self {
            root: root.into(),
            runner,
        }
    }

    /// The portable root folder.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Path of `<root>/host-mutations.json`.
    #[must_use]
    pub fn manifest_path(&self) -> PathBuf {
        self.root.join(MANIFEST_FILE_NAME)
    }
}

impl fmt::Debug for HostMutations {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HostMutations")
            .field("root", &self.root)
            .field("manifest_path", &self.manifest_path())
            .finish_non_exhaustive()
    }
}
