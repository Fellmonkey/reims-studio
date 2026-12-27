//! Live host-drag events and the guest-side drag-in relay.
//!
//! A window with a real OS drop target reports a host drag as it happens
//! (`POST /host-drag`: enter with the dragged host files, over, leave, drop);
//! the bridge hands each event to the launcher's live handler and lets a
//! drop wait for its effect. The launcher coordinates the guest's own native
//! drag source through [`DragInRelay`]: commands wait for the guest agent's
//! longpoll (`GET /drag-in/poll`) and the agent reports the source's state
//! back (`POST /drag-in/event`).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use tokio::sync::{Notify, oneshot};

/// Maximum accepted `POST /host-drag` body.
pub const MAX_HOST_DRAG_BYTES: usize = 256 * 1024;
/// Maximum host files one drag may carry.
pub const MAX_HOST_DRAG_PATHS: usize = 64;
/// Maximum guest files one drag-in source may carry.
pub const MAX_DRAG_IN_FILES: usize = 64;

/// The phase of one live host drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostDragPhase {
    /// Files entered the window; `paths` names them.
    Enter,
    /// The pointer moved over the window.
    Over,
    /// The drag left the window without dropping.
    Leave,
    /// The drag dropped at the pointer.
    Drop,
}

/// One live host-drag event (`POST /host-drag`).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostDragEvent {
    /// The drag session's number, the same from enter to drop.
    pub session: u64,
    /// What happened.
    pub phase: HostDragPhase,
    /// The guest display the pointer is over.
    pub display_index: u32,
    /// The pointer's horizontal place over the display image, 0..1.
    pub norm_x: f64,
    /// The pointer's vertical place over the display image, 0..1.
    pub norm_y: f64,
    /// Whether the pointer is over the image.
    pub in_image: bool,
    /// The host files the drag carries, 1..=[`MAX_HOST_DRAG_PATHS`] on
    /// [`HostDragPhase::Enter`], empty otherwise.
    #[serde(default)]
    pub paths: Vec<String>,
}

impl HostDragEvent {
    /// Validates what serde cannot: the session is nonzero, the position is
    /// finite in `0.0..=1.0`, and enter carries 1 to [`MAX_HOST_DRAG_PATHS`]
    /// non-empty host paths while the other phases carry none.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let unit = |value: f64| value.is_finite() && (0.0..=1.0).contains(&value);
        if self.session == 0 || !unit(self.norm_x) || !unit(self.norm_y) {
            return false;
        }
        match self.phase {
            HostDragPhase::Enter => {
                !self.paths.is_empty()
                    && self.paths.len() <= MAX_HOST_DRAG_PATHS
                    && self.paths.iter().all(|path| !path.is_empty())
            }
            HostDragPhase::Over | HostDragPhase::Leave | HostDragPhase::Drop => {
                self.paths.is_empty()
            }
        }
    }
}

/// What the guest accepted for a drop, as the engine's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragEffect {
    /// No drop (the guest was not dragging or rejected the target).
    None,
    /// An ordinary copy drop.
    Copy,
}

impl DragEffect {
    /// The `{"effect":...}` answer body.
    #[must_use]
    pub fn answer(self) -> &'static str {
        match self {
            DragEffect::None => "{\"effect\":\"none\"}",
            DragEffect::Copy => "{\"effect\":\"copy\"}",
        }
    }
}

/// One command from the launcher to the guest agent's drag-in worker.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum DragInCommand {
    /// Start a native drag at normalized `(x, y)` with files under the shared
    /// folder's root (relative paths).
    Start {
        /// The drag's id, echoed in guest reports.
        id: u64,
        /// Horizontal normalized place of the pointer (0..1).
        x: f64,
        /// Vertical normalized place of the pointer (0..1).
        y: f64,
        /// Relative paths under the shared folder root.
        files: Vec<String>,
    },
    /// Cancel the pending/active drag `id`.
    Cancel {
        /// The drag's id.
        id: u64,
    },
}

