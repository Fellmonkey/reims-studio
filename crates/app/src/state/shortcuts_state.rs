//! Settings "Shortcuts and file types" card state: the live summary of
//! per-app shortcuts and installer associations, the in-flight action and
//! the remove-all confirmation.

use crate::app_integration::{BatchReport, ShortcutSummary};

/// One shortcut/association action the user started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShortcutAction {
    /// Apply shortcuts for every registered app.
    ApplyAll,
    /// Remove every manifest-owned app shortcut (associations untouched).
    RemoveShortcuts,
    /// Remove every manifest-owned shortcut and association.
    RemoveAll,
    /// Re-apply recorded entries with the current launcher/icon.
    Repair,
    /// Create one app's shortcut.
    ApplyApp,
    /// Remove one app's shortcut.
    RemoveApp,
    /// Register installer file associations.
    AssociationsOn,
    /// Remove owned installer file associations.
    AssociationsOff,
}

/// Settings shortcuts card state rendered by the view and touched by the
/// Apps shortcut handlers.
#[derive(Default)]
pub(crate) struct ShortcutsUiState {
    /// A summary refresh is in flight on a worker.
    pub(crate) loading: bool,
    /// A shortcut action is in flight on a worker.
    pub(crate) running: bool,
    /// The last live summary; `None` until the first refresh lands.
    pub(crate) summary: Option<ShortcutSummary>,
    /// The last load/action failure message, when any.
    pub(crate) error: Option<String>,
    /// The remove-all confirmation panel is open.
    pub(crate) confirming_remove_all: bool,
    /// The action currently running on the worker.
    pub(crate) pending_action: Option<ShortcutAction>,
}

impl ShortcutsUiState {
    /// Whether either a load or an action is in flight.
    pub(crate) fn busy(&self) -> bool {
        self.loading || self.running
    }
}

/// Convenience alias so handlers can name the action result payload.
pub(crate) type ShortcutActionOutcome = Result<BatchReport, String>;
