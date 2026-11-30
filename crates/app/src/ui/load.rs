//! One load model for every asynchronous flow in the launcher.
//!
//! The launcher used to describe the same "not started / running / done /
//! failed" cycle with a different mix of booleans, `Option`s and counters at
//! every call site. [`Load`] names the four states once and [`Job`] pairs one
//! of them with the [`ActionKind`] that produced it, so `busy` is a property of
//! the value instead of a second flag that has to be kept in sync.

use std::time::Instant;

use crate::ActionKind;

/// State of one asynchronous load.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_is_neither_busy_nor_settled() {
        let load: Load<()> = Load::Idle;
        assert!(!load.is_busy());
        assert!(load.ready().is_none());
        assert!(load.failed().is_none());
        assert!(load.progress().is_none());
        assert!(load.elapsed().is_none());
    }

    #[test]
    fn loading_is_busy_until_it_reports_progress() {
        let mut load: Load<()> = Load::loading();
        assert!(load.is_busy());
        assert!(load.ready().is_none());
        assert!(load.failed().is_none());
        assert!(load.progress().is_none());
        load.set_progress(3, 10);
        assert_eq!(load.progress(), Some((3, 10)));
        assert!(load.elapsed().is_some());
    }

    #[test]
    fn settled_loads_keep_their_payload() {
        let ready: Load<u8> = Load::Ready(7);
        assert!(!ready.is_busy());
        assert_eq!(ready.ready(), Some(&7));
        assert!(ready.failed().is_none());
        assert!(ready.progress().is_none());

        let failed: Load<u8> = Load::Failed(String::from("no network"));
        assert!(!failed.is_busy());
        assert!(failed.ready().is_none());
        assert_eq!(failed.failed(), Some("no network"));
        assert!(failed.progress().is_none());
    }

    #[test]
    fn progress_is_ignored_once_the_load_settled() {
        let mut ready: Load<()> = Load::Ready(());
        ready.set_progress(1, 2);
        assert!(ready.progress().is_none());
        assert!(ready.ready().is_some());
    }

    #[test]
    fn job_carries_its_action_and_reports_progress() {
        let mut job: Job<()> = Job::start(ActionKind::Install);
        assert_eq!(job.kind, ActionKind::Install);
        assert!(job.is_busy());
        assert_eq!(job.progress(), None);
        job.set_progress(512, 1024);
        assert_eq!(job.progress(), Some((512, 1024)));
        assert!(job.elapsed_ms() < 5_000);
    }

    #[test]
    fn finished_job_stops_being_busy() {
        let job: Job<()> = Job {
            kind: ActionKind::Doctor,
            state: Load::Ready(()),
        };
        assert!(!job.is_busy());
        assert_eq!(job.elapsed_ms(), 0);
        let job: Job<()> = Job {
            kind: ActionKind::Doctor,
            state: Load::Failed(String::from("boom")),
        };
        assert!(!job.is_busy());
        assert_eq!(job.elapsed_ms(), 0);
    }
}
