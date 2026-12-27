//! Setup steps/pages and the shared `Load`/`Job` model for asynchronous flows.

use crate::i18n::Translator;
use std::time::Instant;

/// One step of the setup flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetupStep {
    /// Explain what will happen.
    Welcome,
    /// Host and bundle checks.
    Doctor,
    /// Pick a published engine build.
    Engine,
    /// macOS version, installer source and VM sizing.
    Configure,
    /// Installation status and launch.
    Install,
}

impl SetupStep {
    /// All steps in order.
    pub(crate) const ALL: [Self; 5] = [
        Self::Welcome,
        Self::Doctor,
        Self::Engine,
        Self::Configure,
        Self::Install,
    ];
    /// Short title shown above the progress bar, in the active locale.
    pub(crate) fn title(self, tr: &Translator) -> String {
        let key = match self {
            Self::Welcome => "step-welcome",
            Self::Doctor => "step-doctor",
            Self::Engine => "step-engine",
            Self::Configure => "step-configure",
            Self::Install => "step-install",
        };
        tr.format(key)
    }

    pub(crate) fn index(self) -> usize {
        match self {
            Self::Welcome => 0,
            Self::Doctor => 1,
            Self::Engine => 2,
            Self::Configure => 3,
            Self::Install => 4,
        }
    }

    pub(crate) fn previous(self) -> Option<Self> {
        match self {
            Self::Welcome => None,
            Self::Doctor => Some(Self::Welcome),
            Self::Engine => Some(Self::Doctor),
            Self::Configure => Some(Self::Engine),
            Self::Install => Some(Self::Configure),
        }
    }

    /// The following step in the fixed wizard order.
    ///
    /// Whether the user may actually advance is decided by
    /// [`can_continue`] and by the work each step still needs.
    pub(crate) fn next(self) -> Option<Self> {
        match self {
            Self::Welcome => Some(Self::Doctor),
            Self::Doctor => Some(Self::Engine),
            Self::Engine => Some(Self::Configure),
            Self::Configure => Some(Self::Install),
            Self::Install => None,
        }
    }
}

/// Top-level screen. Setup is the default on first launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    /// Sequential setup flow.
    Setup(SetupStep),
    /// Compact home after setup.
    Dashboard,
    /// Every VM under `vms/`: cards with status, actions and images.
    Vms,
    /// App library and Stream session status for the active VM.
    Apps,
    /// Engine builds and the active bundle.
    Engine,
    /// Advanced settings.
    Settings,
    /// Version, paths and project links.
    About,
}

/// Previous name of [`Page`], kept so existing call sites and tests compile.
pub(crate) type Stage = Page;

impl Page {
    /// Short title shown in the window header, in the active locale.
    pub(crate) fn title(self, tr: &Translator) -> String {
        let key = match self {
            Self::Setup(_) => "page-setup",
            Self::Dashboard => "page-dashboard",
            Self::Vms => "page-vms",
            Self::Apps => "page-apps",
            Self::Engine => "page-engine",
            Self::Settings => "page-settings",
            Self::About => "page-about",
        };
        tr.format(key)
    }
}

/// Actions whose completion time is shown in the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActionKind {
    /// Host checks.
    Doctor,
    /// Engine catalog refresh.
    Catalog,
    /// Engine download, verification and unpack.
    Install,
    /// VM creation.
    Vm,
    /// Emulator launch.
    Launch,
    /// VM restart (stop then start).
    Restart,
}

impl ActionKind {
    /// Fluent key of this action's label, shared by the footer badge and the
    /// result toast (which stores the key, not the formatted sentence, so a
    /// language switch re-renders it).
    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Self::Doctor => "action-kind-doctor",
            Self::Catalog => "action-kind-catalog",
            Self::Install => "action-kind-install",
            Self::Vm => "action-kind-vm",
            Self::Launch => "action-kind-launch",
            Self::Restart => "action-kind-restart",
        }
    }

    /// Label used in the completion badge, in the active locale.
    pub(crate) fn label(self, tr: &Translator) -> String {
        tr.format(self.label_key())
    }
}

