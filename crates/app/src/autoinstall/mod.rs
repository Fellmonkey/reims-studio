//! Unattended macOS install, phase 1 (recovery-only MVP): boot Recovery,
//! erase the disk and start `startosinstall` from the offline terminal,
//! then pause at the Setup Assistant for the user.
//!
//! This module is the core — the state machine ([`runner`]), the
//! pixel probes ([`vision`]), the OCR seam ([`ocr`]) and the production
//! transports ([`worker`]) — behind [`WorkerHandle`] and the registry
//! the dashboard panel, the `vm autoinstall` CLI commands and the tick
//! drive. `start`/`resume` spawn the worker inside the running GUI
//! process, so they require a launched GUI (a direct headless `--cli`
//! invocation refuses); `status`/`stop`/`pause`/`preflight` also read
//! the persisted checkpoint (`autoinstall.json`) without one. The only
//! not-yet-wired surface is the phase-2 OCR/click targeting, marked
//! with targeted `dead_code` expectations where it sits.

pub(crate) mod ocr;
pub(crate) mod runner;
pub(crate) mod vision;
pub(crate) mod worker;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) use runner::{Checkpoint, ControlFlags, RunStatus, Stage};

use runner::iso_from_unix;

/// One VM's live install worker: its cancel/pause switches, its last
/// status view, and (once spawned) its thread.
pub(crate) struct WorkerHandle {
    control: ControlFlags,
    status: Arc<Mutex<StatusView>>,
    join: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl WorkerHandle {
    /// A handle with fresh switches and an idle status.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            control: ControlFlags::new(),
            status: Arc::new(Mutex::new(StatusView::idle())),
            join: Mutex::new(None),
        }
    }

    /// The runner's cancel/pause view of this handle.
    #[must_use]
    pub(crate) fn control_flags(&self) -> ControlFlags {
        self.control.clone()
    }

    /// The status sink the runner publishes into.
    #[must_use]
    pub(crate) fn status_sink(&self) -> Arc<Mutex<StatusView>> {
        Arc::clone(&self.status)
    }

    /// The current status snapshot.
    #[must_use]
    pub(crate) fn status(&self) -> StatusView {
        self.status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Replaces the status snapshot (runner publishes, spawn failures).
    pub(crate) fn publish(&self, view: StatusView) {
        let mut guard = self
            .status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = view;
    }

    /// Asks the worker to stop at its next poll/action boundary.
    pub(crate) fn request_cancel(&self) {
        self.control.request_cancel();
    }

    /// Parks (or releases) the worker between actions.
    pub(crate) fn set_paused(&self, paused: bool) {
        self.control.set_paused(paused);
    }

    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "polled by tests today; production reads the published status view and the control flags"
        )
    )]
    pub(crate) fn is_cancelled(&self) -> bool {
        self.control.is_cancelled()
    }

    #[must_use]
    pub(crate) fn is_paused(&self) -> bool {
        self.control.is_paused()
    }

    /// Stores the worker thread for [`WorkerHandle::wait`].
    pub(crate) fn set_join(&self, join: std::thread::JoinHandle<()>) {
        let mut guard = self
            .join
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(join);
    }

    /// Whether the worker thread has exited (normally or by panic). A
    /// handle whose thread was never spawned reports `false`: the wait's
    /// startup budget still bounds it.
    pub(crate) fn is_finished(&self) -> bool {
        self.join
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .is_some_and(std::thread::JoinHandle::is_finished)
    }

    /// Joins the worker thread when one was spawned and not yet joined.
    #[expect(
        dead_code,
        reason = "no caller joins through the handle yet: the registry owns worker lifetimes and spawn stores the JoinHandle via set_join for whenever a joiner lands"
    )]
    pub(crate) fn wait(&self) {
        let join = self
            .join
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(join) = join {
            let _ = join.join();
        }
    }
}

impl Default for WorkerHandle {
    fn default() -> Self {
        Self::new()
    }
}

/// What the UI/panel layer shows for one running (or finished) install:
/// the checkpoint's public face, refreshed on every transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StatusView {
    /// Current stage.
    pub stage: Stage,
    /// Persisted-style run status.
    pub status: RunStatus,
    /// Human-readable current state.
    pub message: String,
    /// Why paused, when paused.
    pub pause_reason: Option<String>,
    /// Whether the finish action already ran.
    pub finish_done: bool,
    /// Last update, RFC 3339 UTC.
    pub updated_at: String,
}

impl StatusView {
    /// Before any worker ran.
    #[must_use]
    pub(crate) fn idle() -> Self {
        Self {
            stage: Stage::Preflight,
            status: RunStatus::Idle,
            message: String::from("autoinstall not started"),
            pause_reason: None,
            finish_done: false,
            updated_at: iso_from_unix(0),
        }
    }

    /// The view of a checkpoint record.
    #[must_use]
    pub(crate) fn from_checkpoint(checkpoint: &Checkpoint) -> Self {
        Self {
            stage: checkpoint.stage,
            status: checkpoint.status,
            message: checkpoint.message.clone(),
            pause_reason: checkpoint.pause_reason.clone(),
            finish_done: checkpoint.finish_done,
            updated_at: checkpoint.updated_at.clone(),
        }
    }
}