impl DragInCommand {
    /// Validates a command from the bridge: nonzero id, finite unit position,
    /// and 1 to [`MAX_DRAG_IN_FILES`] non-empty relative file paths.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let unit = |value: f64| value.is_finite() && (0.0..=1.0).contains(&value);
        match self {
            DragInCommand::Start { id, x, y, files } => {
                *id > 0
                    && unit(*x)
                    && unit(*y)
                    && !files.is_empty()
                    && files.len() <= MAX_DRAG_IN_FILES
                    && files.iter().all(|file| {
                        !file.is_empty()
                            && !file.starts_with('/')
                            && !file.contains('\\')
                            && !file.split('/').any(|part| part.is_empty() || part == "..")
                    })
            }
            DragInCommand::Cancel { id } => *id > 0,
        }
    }
}

/// One state report from the guest agent's drag-in worker.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "event", rename_all = "lowercase", deny_unknown_fields)]
pub enum DragInGuestEvent {
    /// The drag source is on screen and waits for the pointer's press; `x`
    /// and `y` are the panel centre it actually placed, normalized to the
    /// guest display (top-left origin).
    Ready {
        /// The drag's id.
        id: u64,
        /// Horizontal panel centre over the guest display, 0..1.
        x: f64,
        /// Vertical panel centre over the guest display, 0..1 (down).
        y: f64,
    },
    /// The source received the pointer press and its native drag began.
    Started {
        /// The drag's id.
        id: u64,
    },
    /// The drag session ended at a target; `accepted` is whether a target
    /// took the files.
    Ended {
        /// The drag's id.
        id: u64,
        /// Whether a target accepted the drop.
        accepted: bool,
    },
    /// The source could not start (no files, no helper, ...).
    Failed {
        /// The drag's id.
        id: u64,
        /// A short failure tag.
        #[serde(default)]
        reason: String,
    },
}

impl DragInGuestEvent {
    /// The reported drag id.
    #[must_use]
    pub fn id(&self) -> u64 {
        match self {
            DragInGuestEvent::Ready { id, .. }
            | DragInGuestEvent::Started { id }
            | DragInGuestEvent::Ended { id, .. }
            | DragInGuestEvent::Failed { id, .. } => *id,
        }
    }

    /// Validates what serde cannot: a nonzero id and, on a ready report, a
    /// finite unit panel centre.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let unit = |value: f64| value.is_finite() && (0.0..=1.0).contains(&value);
        self.id() > 0
            && match self {
                DragInGuestEvent::Ready { x, y, .. } => unit(*x) && unit(*y),
                DragInGuestEvent::Started { .. }
                | DragInGuestEvent::Ended { .. }
                | DragInGuestEvent::Failed { .. } => true,
            }
    }
}

/// The application's live handler for engine drag events. A drop passes a
/// one-shot answer channel it must complete (the route waits for it).
pub type HostDragHandler =
    Arc<dyn Fn(HostDragEvent, Option<oneshot::Sender<DragEffect>>) + Send + Sync>;

/// A guest-event consumer registered by the launcher's drag-in coordinator.
pub type DragInGuestSink = Arc<dyn Fn(DragInGuestEvent) + Send + Sync>;

struct RelayInner {
    commands: StdMutex<VecDeque<DragInCommand>>,
    notify: Notify,
    host_handler: StdMutex<Option<HostDragHandler>>,
    guest_sink: StdMutex<Option<DragInGuestSink>>,
}

/// The bridge's live drag-in relay: shared with the launcher's coordinator
/// and the bridge routes.
#[derive(Clone)]
pub struct DragInRelay {
    inner: Arc<RelayInner>,
}

impl std::fmt::Debug for DragInRelay {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("DragInRelay")
    }
}