/// Whether a finished action should be reported as succeeded or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActionResult {
    /// The action completed and its result toast is informational.
    Succeeded,
    /// The action failed and its result toast carries the failure.
    Failed,
}

impl ActionResult {
    pub(crate) fn of<T, E>(result: &Result<T, E>) -> Self {
        if result.is_ok() {
            Self::Succeeded
        } else {
            Self::Failed
        }
    }
}

/// One load model for every asynchronous flow in the launcher: the states
/// are named once here instead of as a different mix of booleans, `Option`s
/// and counters at every call site, so `busy` is a property of the value
/// instead of a second flag that has to be kept in sync.
#[derive(Debug, Clone)]
pub(crate) enum Load<T> {
    /// Nothing has been requested yet.
    Idle,
    /// A job is running; `progress` is `(done, total)` when it is measurable.
    Loading {
        /// When the job started, used for the completion duration.
        started: Instant,
        /// Bytes or items done out of the total, when the job reports them.
        progress: Option<(u64, u64)>,
    },
    /// The job finished successfully and carries its result.
    Ready(T),
    /// The job failed with a user-facing reason.
    Failed(String),
}

impl<T> Load<T> {
    /// Starts a running load.
    pub(crate) fn loading() -> Self {
        Self::Loading {
            started: Instant::now(),
            progress: None,
        }
    }

    /// Returns the result of a successful load.
    pub(crate) fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(value) => Some(value),
            Self::Idle | Self::Loading { .. } | Self::Failed(_) => None,
        }
    }

    /// Returns the failure reason, if the load failed.
    #[cfg(test)]
    pub(crate) fn failed(&self) -> Option<&str> {
        match self {
            Self::Failed(reason) => Some(reason),
            Self::Idle | Self::Loading { .. } | Self::Ready(_) => None,
        }
    }

    /// Returns true while the load is running.
    pub(crate) fn is_busy(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }

    /// Returns the reported progress while the load is running.
    pub(crate) fn progress(&self) -> Option<(u64, u64)> {
        match self {
            Self::Loading { progress, .. } => *progress,
            Self::Idle | Self::Ready(_) | Self::Failed(_) => None,
        }
    }

    /// Records progress for the running load; a settled load keeps its state.
    pub(crate) fn set_progress(&mut self, done: u64, total: u64) {
        if let Self::Loading { progress, .. } = self {
            *progress = Some((done, total));
        }
    }

    /// How long the job has been running, or `None` when it is not running.
    pub(crate) fn elapsed(&self) -> Option<std::time::Duration> {
        match self {
            Self::Loading { started, .. } => Some(started.elapsed()),
            Self::Idle | Self::Ready(_) | Self::Failed(_) => None,
        }
    }
}

/// A running load together with the action that owns it.
#[derive(Debug, Clone)]
pub(crate) struct Job<T> {
    /// Action reported in the footer badge and the completion toast.
    pub kind: ActionKind,
    /// Current state of the action.
    pub state: Load<T>,
}

impl<T> Job<T> {
    /// Starts a running job of `kind`.
    pub(crate) fn start(kind: ActionKind) -> Self {
        Self {
            kind,
            state: Load::loading(),
        }
    }

    /// Returns true while the job is running.
    pub(crate) fn is_busy(&self) -> bool {
        self.state.is_busy()
    }

    /// Returns the reported progress while the job is running.
    pub(crate) fn progress(&self) -> Option<(u64, u64)> {
        self.state.progress()
    }

    /// Records progress for the running job.
    pub(crate) fn set_progress(&mut self, done: u64, total: u64) {
        self.state.set_progress(done, total);
    }

    /// Milliseconds since the job started; zero when it is not running.
    pub(crate) fn elapsed_ms(&self) -> u128 {
        self.state
            .elapsed()
            .map_or(0, |elapsed| elapsed.as_millis())
    }
}

/// Last completed action and how long it took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActionFeedback {
    /// Which action completed.
    pub(crate) kind: ActionKind,
    /// Its label, formatted in the locale active when it finished — the
    /// badge is a historical record, not live chrome.
    pub(crate) label: String,
    /// Wall-clock duration in milliseconds.
    pub(crate) elapsed_ms: u128,
    /// Whether the action succeeded.
    pub(crate) ok: bool,
}