/// The checkpoint path inside a VM folder (`vms/<name>/autoinstall.json`).
#[must_use]
pub(crate) fn checkpoint_path(vm_dir: &Path) -> PathBuf {
    runner::Checkpoint::path_for(vm_dir)
}

static REGISTRY: OnceLock<Mutex<HashMap<String, Arc<WorkerHandle>>>> = OnceLock::new();

fn registry() -> &'static Mutex<HashMap<String, Arc<WorkerHandle>>> {
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_registry() -> std::sync::MutexGuard<'static, HashMap<String, Arc<WorkerHandle>>> {
    registry()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Registers `handle` for `vm_name`, replacing (and returning) any
/// previous worker for the VM. The replaced worker keeps running —
/// callers cancel it first when that matters; the registry only decides
/// who answers status queries.
pub(crate) fn register(vm_name: &str, handle: Arc<WorkerHandle>) -> Option<Arc<WorkerHandle>> {
    lock_registry().insert(vm_name.to_owned(), handle)
}

/// Drops `vm_name`'s worker from the registry, returning it when present.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "exercised by tests today; production teardown goes through cancel plus worker exit, and the registry cleanup caller lands with the worker lifecycle wiring"
    )
)]
pub(crate) fn unregister(vm_name: &str) -> Option<Arc<WorkerHandle>> {
    lock_registry().remove(vm_name)
}

/// The worker registered for `vm_name`, when one is.
#[must_use]
pub(crate) fn worker(vm_name: &str) -> Option<Arc<WorkerHandle>> {
    lock_registry().get(vm_name).map(Arc::clone)
}

/// Asks `vm_name`'s worker to cancel; `false` when none is registered.
pub(crate) fn request_cancel(vm_name: &str) -> bool {
    match worker(vm_name) {
        Some(handle) => {
            handle.request_cancel();
            true
        }
        None => false,
    }
}

/// Pauses or resumes `vm_name`'s worker; `false` when none is registered.
pub(crate) fn set_paused(vm_name: &str, paused: bool) -> bool {
    match worker(vm_name) {
        Some(handle) => {
            handle.set_paused(paused);
            true
        }
        None => false,
    }
}

/// `vm_name`'s current status view, when a worker is registered.
#[must_use]
pub(crate) fn status(vm_name: &str) -> Option<StatusView> {
    worker(vm_name).map(|handle| handle.status())
}

/// Every registered worker's `(vm, status)`, sorted by VM name.
#[must_use]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the tick that lists every registered worker is not wired yet; production reads one worker at a time via status()"
    )
)]
pub(crate) fn statuses() -> Vec<(String, StatusView)> {
    let mut views: Vec<(String, StatusView)> = lock_registry()
        .iter()
        .map(|(name, handle)| (name.clone(), handle.status()))
        .collect();
    views.sort_by(|left, right| left.0.cmp(&right.0));
    views
}

#[cfg(test)]
mod tests {
    use super::{
        StatusView, WorkerHandle, checkpoint_path, register, request_cancel, set_paused, status,
        statuses, unregister, worker,
    };
    use crate::autoinstall::runner::{Checkpoint, RunStatus, Stage};

    #[test]
    fn registry_tracks_cancel_pause_and_status_per_vm() {
        let name = "autoinstall-registry-test";
        let _ = unregister(name);
        let handle = std::sync::Arc::new(WorkerHandle::new());
        assert!(register(name, std::sync::Arc::clone(&handle)).is_none());
        assert!(std::sync::Arc::ptr_eq(
            &worker(name).expect("registered"),
            &handle
        ));
        assert_eq!(status(name).expect("status").status, RunStatus::Idle);

        // Replacing returns the previous handle.
        let replacement = std::sync::Arc::new(WorkerHandle::new());
        let previous = register(name, std::sync::Arc::clone(&replacement)).expect("previous");
        assert!(std::sync::Arc::ptr_eq(&previous, &handle));

        assert!(set_paused(name, true));
        assert!(replacement.is_paused());
        assert!(request_cancel(name));
        assert!(replacement.is_cancelled());
        assert!(!request_cancel("autoinstall-no-such-vm"));

        let listed = statuses();
        assert!(listed.iter().any(|(vm, _)| vm == name), "{listed:?}");

        assert!(unregister(name).is_some());
        assert!(worker(name).is_none());
        assert_eq!(status(name), None);
    }

    #[test]
    fn status_view_mirrors_a_checkpoint() {
        let mut checkpoint = Checkpoint::new(Stage::InstallWait, "2026-12-13T10:00:00Z");
        checkpoint.message = String::from("install running");
        checkpoint.finish_done = true;
        let view = StatusView::from_checkpoint(&checkpoint);
        assert_eq!(view.stage, Stage::InstallWait);
        assert_eq!(view.status, RunStatus::Running);
        assert_eq!(view.message, "install running");
        assert!(view.finish_done);
        assert_eq!(view.updated_at, "2026-12-13T10:00:00Z");
        assert_eq!(
            checkpoint_path(std::path::Path::new("vms/mac"))
                .file_name()
                .expect("name"),
            "autoinstall.json"
        );
    }
}