impl DragInRelay {
    /// A relay with no handlers yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RelayInner {
                commands: StdMutex::new(VecDeque::new()),
                notify: Notify::new(),
                host_handler: StdMutex::new(None),
                guest_sink: StdMutex::new(None),
            }),
        }
    }

    /// Installs the handler engine drag events go to.
    pub fn set_host_handler(&self, handler: HostDragHandler) {
        *self
            .inner
            .host_handler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handler);
    }

    /// Installs the sink guest drag reports go to.
    pub fn set_guest_sink(&self, sink: DragInGuestSink) {
        *self
            .inner
            .guest_sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(sink);
    }

    /// Whether two handles name the same relay.
    #[must_use]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Queues a command for the guest agent and wakes its longpoll.
    pub fn send_command(&self, command: DragInCommand) {
        self.inner
            .commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(command);
        self.inner.notify.notify_waiters();
    }

    /// Delivers one host drag event from an in-process source, such as a
    /// streamed surface's drop target, without an HTTP hop.
    ///
    /// The event is validated first: an invalid event never reaches the
    /// handler, answers [`DragEffect::None`] on `reply` when one is given,
    /// and returns `false`. A valid event with no handler installed is
    /// answered the same way and also returns `false`; otherwise the
    /// installed handler receives the event and `true` is returned. A drop
    /// never waits for the guest here: the caller keeps the OS drop answer
    /// synchronous and may observe `reply` asynchronously.
    #[must_use]
    pub fn submit_host_event(
        &self,
        event: HostDragEvent,
        reply: Option<oneshot::Sender<DragEffect>>,
    ) -> bool {
        if !event.is_valid() {
            if let Some(reply) = reply {
                let _ = reply.send(DragEffect::None);
            }
            return false;
        }
        self.handle_host_event(event, reply)
    }

    /// Delivers one engine drag event; returns whether a host handler is
    /// installed. A drop with no handler is answered `None` at once.
    pub(crate) fn handle_host_event(
        &self,
        event: HostDragEvent,
        reply: Option<oneshot::Sender<DragEffect>>,
    ) -> bool {
        let handler = self
            .inner
            .host_handler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(handler) = handler {
            handler(event, reply);
            true
        } else {
            if let Some(reply) = reply {
                let _ = reply.send(DragEffect::None);
            }
            false
        }
    }

    /// Delivers one agent drag report to the coordinator.
    pub(crate) fn handle_guest_event(&self, event: DragInGuestEvent) {
        let sink = self
            .inner
            .guest_sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(sink) = sink {
            sink(event);
        }
    }

    /// Waits up to `wait` for a queued command; `None` when the wait expires.
    pub(crate) async fn next_command(&self, wait: Duration) -> Option<DragInCommand> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let notified = self.inner.notify.notified();
            let queued = {
                let mut commands = self
                    .inner
                    .commands
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                commands.pop_front()
            };
            if queued.is_some() {
                return queued;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return None;
            }
            let _ = tokio::time::timeout(deadline - now, notified).await;
        }
    }
}

impl Default for DragInRelay {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enter() -> HostDragEvent {
        HostDragEvent {
            session: 1,
            phase: HostDragPhase::Enter,
            display_index: 0,
            norm_x: 0.5,
            norm_y: 0.25,
            in_image: true,
            paths: vec![String::from("C:\\a.txt")],
        }
    }

    #[test]
    fn drag_events_validate_phase_paths_and_position() {
        assert!(enter().is_valid());
        let mut over = enter();
        over.phase = HostDragPhase::Over;
        over.paths.clear();
        assert!(over.is_valid());
        over.paths.push(String::from("x"));
        assert!(!over.is_valid());
        let mut bad = enter();
        bad.session = 0;
        assert!(!bad.is_valid());
        bad = enter();
        bad.norm_x = 1.5;
        assert!(!bad.is_valid());
        bad = enter();
        bad.paths.clear();
        assert!(!bad.is_valid());
    }

    #[test]
    fn drag_in_commands_validate_relative_files() {
        let start = DragInCommand::Start {
            id: 2,
            x: 0.5,
            y: 0.5,
            files: vec![String::from(".drag-in/2/a.txt")],
        };
        assert!(start.is_valid());
        assert!(
            !DragInCommand::Start {
                id: 2,
                x: 0.5,
                y: 0.5,
                files: vec![String::from("../a")],
            }
            .is_valid()
        );
        assert!(
            !DragInCommand::Start {
                id: 2,
                x: 0.5,
                y: 0.5,
                files: vec![String::from("/a")],
            }
            .is_valid()
        );
        assert!(DragInCommand::Cancel { id: 1 }.is_valid());
    }
}
